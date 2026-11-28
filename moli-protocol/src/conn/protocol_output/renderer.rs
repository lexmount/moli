use super::workflow::{PendingProtocolWorkflow, SharedProtocolWorkflowResult};
use crate::conn::{
    CdpConnection, CdpSchedulerEvent, CdpTurnOutcome, CommandDispatchContext,
    CommandWorkflowContext, PreparedCommandWorkflow, ProtocolStateHandle, ProtocolWorkflowDriver,
};
use crate::domains::{
    activity::{
        AdmittedRendererOutputPublication, RendererOutputIngressAdmission, RendererOutputProjection,
    },
    command_output::CommandOutputPlan,
};
use moli_core::{RendererOutputCursor, RendererOutputTransportMessage};

pub(super) type SharedRendererProjectionResult = SharedProtocolWorkflowResult;

#[derive(Clone)]
pub(super) struct PendingRendererOutputProjection {
    workflow: PendingProtocolWorkflow,
    cursor: RendererOutputCursor,
    delivery_predecessor: Option<RendererOutputCursor>,
}

impl PendingRendererOutputProjection {
    /// Complete a finite batch in the owning protocol turn. Only an actual
    /// external wait transfers its remaining records and context to the supervisor.
    fn project(
        conn: &mut CdpConnection,
        admitted: AdmittedRendererOutputPublication,
        access: ProtocolStateHandle,
    ) -> RendererOutputIngressAdmission {
        let (publication, owner) = admitted.into_parts();
        let cursor = publication.cursor();
        let target_id = match &owner {
            crate::domains::activity::RendererPublicationOwner::PageTarget {
                target_id, ..
            } => target_id.clone(),
            crate::domains::activity::RendererPublicationOwner::BrowserContext { .. } => None,
        };
        let delivery_predecessor = target_id
            .as_deref()
            .and_then(|id| conn.target_creation_output_predecessor(id));
        let projection = RendererOutputProjection::new(conn, publication, owner);
        let mut dispatch = CommandDispatchContext::default();
        let (mut context, scope) = CommandWorkflowContext::take_from(&mut dispatch, None, None);
        let start = conn.scheduler_state.protocol_work_publication_mark();
        let (remaining, wait) = projection.prepare_batch(conn, access.clone(), &mut context);
        let Some(wait) = wait else {
            context.finish_projection(conn, &mut dispatch);
            let output = conn.finish_protocol_output_projection(dispatch, target_id);
            conn.scheduler_state
                .bind_renderer_output_source_since(start, cursor);
            conn.scheduler_state
                .push_scheduler_event(CdpSchedulerEvent::RendererOutputProjected {
                    cursor,
                    delivery_predecessor,
                    output,
                });
            return conn.complete_renderer_output_projection(cursor);
        };
        conn.scheduler_state
            .bind_renderer_output_source_since(start, cursor);
        let workflow_access = access.clone();
        let workflow = PreparedCommandWorkflow::new(move |mut context| async move {
            let mut driver = ProtocolWorkflowDriver::new(workflow_access);
            driver.replace_renderer_output_source(Some(cursor));
            if let Err(error) = remaining.run(wait, &mut driver, &mut context).await {
                tracing::warn!(error = ?error, ?cursor, "renderer output projection completed with cleanup failure");
            }
            context.complete(CommandOutputPlan::default())
        });
        let pending = workflow.start_in(&mut dispatch, context, scope);
        let projection = Self {
            workflow: PendingProtocolWorkflow::from_pending(pending, dispatch, target_id)
                .with_renderer_source(Some(cursor)),
            cursor,
            delivery_predecessor,
        };
        let pending =
            super::PendingProtocolSchedulerWork::for_renderer_output_projection(projection, access);
        conn.scheduler_state
            .push_scheduler_event(CdpSchedulerEvent::ProtocolTaskPrepared { pending });
        RendererOutputIngressAdmission::Buffered
    }

    pub(super) fn delivery_predecessor(&self) -> Option<RendererOutputCursor> {
        self.delivery_predecessor
    }

    pub(super) fn cursor(&self) -> RendererOutputCursor {
        self.cursor
    }

    pub(super) async fn wait(&self) -> SharedRendererProjectionResult {
        self.workflow.wait().await
    }

    pub(super) fn finish(
        self,
        conn: &mut CdpConnection,
        result: SharedRendererProjectionResult,
    ) -> CdpTurnOutcome {
        if result.borrow().is_none() {
            return CdpTurnOutcome::new_with_protocol_events(
                Vec::new(),
                conn.take_scheduler_events(),
            );
        }
        let outcome = self.workflow.finish(conn, result);
        let (events, after_renderer, boundary, after_response, mut scheduler) =
            outcome.into_command_turn_parts();
        assert!(
            boundary.is_none(),
            "nested output is handed to the original renderer fence before cursor release"
        );
        let ready = conn.complete_renderer_output_projection(self.cursor);
        conn.publish_admitted_renderer_projections(ready);
        scheduler.extend(conn.take_scheduler_events());
        let mut events = events;
        events.extend(after_renderer);
        CdpTurnOutcome::new_with_protocol_and_post_response_events(
            events,
            after_response,
            scheduler,
        )
    }
}

impl CdpConnection {
    /// Ingress sequences facts per stream and projects each ready finite batch.
    pub fn admit_renderer_output(
        &mut self,
        message: RendererOutputTransportMessage,
    ) -> Vec<CdpSchedulerEvent> {
        let publication = match message {
            RendererOutputTransportMessage::Publication(publication) => Some(publication),
            RendererOutputTransportMessage::StreamControl(control) => {
                self.apply_renderer_output_stream_control(control);
                None
            }
            RendererOutputTransportMessage::PageReservationReleased {
                owner_local_host_id,
                page_id,
            } => {
                self.release_renderer_page_output_owner_reservation(owner_local_host_id, page_id);
                None
            }
            RendererOutputTransportMessage::CursorLeaseDeclared { cursor, lease_id } => {
                self.declare_renderer_output_cursor_lease(cursor, lease_id);
                None
            }
            RendererOutputTransportMessage::CursorLeaseReleased { stream, lease_id } => {
                self.release_renderer_output_cursor_lease(stream, lease_id);
                None
            }
        };
        if let Some(publication) = publication {
            let ready = self.admit_renderer_output_publication(publication);
            self.publish_admitted_renderer_projections(ready);
        }
        self.take_scheduler_events()
    }

    fn publish_admitted_renderer_projections(&mut self, ready: RendererOutputIngressAdmission) {
        let RendererOutputIngressAdmission::Ready(ready) = ready else {
            return;
        };
        let access = self.protocol_state_access();
        let mut ready = std::collections::VecDeque::from(ready);
        while let Some(admitted) = ready.pop_front() {
            if let RendererOutputIngressAdmission::Ready(next) =
                PendingRendererOutputProjection::project(self, admitted, access.clone())
            {
                ready.extend(next);
            }
        }
    }
}
