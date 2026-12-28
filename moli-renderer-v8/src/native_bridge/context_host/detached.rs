use super::user_interaction_tasks::PendingUserInteractionTaskPayload;
use super::*;
use crate::document_runtime::EventTargetHandle;
use moli_dom::native::oilpan::RetiredNodes;

// A large detached tree can die without ever requesting layout. Scan a
// small cache once. For a few deaths on a large page, remove just those IDs.
fn remove_retired<V>(cache: &mut HashMap<DomHandle, V>, dead: &RetiredNodes) {
    if cache.is_empty() {
        return;
    }
    if cache.capacity() <= dead.len() {
        cache.retain(|&node, _| !dead.contains(node));
    } else {
        for node in dead.ids() {
            cache.remove(&node);
        }
    }
    if cache.capacity() > 1024 && cache.len() < cache.capacity() / 4 {
        cache.shrink_to_fit();
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn refresh_oilpan_ranges(&mut self) {
        self.range_record_registry.drain_finalized_live_records();
    }

    // Called on an already disconnected node while its index page is
    // locked. Inspect host metadata only. Hover matching requires a
    // connected node, so there is no hover root here.
    pub(in crate::native_bridge) fn oilpan_detached_owner(&self, node: DomHandle) -> bool {
        use crate::custom_elements::{CustomElementRegistryAssociation, CustomElementRegistryKey};
        // Adoption can leave an ordinary node explicitly associated with
        // the page's registry. The association records lookup order, not an
        // upgrade candidate. Keep scoped and child registries conservative.
        self.custom_element_registry_associations
            .get(&node)
            .is_some_and(|association| {
                !matches!(
                    association,
                    CustomElementRegistryAssociation::Null
                        | CustomElementRegistryAssociation::Registry(
                            CustomElementRegistryKey::Global
                        )
                )
            })
            || self.dom_host().shadow_root_handle(node).is_some()
    }

    // Called under the Oilpan index page lock. Never resolve a DOM
    // handle here. A Null custom-element association carries no registry.
    pub(in crate::native_bridge) fn oilpan_inert_owner(&self, node: DomHandle) -> bool {
        self.custom_element_registry_associations
            .get(&node)
            .is_some_and(|association| {
                *association != crate::custom_elements::CustomElementRegistryAssociation::Null
            })
            || self.dom_host().shadow_root_handle(node).is_some()
    }

    pub(in crate::native_bridge) fn can_collect_detached_elements(&self) -> bool {
        self.context_host_lifecycle.get() == crate::util::ContextHostLifecycle::Active
            && !self.has_unfinished_root_document_parser_stream()
    }

    // Sources that can acquire a handle indirectly, without taking the leaf
    // as a JS receiver or argument (e.g. a mutation's previous sibling).
    pub(in crate::native_bridge) fn detached_node_roots(&self) -> HashSet<DomHandle> {
        let mut roots = HashSet::new();
        self.range_record_registry
            .extend_detached_node_roots(&mut roots);
        self.value_ranges.extend_detached_node_roots(&mut roots);
        self.selection_record_registry
            .extend_detached_node_roots(&mut roots);
        self.animation_service
            .extend_detached_node_roots(&mut roots);
        roots.extend(self.rendering.rendering_events.borrow().node_roots());
        self.bridge.traversal.extend_detached_node_roots(&mut roots);
        self.custom_element_reactions()
            .extend_detached_node_roots(&mut roots);
        self.observers.extend_detached_node_roots(&mut roots);
        self.backend_node_registry
            .borrow()
            .extend_detached_node_roots(&mut roots);
        self.extend_pointer_capture_node_roots(&mut roots);
        // These owners are temporary. Rebuild their roots each turn so
        // completing a task releases its nodes without another tree edit.
        roots.extend(self.dom_host().active_element_raw());
        roots.extend(self.synthetic_clicks_in_progress.iter().copied());
        roots.extend(self.pending_slotchange_slots.iter().copied());
        roots.extend(self.deferred_slotchange_slots.iter().copied());
        roots.extend(
            self.element_toggle_events
                .iter()
                .flat_map(|task| task.payload().node_roots()),
        );
        roots.extend(self.constructing_form_data_forms.iter().copied());
        roots.extend(self.active_form_submission_forms.iter().copied());
        roots.extend(self.pending_form_submission_child_targets.keys().copied());
        if let Some(commit) = &self.pending_text_control_change_commit {
            roots.insert(commit.handle);
        }
        if let Some((submitter, _, _)) = self.active_image_submitter_coordinate {
            roots.insert(submitter);
        }
        roots.extend(
            self.user_interaction_tasks
                .iter()
                .filter_map(|task| match task.payload() {
                    PendingUserInteractionTaskPayload::EventTarget(node) => Some(*node),
                    _ => None,
                }),
        );
        for (&popover, &target) in &self.popover_focus_restore_targets {
            roots.insert(popover);
            roots.extend(target);
        }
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
        self.clear_retired_node_caches(&RetiredNodes::from_ids(nodes));
    }

    pub(in crate::native_bridge) fn retire_detached_subtree(&mut self, nodes: &[DomHandle]) {
        self.dom_host_mut().retire_detached_element_subtree(nodes);
        self.clear_retired_node_caches(&RetiredNodes::from_ids(nodes));
    }

    pub(in crate::native_bridge) fn clear_retired_node_caches(&mut self, dead: &RetiredNodes) {
        // Past names are only observable while the item still belongs to
        // its form. Forget stale IDs without turning this cache into a root.
        if !self.form_past_named_items.is_empty() {
            self.form_past_named_items
                .retain(|(form, _), item| !dead.contains(*form) && !dead.contains(*item));
        }
        // An adopted node can outlive its original Document. Remove its
        // ordered registration independently of the factory document set.
        let associations = &mut self.custom_element_registry_associations;
        if !associations.is_empty() {
            if associations.capacity() <= dead.len() {
                associations.retain(|&node, _| !dead.contains(node));
            } else {
                for id in dead.ids() {
                    associations.remove(&id);
                }
            }
            if associations.capacity() > 1024 && associations.len() < associations.capacity() / 4 {
                associations.shrink_to_fit();
            }
        }
        if self.bridge.identity.has_inert_html_documents() {
            for id in dead.ids() {
                if self.bridge.identity.forget_inert_html_document(id) {
                    self.forget_inert_document_execution_context(id);
                    self.dom_host_mut().forget_retired_document(id);
                }
            }
        }
        self.bridge.identity.retire_node_reflectors(dead);
        remove_retired(&mut self.character_data_utf16_overrides, dead);
        remove_retired(self.layout_rect_cache.get_mut(), dead);
        remove_retired(self.layout_flow_top_cache.get_mut(), dead);
        remove_retired(self.layout_mock_rendered_element_cache.get_mut(), dead);
        remove_retired(self.layout_preceding_flow_count_cache.get_mut(), dead);
        remove_retired(self.layout_flow_prefix_cursor_cache.get_mut(), dead);
    }
}
