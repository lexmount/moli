use std::{cell::RefCell, rc::Rc};

use futures_util::{
    FutureExt as _,
    future::{LocalBoxFuture, Shared},
};

use crate::conn::{
    CdpConnection, CdpTurnOutcome, CommandDispatchContext, CompletedCommandWorkflow,
    PreparedCommandWorkflow,
};

type WorkflowCompletion = Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>>;

pub(super) type SharedProtocolWorkflowResult = Rc<RefCell<Option<CompletedCommandWorkflow>>>;

/// One supervised owner workflow, including its move-only output context.
/// Cancelling a waiter or losing a ready receipt rejoins this same future.
#[derive(Clone)]
pub(super) struct PendingProtocolWorkflow {
    pending: Shared<LocalBoxFuture<'static, SharedProtocolWorkflowResult>>,
    context: Rc<RefCell<CommandDispatchContext>>,
    target_id: Option<String>,
    completion: Option<WorkflowCompletion>,
}

impl PendingProtocolWorkflow {
    pub(super) fn prepare(workflow: PreparedCommandWorkflow, target_id: Option<String>) -> Self {
        let mut context = CommandDispatchContext::default();
        let pending = workflow.start(&mut context, None, None);
        Self::from_pending(pending, context, target_id)
    }

    pub(super) fn from_pending(
        pending: crate::conn::command_workflow::PendingCommandWorkflowRecovery,
        context: CommandDispatchContext,
        target_id: Option<String>,
    ) -> Self {
        Self {
            pending: async move { Rc::new(RefCell::new(Some(pending.wait().await))) }
                .boxed_local()
                .shared(),
            context: Rc::new(RefCell::new(context)),
            target_id,
            completion: None,
        }
    }

    pub(super) fn on_completion(mut self, completion: Box<dyn FnOnce(bool)>) -> Self {
        self.completion = Some(Rc::new(RefCell::new(Some(completion))));
        self
    }

    pub(super) async fn wait(&self) -> SharedProtocolWorkflowResult {
        self.pending.clone().await
    }

    pub(super) fn finish(
        self,
        conn: &mut CdpConnection,
        result: SharedProtocolWorkflowResult,
    ) -> CdpTurnOutcome {
        let Some(completed) = result.borrow_mut().take() else {
            return CdpTurnOutcome::new_with_protocol_events(
                Vec::new(),
                conn.take_scheduler_events(),
            );
        };
        let mut context = std::mem::take(&mut *self.context.borrow_mut());
        let mut plan = completed.finish(conn, &mut context);
        let status = plan.take_command_status();
        let succeeded = !matches!(status, Some(Err(_)));
        if let Some(Err(error)) = status {
            tracing::warn!(?error, "renderer protocol workflow failed");
        }
        super::super::dispatch::append_command_output_plan(
            &mut Vec::new(),
            &mut context,
            plan,
            None,
            None,
        );
        let on_delivery = self
            .completion
            .and_then(|completion| completion.take())
            .map(|complete| Box::new(move || complete(succeeded)) as Box<dyn FnOnce()>);
        let events = conn.finish_protocol_output_projection(context, self.target_id, on_delivery);
        CdpTurnOutcome::new_with_protocol_events(events, conn.take_scheduler_events())
    }
}

