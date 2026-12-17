use anyhow::{Context, Result};
use moli_fetch::FetchCancelHandle;
use tokio::sync::{mpsc, oneshot};

use super::{
    FollowedNavigationContinuation, LoadedFollowedLocationNavigation, PageVm,
    PageVmFollowedNavigationRequest,
};
use crate::page_task_queue::{LocationNavigationKey, RendererOwnerWake};
use crate::runtime::RendererPageToken;

/// Registered before the task is spawned. A dropped or panicking producer
/// must release the parked command even when it never sent a response.
struct NotifyOwner {
    tx: mpsc::UnboundedSender<RendererOwnerWake>,
    token: RendererPageToken,
    key: LocationNavigationKey,
}

impl Drop for NotifyOwner {
    fn drop(&mut self) {
        let _ = self.tx.send(RendererOwnerWake::LocationNavigationReady {
            token: self.token,
            key: self.key,
        });
    }
}

/// The Page keeps the request (including its caller's continuation) and the
/// right to commit. The producer owns only detached resource inputs.
pub(in crate::runtime) struct InFlightLocationNavigation {
    pub(in crate::runtime) key: LocationNavigationKey,
    continuation: FollowedNavigationContinuation,
    response: oneshot::Receiver<Result<LoadedFollowedLocationNavigation>>,
    cancel: FetchCancelHandle,
    pub(in crate::runtime) follow_count: usize,
}

impl InFlightLocationNavigation {
    pub(in crate::runtime) fn start(
        token: RendererPageToken,
        vm: &PageVm,
        request: Box<PageVmFollowedNavigationRequest>,
        follow_count: usize,
        wakes: mpsc::UnboundedSender<RendererOwnerWake>,
    ) -> Self {
        let cancel = FetchCancelHandle::new();
        let (continuation, fetch) = request.into_fetch(
            vm.request_client.clone(),
            vm.runtime_hooks.browser_context_runtime.clone(),
            cancel.clone(),
        );
        let key = LocationNavigationKey {
            document: vm.document_lifecycle.identity(),
            handoff: continuation.navigation_handoff,
        };
        let (mut reply, response) = oneshot::channel();
        let notify = NotifyOwner {
            tx: wakes,
            token,
            key,
        };
        let task_cancel = cancel.clone();
        tokio::task::spawn_local(async move {
            let _notify = notify;
            let delivered = tokio::select! {
                biased;
                () = reply.closed() => false,
                result = fetch => reply.send(result).is_ok(),
            };
            if !delivered {
                task_cancel.cancel();
            }
        });
        Self {
            key,
            continuation,
            response,
            cancel,
            follow_count,
        }
    }

    pub(in crate::runtime) fn finish(
        mut self,
        vm: &mut PageVm,
    ) -> Result<super::PageVmDocumentCommitPreparation> {
        let loaded = self
            .response
            .try_recv()
            .context("navigation producer exited without delivering a response")
            .and_then(|result| result);
        vm.finish_followed_document_navigation(self.continuation, loaded)
    }

    pub(in crate::runtime) fn cancel(self, vm: &mut PageVm) {
        self.cancel.cancel();
        // These observers left the ScriptVm's pending slot when we claimed
        // the request. Cancelling the resource alone cannot settle them.
        let pending = self.continuation;
        if let Some(continuation) = pending.service_worker_client_navigate {
            vm.vm_mut()
                .reject_pending_service_worker_client_navigate_after_follow(
                    continuation,
                    "The navigation was canceled.".to_owned(),
                );
        }
        if let Some(invocation) = pending.web_mcp_invocation
            && self.key.document == vm.document_lifecycle.identity()
        {
            vm.vm_mut().fail_web_mcp_navigation(invocation);
        }
    }
}
