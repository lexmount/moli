use super::{
    policy::{TreeMutationSideEffectSource, TreeMutationSourceProfile},
    removal::TreeRemovalPlan,
};
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

impl DocumentRuntime {
    fn focus_is_in_changing_subtrees(&self, roots: &[DomHandle], active: DomHandle) -> bool {
        let mut current = Some(active);
        while let Some(handle) = current {
            if roots.contains(&handle) {
                return true;
            }
            current = self
                .dom_host
                .parent_node(handle)
                .or_else(|| self.dom_host.shadow_root_host(handle));
        }
        false
    }

    pub(super) fn focus_reset_handle_before_tree_change(
        &self,
        roots: &[DomHandle],
        lifecycle_connected_roots: &[DomHandle],
    ) -> Option<DomHandle> {
        if lifecycle_connected_roots.is_empty() {
            return None;
        }
        let active = self.active_element_handle()?;
        self.focus_is_in_changing_subtrees(roots, active)
            .then_some(active)
    }

    pub(super) fn reset_focus_before_tree_removal(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        removal_plan: &TreeRemovalPlan,
        profile: TreeMutationSourceProfile,
    ) {
        // Focus events must still propagate through the old parent chain.
        match profile.source {
            TreeMutationSideEffectSource::JsDomApi => {
                if let Some(active) = removal_plan.focus_reset_handle_before_remove {
                    crate::native_bridge::element::reset_focus_from_previous_handle(
                        scope, host_ptr, active,
                    );
                }
            }
            TreeMutationSideEffectSource::ParserTreeSink => {}
        }
    }
}