impl CdpConnection {
    pub(crate) fn finish_protocol_output_projection(
        &mut self,
        mut context: CommandDispatchContext,
        target_id: Option<String>,
        on_delivery: Option<Box<dyn FnOnce()>>,
    ) -> Vec<crate::conn::BackgroundProtocolEvent> {
        let (mut events, boundary, mut after) = context.take_renderer_fenced_protocol_events();
        after.extend(context.take_post_response_events());
        let dependencies = context.take_renderer_output_dependencies();
        if let Some(on_delivery) = on_delivery {
            assert!(
                boundary.is_none(),
                "event-source work owns one output batch"
            );
            events.extend(after);
            self.publish_protocol_work(move |sequence| {
                crate::domains::activity::ProtocolSchedulerWork::renderer_fenced_output(
                    sequence,
                    events,
                    dependencies.into_iter().collect(),
                    target_id,
                )
                .acknowledge_delivery(on_delivery)
            });
            return Vec::new();
        }
        if let Some(boundary) = boundary {
            if !dependencies.is_empty() && !events.is_empty() {
                self.publish_renderer_fenced_protocol_output_after(
                    std::mem::take(&mut events),
                    dependencies.clone().into_iter().collect(),
                    target_id.clone(),
                );
            }
            // Each navigation settles its exact Native commit independently
            // of the renderer action that requested it. Retain this fence even
            // without client events; it also owns the commit's transport lease.
            self.publish_protocol_work(move |sequence| {
                let native = boundary.cursor();
                let mut predecessors = dependencies.into_iter().collect::<Vec<_>>();
                predecessors.push(boundary);
                let mut work =
                    crate::domains::activity::ProtocolSchedulerWork::renderer_fenced_output(
                        sequence,
                        after,
                        predecessors,
                        target_id,
                    );
                work.bind_renderer_delivery_predecessor(native);
                work
            });
        } else {
            events.extend(after);
            if !dependencies.is_empty() && !events.is_empty() {
                self.publish_renderer_fenced_protocol_output_after(
                    std::mem::take(&mut events),
                    dependencies.into_iter().collect(),
                    target_id,
                );
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::BackgroundProtocolEvent;
    use crate::domains::{activity::RendererPublicationOwner, command_output::CommandOutputPlan};
    use moli_core::{
        RendererOutputCursor, RendererOutputFence, RendererOutputPublication,
        RendererOutputStreamIdentity,
    };
    use serde_json::json;

    #[tokio::test]
    async fn after_boundary_output_keeps_both_independent_native_fences() {
        for emit_events in [false, true] {
            for first in [0, 1] {
                let mut conn = CdpConnection::new();
                let cursors = [11, 12].map(|instance| {
                    RendererOutputCursor::new_for_test(
                        RendererOutputStreamIdentity::new_shared_worker_for_protocol_test(instance),
                        1,
                    )
                });
                for cursor in cursors {
                    conn.scheduler_state.renderer_output_ingress.open(
                        cursor.stream(),
                        Some(RendererPublicationOwner::BrowserContext {
                            browser_context_id: "BID-fences".into(),
                        }),
                    );
                    assert!(matches!(
                        conn.admit_renderer_output_publication(
                            RendererOutputPublication::new_for_test(
                                cursor,
                                vec![moli_core::RendererOutputRecord::new_for_test(
                                moli_core::RendererOutputItem::Observation(
                                    moli_core::RendererProtocolObservation::RuntimeLifecycleError {
                                        text: "fence fixture".into(),
                                        execution_context_id: None,
                                    },
                                )
                            ),]
                            )
                        ),
                        crate::domains::activity::RendererOutputIngressAdmission::Ready(_)
                    ));
                }
                let workflow = PreparedCommandWorkflow::new(move |context| async move {
                    let mut plan = CommandOutputPlan::default();
                    plan.set_renderer_output_predecessor(RendererOutputFence::new_for_test(
                        cursors[0],
                    ));
                    if emit_events {
                        plan.push_background_event(BackgroundProtocolEvent::inspector_message(
                            json!({"method": "Tracing.dataCollected"}),
                            None,
                        ));
                    }
                    plan.insert_renderer_output_boundary(RendererOutputFence::new_for_test(
                        cursors[1],
                    ));
                    if emit_events {
                        plan.push_background_event(BackgroundProtocolEvent::inspector_message(
                            json!({"method": "Tracing.tracingComplete"}),
                            None,
                        ));
                    }
                    context.complete(plan)
                });
                let pending = PendingProtocolWorkflow::prepare(workflow, None);
                let completed = pending.wait().await;
                let (output, _events) = pending
                    .finish(&mut conn, completed)
                    .into_protocol_event_parts();
                assert!(output.is_empty());
                let work = conn.take_published_protocol_work();
                assert_eq!(work.len(), if emit_events { 2 } else { 1 });
                assert!(
                    work.iter()
                        .all(|work| work.renderer_output_source().is_none())
                );
                if emit_events {
                    assert_eq!(work[0].renderer_delivery_predecessor(), None);
                }
                assert_eq!(
                    work.last().unwrap().renderer_delivery_predecessor(),
                    Some(cursors[1])
                );
                assert!(
                    work.iter()
                        .all(|work| !work.renderer_output_predecessor_is_projected(&conn))
                );
                conn.complete_renderer_output_projection(cursors[first]);
                if emit_events {
                    assert_eq!(
                        work[0].renderer_output_predecessor_is_projected(&conn),
                        first == 0
                    );
                }
                assert!(
                    !work
                        .last()
                        .unwrap()
                        .renderer_output_predecessor_is_projected(&conn),
                    "one independent fence cannot release the after-boundary segment"
                );
                conn.complete_renderer_output_projection(cursors[1 - first]);
                assert!(
                    work.iter()
                        .all(|work| work.renderer_output_predecessor_is_projected(&conn))
                );
            }
        }
    }
}
