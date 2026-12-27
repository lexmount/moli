use super::user_interaction_tasks::PendingUserInteractionTaskPayload;
use super::*;
use crate::document_runtime::EventTargetHandle;

impl PageScriptHost {
    pub(in crate::native_bridge) fn refresh_oilpan_ranges(&mut self) {
        self.range_record_registry.drain_finalized_live_records();
    }

    // Called on an already disconnected node while its index page is
    // locked. Inspect host metadata only. Hover matching requires a
    // connected node, so there is no hover root here.
    pub(in crate::native_bridge) fn oilpan_detached_owner(&self, node: DomHandle) -> bool {
        self.custom_element_registry_associations
            .contains_key(&node)
            || self.dom_host().shadow_root_handle(node).is_some()
            || self.dom_host().active_element_raw() == Some(node)
    }

    pub(in crate::native_bridge) fn can_collect_detached_elements(&self) -> bool {
        self.context_host_lifecycle.get() == crate::util::ContextHostLifecycle::Active
            && !self.has_unfinished_root_document_parser_stream()
            && self.element_toggle_events.is_empty()
            && !self.has_rendering_events()
    }

    // Sources that can acquire a handle indirectly, without taking the leaf
    // as a JS receiver or argument (e.g. a mutation's previous sibling).
    pub(in crate::native_bridge) fn detached_node_roots(&self) -> HashSet<DomHandle> {
        let mut roots = HashSet::new();
        self.range_record_registry
            .extend_detached_node_roots(&mut roots);
        self.selection_record_registry
            .extend_detached_node_roots(&mut roots);
        self.animation_service
            .extend_detached_node_roots(&mut roots);
        self.bridge.traversal.extend_detached_node_roots(&mut roots);
        self.observers.extend_detached_node_roots(&mut roots);
        self.backend_node_registry
            .borrow()
            .extend_detached_node_roots(&mut roots);
        self.extend_pointer_capture_node_roots(&mut roots);
        roots.extend(
            self.user_interaction_tasks
                .iter()
                .filter_map(|task| match task.payload() {
                    PendingUserInteractionTaskPayload::EventTarget(node) => Some(*node),
                    _ => None,
                }),
        );
        roots.extend(
            self.popover_focus_restore_targets
                .values()
                .flatten()
                .copied(),
        );
        #[cfg(feature = "devtools")]
        roots.extend(self.mouse_input.presses.values().copied());
        roots
    }

    pub(in crate::native_bridge) fn can_release_element(&self, node: DomHandle) -> bool {
        self.dom_host().is_detached_element_candidate(node)
            && !self.events.contains_target(EventTargetHandle::Node(node))
            && !self
                .custom_element_registry_associations
                .contains_key(&node)
    }

    pub(in crate::native_bridge) fn retire_detached_elements(&mut self, nodes: &[DomHandle]) {
        if nodes.is_empty() {
            return;
        }
        self.dom_host_mut().retire_detached_element_leaves(nodes);
        self.clear_retired_element_layout(nodes);
    }

    pub(in crate::native_bridge) fn retire_detached_subtree(&mut self, nodes: &[DomHandle]) {
        self.dom_host_mut().retire_detached_element_subtree(nodes);
        self.clear_retired_element_layout(nodes);
    }

    pub(in crate::native_bridge) fn clear_retired_element_layout(&mut self, nodes: &[DomHandle]) {
        for node in nodes {
            self.layout_rect_cache.get_mut().remove(node);
            self.layout_flow_top_cache.get_mut().remove(node);
            self.layout_mock_rendered_element_cache
                .get_mut()
                .remove(node);
            self.layout_preceding_flow_count_cache
                .get_mut()
                .remove(node);
            self.layout_flow_prefix_cursor_cache.get_mut().remove(node);
        }
    }
}
