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
        // Move URL bases into the destination style world before resolving
        // styles. The admitted declarations already travel with the node.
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
        // Reactions and resource callbacks above may have moved a frame
        // into these roots. Trust the light-tree scan only while it is
        // current and no shadow tree can contribute an extra owner.
        let check_frames = insertion_plan.subtree_plan.may_have_frame_owners
            || !insertion_plan.subtree_plan_is_current(self.dom_host.dom_version())
            || self.dom_host.has_shadow_roots();
        for &root in insertion_plan.insertion_roots {
            unsafe { &mut *host_ptr }.clear_disconnected_shadow_roots_in_subtree(root);
            if !check_frames {
                continue;
            }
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
