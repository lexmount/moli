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

    pub(crate) fn finish_subresource_continue_action(
        self,
        completion: crate::domains::activity::SubresourceContinueCompletion,
        completed: Result<CompletedResourceCommand>,
    ) -> Vec<crate::conn::BackgroundProtocolEvent> {
        completion.finish(self.connection, completed)
    }
}
