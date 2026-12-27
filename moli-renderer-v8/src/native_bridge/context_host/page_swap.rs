use super::{
    OwnerDispatchScope, PageScriptHost, PendingLocationNavigation, PendingTopLevelNavigation,
    WindowExecutionContextOwner,
};
use crate::native_bridge::NavigationAttemptId;
use crate::types::{ChildDocumentLoadCompletion, PopupDocumentLoadCompletion};

pub(super) enum DeferredCommit {
    Top(Box<PendingLocationNavigation>),
    Child(Box<ChildDocumentLoadCompletion>),
    Popup(Box<PopupDocumentLoadCompletion>),
}

pub(super) struct DeferredPageSwap {
    attempt: NavigationAttemptId,
    pub(super) commit: Option<DeferredCommit>,
}

impl PageScriptHost {
    pub(crate) fn defer_page_swap(
        &mut self,
        dispatch: OwnerDispatchScope,
    ) -> Option<NavigationAttemptId> {
        let owner = self.current_window_execution_context_owner(dispatch)?;
        self.cancel_deferred_page_swap(owner);
        let attempt = self.begin_navigation_lifecycle_attempt("defer-page-swap");
        self.deferred_page_swaps.insert(
            owner,
            DeferredPageSwap {
                attempt,
                commit: None,
            },
        );
        Some(attempt)
    }

    pub(super) fn deferred_page_swap(
        &mut self,
        dispatch: OwnerDispatchScope,
    ) -> Option<&mut DeferredPageSwap> {
        if self.deferred_page_swaps.is_empty() {
            return None;
        }
        let owner = self.current_window_execution_context_owner(dispatch)?;
        self.deferred_page_swaps.get_mut(&owner)
    }

    pub(super) fn cancel_deferred_page_swap(&mut self, owner: WindowExecutionContextOwner) {
        if let Some(swap) = self.deferred_page_swaps.remove(&owner) {
            self.cancel_navigation_lifecycle_attempt(swap.attempt);
        }
    }

    pub(crate) fn defers_top_level_page_swap(&mut self) -> bool {
        self.deferred_page_swap(OwnerDispatchScope::Top).is_some()
    }

    pub(crate) fn resumes_top_level_page_swap(&mut self, attempt: NavigationAttemptId) -> bool {
        self.deferred_page_swap(OwnerDispatchScope::Top)
            .is_some_and(|swap| {
                swap.attempt == attempt && matches!(swap.commit, Some(DeferredCommit::Top(_)))
            })
    }

    pub(crate) fn settle_page_swap(&mut self, attempt: NavigationAttemptId, resume: bool) {
        // A superseded handler may settle after a new navigation has started in
        // the same Window. Never release the new navigation from that reaction.
        let Some(owner) = self
            .deferred_page_swaps
            .iter()
            .find_map(|(owner, swap)| (swap.attempt == attempt).then_some(*owner))
        else {
            return;
        };
        if !resume {
            self.cancel_deferred_page_swap(owner);
            return;
        }
        let swap = self.deferred_page_swaps.remove(&owner).unwrap();
        self.complete_navigation_lifecycle_attempt(attempt);
        match swap.commit {
            // The handler settled before the response reached the renderer.
            None => {}
            Some(DeferredCommit::Top(pending)) => {
                let handoff = pending.handoff;
                self.pending_top_level_navigation =
                    Some(PendingTopLevelNavigation::Location(pending));
                self.handoff_ordinary_page_turn_navigation(handoff);
            }
            // Route completed loads through the usual ownership and load checks.
            Some(DeferredCommit::Child(completion)) => {
                let _ = self.resource_completion_tx.send_child_document(*completion);
            }
            Some(DeferredCommit::Popup(completion)) => {
                let _ = self.resource_completion_tx.send_popup_document(*completion);
            }
        }
    }
}
