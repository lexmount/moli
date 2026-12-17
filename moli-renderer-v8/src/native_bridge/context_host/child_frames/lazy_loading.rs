use super::*;
use crate::native_bridge::element::lazy_loading::LazyLoadTarget;

// The parent load event remains independent of a lazy navigation even after
// intersection or a change to loading=eager starts the child request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ChildFrameLoading {
    #[default]
    Eager,
    Deferred,
    Resumed,
}

impl ChildBrowsingContextEntry {
    pub(in crate::native_bridge::context_host) fn delays_parent_load(&self) -> bool {
        self.loading == ChildFrameLoading::Eager
    }
}

impl PageScriptHost {
    pub(super) fn should_defer_iframe_navigation(&self, handle: DomHandle) -> bool {
        // Only realtime pages publish viewport samples independently of
        // screenshots or explicit geometry queries.
        self.layout_policy.is_realtime() && LazyLoadTarget::Iframe.uses_lazy_loading(self, handle)
    }

    pub(crate) fn cancel_deferred_iframe_navigation(&mut self, handle: DomHandle) {
        if self
            .child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| entry.loading == ChildFrameLoading::Deferred)
        {
            self.cancel_pending_child_browsing_context_navigation(handle);
        }
    }

    pub(crate) fn iframe_loading_attribute_changed(&mut self, handle: DomHandle) {
        if !self.should_defer_iframe_navigation(handle) {
            self.resume_lazy_iframe_navigation(handle);
        }
    }

    pub(crate) fn resume_revealed_lazy_iframes(&mut self) {
        if !self
            .child_browsing_contexts
            .values()
            .any(|entry| entry.loading == ChildFrameLoading::Deferred)
        {
            return;
        }
        // Sample each deferred owner in its own document. Queue siblings in
        // document order, independently of the child registry's hash order.
        for handle in self.child_browsing_context_handles_in_document_order() {
            if self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| entry.loading == ChildFrameLoading::Deferred)
                && let Some(document) = self.dom_host().owner_document_handle(handle)
                && self.with_latest_layout_tree_for_document(document, |tree| {
                    LazyLoadTarget::Iframe.is_near_live_viewport(self, document, tree, handle)
                }) == Some(true)
            {
                self.resume_lazy_iframe_navigation(handle);
            }
        }
    }

    fn resume_lazy_iframe_navigation(&mut self, handle: DomHandle) {
        if !self.child_browsing_context_is_live(handle) {
            return;
        }
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            return;
        };
        if entry.loading != ChildFrameLoading::Deferred {
            return;
        }
        let Some(navigation) = entry.pending_attribute_navigation.as_mut() else {
            return;
        };
        entry.loading = ChildFrameLoading::Resumed;
        navigation.navigation_start = (std::time::Instant::now(), std::time::SystemTime::now());
        self.queue_child_browsing_context_navigation_commit(handle);
    }
}
