use super::*;
use crate::{
    dom::native::{CustomElementState, DocumentReadyState, Node, NodeType},
    native_bridge::DetachedNodeSweep,
};

impl PageScriptHost {
    pub(crate) fn prepare_detached_node_sweep(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
    ) -> Option<DetachedNodeSweep> {
        // Parser stacks and queued toggle sources can hold native-only
        // handles. Wait for those operations to settle before collecting.
        if self.context_host_lifecycle.get() != crate::util::ContextHostLifecycle::Active
            || self.has_unfinished_root_document_parser_stream()
            || self.dom_host().document_ready_state() == Some(DocumentReadyState::Loading)
            || !self.element_toggle_events.is_empty()
        {
            return None;
        }
        let context = self.page_default_context(scope)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        let trees = self.collectible_detached_trees();
        Some(
            self.bridge
                .identity
                .prepare_detached_node_sweep(scope, trees),
        )
    }

    pub(crate) fn finish_detached_node_sweep(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        sweep: DetachedNodeSweep,
    ) {
        // The owner retains this context across synchronous collection.
        let context = self
            .page_default_context(scope)
            .expect("detached node sweep context");
        let scope = &mut v8::ContextScope::new(scope, context);
        let handles = self
            .bridge
            .identity
            .finish_detached_node_sweep(scope, sweep);
        self.dom_host_mut().reclaim_detached_nodes(&handles);
        for handle in handles {
            self.character_data_utf16_overrides.remove(&handle);
            self.layout_rect_cache.get_mut().remove(&handle);
            self.layout_flow_top_cache.get_mut().remove(&handle);
            self.layout_mock_rendered_element_cache
                .get_mut()
                .remove(&handle);
            self.layout_preceding_flow_count_cache
                .get_mut()
                .remove(&handle);
            self.layout_flow_prefix_cursor_cache
                .get_mut()
                .remove(&handle);
        }
    }

    fn collectible_detached_trees(&mut self) -> Vec<Vec<DomHandle>> {
        // These registries can rediscover detached nodes through native
        // handles, even if JS currently holds no wrapper for the tree.
        let mut roots = HashSet::new();
        self.range_record_registry
            .extend_detached_node_roots(&mut roots);
        self.selection_record_registry
            .extend_detached_node_roots(&mut roots);
        self.bridge.identity.extend_detached_node_roots(&mut roots);
        self.bridge.traversal.extend_detached_node_roots(&mut roots);
        self.observers.extend_detached_node_roots(&mut roots);
        self.backend_node_registry
            .borrow()
            .extend_detached_node_roots(&mut roots);
        self.extend_event_target_node_roots(&mut roots);
        self.extend_pointer_capture_node_roots(&mut roots);
        #[cfg(feature = "devtools")]
        {
            roots.extend(self.mouse_press_handle());
            roots.extend(self.mouse_event_target());
        }
        roots.extend(self.user_interaction_tasks.iter().filter_map(|pending| {
            match pending.payload() {
                super::user_interaction_tasks::PendingUserInteractionTaskPayload::EventTarget(handle) => Some(*handle),
                _ => None,
            }
        }));
        roots.extend(
            self.popover_focus_restore_targets
                .values()
                .flatten()
                .copied(),
        );
        roots.extend(self.custom_element_registry_associations.keys().copied());

        let dom = self.dom_host();
        dom.extend_detached_node_roots(&mut roots);
        let main_document = dom.document_handle();
        let eligible = |node: &Node| {
            node.owner_document() == Some(main_document)
                && !node.flags().connected()
                && !roots.contains(&node.id())
                && ordinary_light_tree_node(node)
                && dom.shadow_root_handle(node.id()).is_none()
        };

        dom.dom()
            .nodes()
            .filter_map(|root| {
                if root.parent_node().is_some() || !eligible(root) {
                    return None;
                }

                let mut nodes = Vec::new();
                let mut pending = vec![root.id()];
                while let Some(handle) = pending.pop() {
                    if !dom.node(handle).is_some_and(eligible) {
                        return None;
                    }
                    nodes.push(handle);
                    pending.extend(dom.child_handles(handle));
                }
                Some(nodes)
            })
            .collect()
    }
}

// This pass covers ordinary HTML light trees. Elements that participate in
// resource loading, document/template ownership, or other native lifecycles
// keep their existing lifetime until those owners can join the sweep.
fn ordinary_light_tree_node(node: &Node) -> bool {
    if matches!(node.node_type(), NodeType::Text | NodeType::Comment) {
        return true;
    }
    node.as_element().is_some_and(|element| {
        element.namespace() == "http://www.w3.org/1999/xhtml"
            && element.custom_element_state() == CustomElementState::Uncustomized
            && !element.popover_open()
            && matches!(
                element.local_name(),
                "a" | "abbr"
                    | "article"
                    | "aside"
                    | "b"
                    | "blockquote"
                    | "br"
                    | "code"
                    | "dd"
                    | "div"
                    | "dl"
                    | "dt"
                    | "em"
                    | "figcaption"
                    | "figure"
                    | "footer"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "header"
                    | "i"
                    | "li"
                    | "main"
                    | "nav"
                    | "ol"
                    | "p"
                    | "pre"
                    | "section"
                    | "small"
                    | "span"
                    | "strong"
                    | "ul"
            )
    })
}
