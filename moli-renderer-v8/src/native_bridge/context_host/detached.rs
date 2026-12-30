use super::user_interaction_tasks::PendingUserInteractionTaskPayload;
use super::*;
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
    pub(super) fn install_child_document_handle(
        &mut self,
        frame: DomHandle,
        document: DomHandle,
    ) -> Option<DomHandle> {
        // A static frame can commit before the page first enters V8.
        self.traced_child_documents
            .insert(document, TracedChildDocument::Active);
        self.child_browsing_context_document_handles
            .insert(frame, document)
    }

    pub(in crate::native_bridge) fn is_traced_child_document(&self, document: DomHandle) -> bool {
        self.traced_child_documents.contains_key(&document)
    }

    pub(in crate::native_bridge) fn is_retired_child_document(&self, document: DomHandle) -> bool {
        self.traced_child_documents.get(&document) == Some(&TracedChildDocument::Retired)
    }

    pub(in crate::native_bridge) fn refresh_oilpan_ranges(&mut self) {
        self.range_record_registry.drain_finalized_live_records();
    }

    // Called on an already disconnected node while its index page is
    // locked. Inspect host metadata only. Hover matching requires a
    // connected node, so there is no hover root here.
    pub(in crate::native_bridge) fn oilpan_detached_owner(&self, node: DomHandle) -> bool {
        // A registry association describes the registry of a live node.
        // It does not own that node. In particular every ordinary clone
        // can have an explicit registry, even with the document default.
        // Author trees are linked in both directions. Private SVG use
        // instances retain their explicit creation/retirement contract.
        let dom = self.dom_host();
        dom.has_shadow_roots()
            && ((dom.shadow_root_handle(node).is_some()
                && dom.author_shadow_root_handle(node).is_none())
                || (dom.is_shadow_root(node) && dom.author_shadow_root_host(node).is_none()))
    }

    // Called under the Oilpan index page lock. Never resolve a DOM
    // handle here. A Null custom-element association carries no registry.
    pub(in crate::native_bridge) fn oilpan_inert_owner(&self, node: DomHandle) -> bool {
        self.custom_element_registry_associations
            .get(&node)
            .is_some_and(|association| {
                *association != crate::custom_elements::CustomElementRegistryAssociation::Null
            })
            || self.oilpan_detached_owner(node)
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
        for store in std::iter::once(&self.custom_elements)
            .chain(self.child_custom_elements.values())
            .chain(self.scoped_custom_elements.values())
        {
            store.extend_construction_roots(&mut roots);
        }
        // The loader survives removal through dispatch of load/error.
        // A deferred lazy image has no work until it is made eligible.
        for (&node, loader) in &self.image_loaders {
            if !matches!(loader, ImageLoader::Deferred(_)) {
                roots.insert(node);
            }
        }
        for request in self
            .pending_image_decode_requests
            .values()
            .chain(self.retired_image_decode_requests.values())
        {
            if let Some(source) = &request.source {
                roots.insert(source.element);
            }
        }
        self.svg_use_resources.extend_client_roots(&mut roots);
        self.observers.extend_detached_node_roots(&mut roots);
        self.backend_node_registry
            .borrow_mut()
            .extend_detached_node_roots(&mut roots);
        self.extend_pointer_capture_node_roots(&mut roots);
        // These owners are temporary. Rebuild their roots each turn so
        // completing a task releases its nodes without another tree edit.
        roots.extend(self.dom_host().active_element_raw());
        // Retiring a frame disconnects its document and cancels its loads.
        // Keep the active pair and any outstanding navigation alive until
        // those steps complete, including during reentrant script.
        roots.extend(self.child_browsing_contexts.keys().copied());
        roots.extend(
            self.child_browsing_context_document_handles
                .values()
                .copied(),
        );
        roots.extend(
            self.pending_child_document_navigations
                .values()
                .map(|task| task.target.child_handle()),
        );
        roots.extend(self.child_meta_refresh_navigations.keys().copied());
        roots.extend(self.active_child_subresource_request_scopes.iter().copied());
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

    pub(in crate::native_bridge) fn clear_retired_node_caches(&mut self, dead: &RetiredNodes) {
        let shadow_roots = self.dom_host_mut().reap_oilpan_nodes(dead);
        self.style_engine.retire_nodes(dead, &shadow_roots);
        self.disconnected_shadow_roots
            .retain(|root| !dead.contains(*root));
        self.backend_node_registry.borrow_mut().retire_nodes(dead);
        remove_retired(&mut self.image_loaders, dead);
        self.image_resources.retire_nodes(dead);
        self.canvas_resources.retire_nodes(dead);
        for store in std::iter::once(&mut self.custom_elements)
            .chain(self.child_custom_elements.values_mut())
            .chain(self.scoped_custom_elements.values_mut())
        {
            store.retire_nodes(dead);
        }
        self.parser_custom_element_handoff_replacements
            .retain(|from, to| !dead.contains(*from) && !dead.contains(*to));
        if self.observers.prune_observations(dead) {
            self.dom_host().set_mutation_observer_records_enabled(
                self.observers.has_active_mutation_observation(),
            );
        }
        // Past names are only observable while the item still belongs to
        // its form. Forget stale IDs without turning this cache into a root.
        if !self.form_past_named_items.is_empty() {
            self.form_past_named_items
                .retain(|(form, _), item| !dead.contains(*form) && !dead.contains(*item));
        }
        // Retarget order among surviving associations matters to scoped
        // upgrades. Remove only dead keys. Weak clearing never needs to
        // inspect a dead payload or touch a registry's JS wrapper.
        let associations = &mut self.custom_element_registry_associations;
        if !associations.is_empty() {
            if associations.len() <= dead.len() {
                associations.retain_with_order(|&node, _| !dead.contains(node));
            } else {
                for node in dead.ids() {
                    associations.remove(&node);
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
        // A page can discard many thousands of nodes while a single
        // iframe is open. Check the enrolled documents against the mask.
        let retired = self
            .traced_child_documents
            .extract_if(|id, _| dead.contains(*id))
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for document in retired {
            self.dom_host_mut().forget_retired_document(document);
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
