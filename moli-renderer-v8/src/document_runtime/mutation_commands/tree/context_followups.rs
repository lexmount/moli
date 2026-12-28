use super::insertion_plan::TreeInsertionPlan;
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

impl DocumentRuntime {
    pub(super) fn apply_tree_insertion_context_changes(
        &self,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
    ) {
        self.apply_node_iterator_pre_remove_plans(host_ptr, &insertion_plan.node_iterator_plan);
        // The DOM already has its new owner. Move the style metadata before
        // connection checks so implicit adoption preserves an existing CSP
        // decision just like document.adoptNode().
        if insertion_plan.adoption.crosses_documents() {
            for &root in insertion_plan.insertion_roots {
                unsafe { &mut *host_ptr }.migrate_inline_style_metadata_in_subtree(root);
            }
        }
    }

    pub(super) fn sync_tree_insertion_context_followups(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
    ) {
        for &root in insertion_plan.insertion_roots {
            unsafe { &mut *host_ptr }.clear_disconnected_shadow_roots_in_subtree(root);
            PageScriptHost::drop_child_browsing_contexts_moved_into_own_document_subtree(
                scope, host_ptr, root,
            );
            unsafe { &mut *host_ptr }.sync_child_browsing_context_subtree(scope, root);
        }
    }

    pub(super) fn drop_child_browsing_context_subtrees(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        roots: &[DomHandle],
    ) {
        for &root in roots {
            PageScriptHost::drop_child_browsing_context_subtree_with_window_realm(
                scope, host_ptr, root,
            );
        }
    }
}
