use crate::conn::{
    CdpConnection, CdpSchedulerEvent, CommandDispatchContext, CommandWorkflowContext,
};
use crate::domains::activity::{
    AdmittedRendererOutputPublication, RendererOutputIngressAdmission, RendererOutputProjection,
};
use moli_core::RendererOutputTransportMessage;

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
        let mut ready = std::collections::VecDeque::from(ready);
        while let Some(admitted) = ready.pop_front() {
            if let RendererOutputIngressAdmission::Ready(next) =
                self.project_admitted_renderer_output(admitted)
            {
                ready.extend(next);
            }
        }
    }

    fn project_admitted_renderer_output(
        &mut self,
        admitted: AdmittedRendererOutputPublication,
    ) -> RendererOutputIngressAdmission {
        let (publication, owner) = admitted.into_parts();
        let cursor = publication.cursor();
        let delivery_predecessor = match &owner {
            crate::domains::activity::RendererPublicationOwner::PageTarget {
                target_id, ..
            } => target_id
                .as_deref()
                .and_then(|id| self.target_creation_output_predecessor(id)),
            crate::domains::activity::RendererPublicationOwner::BrowserContext { .. } => None,
        };
        let mut dispatch = CommandDispatchContext::default();
        let (mut context, _) = CommandWorkflowContext::take_from(&mut dispatch, None, None);
        let start = self.scheduler_state.protocol_work_publication_mark();
        RendererOutputProjection::project(self, publication, owner, &mut context);
        context.finish_projection(self, &mut dispatch);
        let (mut output, boundary, after) = dispatch.take_renderer_fenced_protocol_events();
        assert!(
            boundary.is_none(),
            "Renderer facts transfer navigation to independent owner work"
        );
        output.extend(after);
        output.extend(dispatch.take_post_response_events());
        let predecessors = dispatch
            .take_renderer_output_dependencies()
            .into_iter()
            .filter(|fence| fence.cursor() != cursor)
            .collect();
        self.scheduler_state
            .bind_renderer_output_source_since(start, cursor);
        self.scheduler_state
            .push_scheduler_event(CdpSchedulerEvent::RendererOutputProjected {
                cursor,
                delivery_predecessor,
                predecessors,
                output,
            });
        self.complete_renderer_output_projection(cursor)
    }
}
