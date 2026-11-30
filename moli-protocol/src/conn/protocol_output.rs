use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use super::{CdpConnection, CdpTurnOutcome};
use crate::domains::activity::{
    ReadyProtocolSchedulerWork, RuntimeCommandOutputBarrierPermit, RuntimeCommandOutputBarriers,
};

mod navigation;
pub use navigation::BackgroundNavigationProtocolReady;
pub(crate) use navigation::PendingBackgroundNavigationProtocol;
mod renderer;
mod task;
mod workflow;
pub use task::{CompletedProtocolSchedulerWork, PendingProtocolSchedulerWork};

impl CdpConnection {
    /// Barrier admission and renderer-call registration belong to this same
    /// connection. The adapter owns only the move-only response permit.
    pub fn admit_runtime_command_output_barrier(
        &mut self,
        command_id: u64,
        session_id: Option<&str>,
    ) -> Option<RuntimeCommandOutputBarrierPermit> {
        self.with_runtime_command_output_barriers(|conn, barriers| {
            barriers.admit(conn, command_id, session_id)
        })
    }

    /// Returns only owned values; no connection or barrier borrow can escape
    /// this finite operation. Restore the original registry while unwinding.
    pub(crate) fn with_runtime_command_output_barriers<T: 'static>(
        &mut self,
        operation: impl for<'state> FnOnce(
            &'state mut Self,
            &'state mut RuntimeCommandOutputBarriers,
        ) -> T,
    ) -> T {
        let mut barriers =
            std::mem::take(&mut self.scheduler_state.runtime_command_output_barriers);
        let result = catch_unwind(AssertUnwindSafe(|| operation(self, &mut barriers)));
        self.scheduler_state.runtime_command_output_barriers = barriers;
        result.unwrap_or_else(|payload| resume_unwind(payload))
    }

    pub(crate) fn publish_renderer_fenced_protocol_output(
        &mut self,
        events: Vec<super::BackgroundProtocolEvent>,
        predecessor: moli_core::RendererOutputFence,
        target_id: Option<String>,
    ) {
        self.publish_protocol_work(move |sequence| {
            crate::domains::activity::ProtocolSchedulerWork::renderer_fenced_output(
                sequence,
                events,
                vec![predecessor],
                target_id,
            )
        });
    }

    pub(crate) fn publish_renderer_fenced_protocol_output_after(
        &mut self,
        events: Vec<super::BackgroundProtocolEvent>,
        predecessors: Vec<moli_core::RendererOutputFence>,
        target_id: Option<String>,
    ) {
        self.publish_independent_output(events, predecessors, target_id, None);
    }

    /// An independent batch may require a concrete Native projection and
    /// delivery of the publication that gives its output meaning.
    pub(crate) fn publish_independent_output(
        &mut self,
        events: Vec<super::BackgroundProtocolEvent>,
        predecessors: Vec<moli_core::RendererOutputFence>,
        target_id: Option<String>,
        after_delivery: Option<moli_core::RendererOutputCursor>,
    ) -> crate::ProtocolWorkPublishSequence {
        self.scheduler_state.publish_protocol_work(move |sequence| {
            let mut work = crate::domains::activity::ProtocolSchedulerWork::renderer_fenced_output(
                sequence,
                events,
                predecessors,
                target_id,
            );
            if let Some(predecessor) = after_delivery {
                work.bind_renderer_delivery_predecessor(predecessor);
            }
            work
        })
    }

    /// A retirement can revoke the routes in this batch. Give it an exact
    /// delivery predecessor on the independent browser output queue.
    pub(crate) fn publish_cleanup_output(
        &mut self,
        events: Vec<super::BackgroundProtocolEvent>,
        native: Vec<moli_core::RendererOutputFence>,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> crate::ProtocolWorkPublishSequence {
        self.scheduler_state.publish_protocol_work(move |sequence| {
            let mut work =
                crate::domains::activity::ProtocolSchedulerWork::retirement_cleanup_output(
                    sequence, events, native,
                );
            if let Some(source) = source {
                work.bind_renderer_delivery_predecessor(source);
            }
            work
        })
    }

    pub(crate) fn publish_output_after_renderer_delivery(
        &mut self,
        events: Vec<super::BackgroundProtocolEvent>,
        predecessor: Option<moli_core::RendererOutputCursor>,
        target_id: Option<String>,
    ) -> Vec<super::BackgroundProtocolEvent> {
        let Some(predecessor) = predecessor else {
            return events;
        };
        if !events.is_empty() {
            self.publish_protocol_work(move |sequence| {
                let mut work =
                    crate::domains::activity::ProtocolSchedulerWork::renderer_fenced_output(
                        sequence,
                        events,
                        Vec::new(),
                        target_id,
                    );
                work.bind_renderer_delivery_predecessor(predecessor);
                work
            });
        }
        Vec::new()
    }

    pub(crate) fn target_creation_output_predecessor(
        &self,
        target_id: &str,
    ) -> Option<moli_core::RendererOutputCursor> {
        let route = self.target_session_route_for_target_id(target_id)?;
        self.browser_context_by_id(route.browser_context_id()?)?
            .page_target(target_id)?
            .creation_output_predecessor
    }

    pub(crate) fn apply_renderer_output_stream_control(
        &mut self,
        control: moli_core::RendererOutputStreamControl,
    ) {
        match control {
            moli_core::RendererOutputStreamControl::Opened { stream } => {
                let residence = stream.residence();
                let owners = crate::domains::activity::renderer_publication_owners(self, residence);
                let owner = match owners.as_slice() {
                    [] => None,
                    [owner] => Some(owner.clone()),
                    _ => {
                        panic!(
                            "renderer output residence {residence:?} must resolve to at most one \
                             protocol owner when its stream opens, got {}",
                            owners.len()
                        )
                    }
                };
                self.scheduler_state
                    .renderer_output_ingress
                    .open(stream, owner);
            }
            moli_core::RendererOutputStreamControl::Closed {
                stream,
                last_published_sequence,
                ..
            } => {
                let retired = self
                    .scheduler_state
                    .renderer_output_ingress
                    .close(stream, last_published_sequence);
                if retired
                    && let Some(renderer_page) =
                        super::RendererPageResidenceIdentity::from_residence(stream.residence())
                {
                    self.finish_renderer_page_output_retirement(renderer_page);
                }
            }
        }
    }

    fn finish_renderer_page_output_retirement(
        &mut self,
        renderer_page: super::RendererPageResidenceIdentity,
    ) {
        for browser_context in self
            .browser_context
            .iter_mut()
            .chain(self.inactive_browser_contexts.iter_mut())
        {
            for target in browser_context.page_targets.iter_mut() {
                target
                    .runtime_slot
                    .finish_renderer_page_output_retirement(renderer_page);
            }
        }
    }

    pub(crate) fn bind_renderer_page_output_owner(
        &mut self,
        renderer_page: super::RendererPageResidenceIdentity,
        page_owner: super::TargetPageResidenceIdentity,
    ) {
        let owner = crate::domains::activity::RendererPublicationOwner::PageTarget {
            browser_context_id: page_owner.browser_context_id().to_owned(),
            target_id: page_owner.target_id().map(str::to_owned),
            renderer_page,
            page_owner,
        };
        self.scheduler_state.renderer_output_ingress.bind_owner(
            moli_core::RendererOutputResidenceIdentity::Page {
                owner_local_host_id: renderer_page.owner_local_host_id(),
                page_id: renderer_page.page_id(),
            },
            owner,
        );
    }

    pub(crate) fn release_renderer_page_output_owner_reservation(
        &mut self,
        owner_local_host_id: moli_core::RendererOwnerLocalHostId,
        page_id: moli_core::PageId,
    ) {
        self.scheduler_state
            .renderer_output_ingress
            .release_page_owner_reservation(owner_local_host_id, page_id);
    }

    pub(crate) fn declare_renderer_output_cursor_lease(
        &mut self,
        cursor: moli_core::RendererOutputCursor,
        lease_id: moli_core::RendererOutputFenceLeaseId,
    ) {
        self.scheduler_state
            .renderer_output_ingress
            .declare_cursor_lease(cursor, lease_id);
    }

    pub(crate) fn release_renderer_output_cursor_lease(
        &mut self,
        stream: moli_core::RendererOutputStreamIdentity,
        lease_id: moli_core::RendererOutputFenceLeaseId,
    ) {
        self.scheduler_state
            .renderer_output_ingress
            .release_cursor_lease(stream, lease_id);
    }

    pub(crate) fn admit_renderer_output_publication(
        &mut self,
        publication: moli_core::RendererOutputPublication,
    ) -> crate::domains::activity::RendererOutputIngressAdmission {
        self.scheduler_state
            .renderer_output_ingress
            .admit(publication)
    }

    pub(crate) fn complete_renderer_output_projection(
        &mut self,
        cursor: moli_core::RendererOutputCursor,
    ) -> crate::domains::activity::RendererOutputIngressAdmission {
        let (ready, retired) = self
            .scheduler_state
            .renderer_output_ingress
            .complete_projection(cursor);
        if retired
            && let Some(renderer_page) =
                super::RendererPageResidenceIdentity::from_residence(cursor.stream().residence())
        {
            self.finish_renderer_page_output_retirement(renderer_page);
        }
        if ready.is_empty() {
            crate::domains::activity::RendererOutputIngressAdmission::Buffered
        } else {
            crate::domains::activity::RendererOutputIngressAdmission::Ready(ready)
        }
    }

    pub fn renderer_output_cursor_is_outstanding(
        &self,
        cursor: moli_core::RendererOutputCursor,
    ) -> bool {
        self.scheduler_state
            .renderer_output_ingress
            .is_projection_outstanding(cursor)
    }

    pub fn renderer_output_cursor_is_projected(
        &self,
        cursor: moli_core::RendererOutputCursor,
    ) -> bool {
        self.scheduler_state
            .renderer_output_ingress
            .is_projection_complete(cursor)
    }

    #[cfg(test)]
    pub(crate) fn take_unfenced_protocol_observations_for_test(
        &mut self,
    ) -> Vec<crate::ProtocolSchedulerWork> {
        self.scheduler_state
            .take_unfenced_protocol_observations_for_test()
    }

    /// Materializes one already-frozen protocol output work item.
    ///
    /// This path never scans a source for payload or reconstructs a route from
    /// current target state. The work owns both. Completion performs only the
    /// exact attachment authorization required to prevent a detached session
    /// or replacement Page from receiving historical output.
    pub fn try_complete_protocol_scheduler_work_turn(
        &mut self,
        work: crate::domains::activity::ProtocolSchedulerWork,
    ) -> Result<CdpTurnOutcome, Box<crate::domains::activity::ProtocolSchedulerWork>> {
        if !matches!(
            work.kind(),
            crate::domains::activity::ProtocolSchedulerWorkKind::ProtocolObservation
                | crate::domains::activity::ProtocolSchedulerWorkKind::WorkerRetirementOwnerAction
        ) {
            return Err(Box::new(work));
        }
        let events = match work.into_ready() {
            ReadyProtocolSchedulerWork::RendererFencedOutput(output) => {
                assert!(
                    output
                        .predecessors
                        .iter()
                        .all(|fence| self.renderer_output_cursor_is_projected(fence.cursor())),
                    "materialized protocol output cannot cross its concrete renderer predecessor"
                );
                output.events
            }
            #[cfg(feature = "test-support")]
            ReadyProtocolSchedulerWork::ProtocolObservation(work) => {
                work.into_background_events(self)
            }
            ReadyProtocolSchedulerWork::WorkerRetirementOwnerAction(action) => action.finish(self),
            _ => unreachable!("only finite scheduler work was admitted"),
        };
        Ok(CdpTurnOutcome::new_with_protocol_events(
            events,
            self.take_scheduler_events(),
        ))
    }

    pub fn project_protocol_local_command_outputs_turn(
        &mut self,
        session_id: Option<&str>,
    ) -> CdpTurnOutcome {
        let mut command_context = super::CommandDispatchContext::default();
        let owner = super::CommandOwnerScope::capture(self, session_id);
        crate::domains::activity::project_protocol_local_command_outputs(
            self,
            &owner,
            &mut command_context,
        );
        CdpTurnOutcome::new_with_protocol_and_post_response_events(
            command_context.take_protocol_events(),
            command_context.take_post_response_events(),
            self.take_scheduler_events(),
        )
    }

    pub(crate) fn finish_runtime_output_projection_permits(
        &mut self,
        permits: Vec<crate::domains::activity::RuntimeCommandOutputProjectionPermit>,
    ) {
        let ready = self.with_runtime_command_output_barriers(move |_, barriers| {
            permits
                .into_iter()
                .flat_map(|permit| barriers.complete_output_projection(permit))
                .collect::<Vec<_>>()
        });
        self.project_released_runtime_outputs(ready);
    }

    pub(crate) fn project_released_runtime_outputs(
        &mut self,
        ready: Vec<crate::domains::activity::ReadyRuntimeCommandOutputProjection>,
    ) {
        let mut ready = std::collections::VecDeque::from(ready);
        while let Some(projection) = ready.pop_front() {
            let source = projection.renderer_source();
            let target = projection.target_id(self);
            let (permit, mut command) = projection.project(self);
            let (mut output, boundary, after) = command.take_renderer_fenced_protocol_events();
            assert!(
                boundary.is_none(),
                "Runtime notification release cannot commit navigation"
            );
            output.extend(after);
            output.extend(command.take_post_response_events());
            let predecessors = command.take_renderer_output_dependencies();
            if !output.is_empty() || !predecessors.is_empty() {
                self.publish_independent_output(
                    output,
                    predecessors.into_iter().collect(),
                    target,
                    source,
                );
            }
            ready.extend(self.with_runtime_command_output_barriers(|_, barriers| {
                barriers.complete_output_projection(permit)
            }));
        }
    }
}
