use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

impl DocumentRuntime {
    pub(super) fn focus_within_path_before_tree_change(
        &self,
        roots: &[DomHandle],
    ) -> Vec<DomHandle> {
        let dom = &self.dom_host;
        let Some(root) = dom.focus_within_root() else {
            return Vec::new();
        };
        if !roots.iter().any(|&node| dom.is_connected(node)) {
            return Vec::new();
        }
        // A subtree outside the top-layer boundary can still disconnect the root.
        let tree_ancestors = std::iter::successors(Some(root), |&node| {
            dom.parent_node(node).or_else(|| dom.shadow_root_host(node))
        });
        if dom
            .focus_within_ancestors(Some(root))
            .chain(tree_ancestors)
            .any(|ancestor| roots.contains(&ancestor))
        {
            dom.focus_within_ancestors(Some(root)).collect()
        } else {
            Vec::new()
        }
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
        roots
            .iter()
            .any(|root| *root == active || self.is_ancestor_of(*root, active))
            .then_some(active)
    }

    pub(super) fn reset_focus_for_non_preserving_connected_move_before_insert(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_roots: &[DomHandle],
        was_connected: bool,
    ) {
        if !was_connected {
            return;
        }
        let Some(active) = self.active_element_handle() else {
            return;
        };
        if insertion_roots
            .iter()
            .any(|root| *root == active || self.is_ancestor_of(*root, active))
        {
            crate::native_bridge::element::update_focus(scope, host_ptr, None);
        }
    }
}
