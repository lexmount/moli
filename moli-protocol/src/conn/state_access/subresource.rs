use anyhow::Result;
use moli_core::page::{CompletedResourceCommand, PendingResourceCommand};

use super::ProtocolWorkflowState;
use crate::domains::fetch::SubresourceAutoContinueCompletion;

impl ProtocolWorkflowState<'_> {
    pub(crate) fn finish_subresource_auto_continue(
        self,
        completion: SubresourceAutoContinueCompletion,
        completed: Result<CompletedResourceCommand>,
    ) {
        completion.finish(self.connection, completed);
    }
}

impl ProtocolWorkflowState<'_> {
    pub(crate) fn start_subresource_continuation(
        self,
        continuation: crate::domains::activity::PreparedSubresourceContinuation,
    ) -> (
        crate::domains::activity::SubresourceContinueCompletion,
        Result<PendingResourceCommand>,
    ) {
        continuation.start(self.connection)
    }

    pub(crate) fn start_automatic_subresource_continuation(
        self,
        continuation: crate::domains::fetch::PreparedSubresourceAutoContinue,
    ) -> Option<(SubresourceAutoContinueCompletion, PendingResourceCommand)> {
        continuation.start(self.connection)
    }

    pub(crate) fn publish_subresource_continuation_result(
        self,
        completion: crate::domains::activity::SubresourceContinueCompletion,
        completed: Result<CompletedResourceCommand>,
        after_delivery: Option<moli_core::RendererOutputCursor>,
    ) {
        let predecessor = completed
            .as_ref()
            .ok()
            .and_then(CompletedResourceCommand::renderer_output_predecessor);
        let events = completion.finish(self.connection, completed);
        if !events.is_empty() {
            // Native continuation may execute immediately. Its result follows
            // the publication that exposed the request observation.
            self.connection.publish_independent_output(
                events,
                predecessor.into_iter().collect(),
                None,
                after_delivery,
            );
        }
    }
}
