use super::*;
use crate::forms::InputType;
use crate::native::{CustomElementState, DomStringValue, SelectedFile};

fn is_checked_radio(element: &Element) -> bool {
    element.is_html_input() && element.input_type() == InputType::Radio && element.checked()
}

#[derive(Default)]
pub(super) struct TreeMutationSnapshot {
    pub(super) may_have_id_bindings: bool,
    pub(super) style_free: bool,
    pub(super) check_candidates: bool,
    pub(super) relink: super::owner_lifecycle::Relink,
    internal_controls: Vec<DomHandle>,
    external_controls: Vec<DomHandle>,
    pub(super) checked_radios: Vec<(DomHandle, Option<DomHandle>)>,
    pub(super) options: Vec<(DomHandle, Option<DomHandle>, bool)>,
}

impl TreeMutationSnapshot {
    pub(super) fn from_parser_fragment(children: crate::native::ParsedFragmentChildren) -> Self {
        // The literal grammar excludes form owners, inputs and options.
        Self {
            may_have_id_bindings: children.has_ids,
            // Ordinary HTML grammar excludes meta, link and style elements.
            style_free: !children.has_style,
            ..Self::default()
        }
    }
}

impl DomHost {
    // Collect the pre-mutation facts in light-tree order. The splice does
    // not change parser associations or run script. The same internal
    // controls can therefore be checked against their new roots afterward.
    pub(super) fn tree_mutation_snapshot(
        &self,
        roots: &[DomHandle],
        inserting: bool,
        mut removal: Option<&mut document::SubtreeRemovalContext>,
    ) -> TreeMutationSnapshot {
        // The ordinary traversal below excludes shadow trees. Always keep
        // the scope-aware scan when a shadow root might contribute IDs.
        let mut snapshot = TreeMutationSnapshot {
            may_have_id_bindings: self.has_shadow_roots(),
            style_free: inserting && !self.has_shadow_roots(),
            // A materialized named index may need to forget an earlier value
            // even if the element no longer has an id or a name.
            check_candidates: inserting
                && (self.has_shadow_roots()
                    || self.id_index.borrow().is_some()
                    || self.name_index.borrow().is_some()),
            ..Default::default()
        };
        let mut forms = Vec::new();
        let moving = inserting && removal.is_some();
        for root in self.dom.root_refs(roots) {
            for node in std::iter::once(root).chain(root.descendants()) {
                if moving {
                    snapshot.relink.observe(node);
                }
                let Some(element) = node.data().as_element() else {
                    continue;
                };
                // Unpublished parser elements carry neither attributes
                // nor registrations and cannot already be shadow hosts.
                let Some(handle) = node.existing_id() else {
                    continue;
                };
                if let Some(context) = removal.as_deref_mut() {
                    self.record_removal_context(context, handle, element);
                }
                if !snapshot.may_have_id_bindings && element.id().is_some() {
                    snapshot.may_have_id_bindings = true;
                }
                if snapshot.style_free
                    && (element.attribute("style").is_some()
                        || element.is_inline_style_element()
                        // Manifest invalidation matches mixed-case link
                        // names even in XML documents.
                        || element.local_name().eq_ignore_ascii_case("link")
                        || element.local_name().eq_ignore_ascii_case("meta"))
                {
                    snapshot.style_free = false;
                }
                if element.is_html_element("form") {
                    snapshot.check_candidates |= inserting && element.is_declarative_tool_form();
                    forms.push(handle);
                }
                if element.parser_associated_form_owner().is_some() {
                    snapshot.internal_controls.push(handle);
                }
                if inserting {
                    // The post-splice walk also reports inserted meta elements
                    // for refresh and policy processing, even with cold indexes.
                    if !snapshot.check_candidates
                        && (element.is_html_element("meta")
                            || is_html_frame_owner_candidate(
                                element.local_name(),
                                element.namespace(),
                            )
                            || self.element_query_index.borrow().records_element(element))
                    {
                        snapshot.check_candidates = true;
                    }
                    if element.is_html_option() {
                        snapshot.options.push((
                            handle,
                            self.option_nearest_ancestor_select(handle),
                            element.selected(),
                        ));
                    } else if is_checked_radio(element) {
                        snapshot
                            .checked_radios
                            .push((handle, self.form_control_owner(handle)));
                    }
                }
            }
        }
        snapshot.external_controls = self.external_controls_for_removed_forms(roots, &forms);
        snapshot
    }

    // A parser-associated form can have controls outside the moved subtree.
    fn external_controls_for_removed_forms(
        &self,
        roots: &[DomHandle],
        removed_forms: &[DomHandle],
    ) -> Vec<DomHandle> {
        if removed_forms.is_empty() {
            return Vec::new();
        }

        let mut search_roots = Vec::new();
        for root in roots.iter().filter_map(|root| self.root_node_handle(*root)) {
            if !search_roots.contains(&root) {
                search_roots.push(root);
            }
        }
        search_roots
            .into_iter()
            .flat_map(|search_root| {
                self.collect_matching_elements(search_root, true, |handle| {
                    self.parser_associated_form_owner(handle)
                        .is_some_and(|owner| removed_forms.contains(&owner))
                        && !roots.iter().any(|root| self.contains(*root, handle))
                })
            })
            .collect()
    }

    pub(super) fn reset_parser_form_owners_after_subtree_removal(
        &mut self,
        snapshot: &TreeMutationSnapshot,
    ) {
        for &control in &snapshot.external_controls {
            self.clear_parser_associated_form_owner(control);
        }
        for &control in &snapshot.internal_controls {
            let Some(owner) = self.parser_associated_form_owner(control) else {
                continue;
            };
            if self.root_node_handle(control) != self.root_node_handle(owner) {
                self.clear_parser_associated_form_owner(control);
            }
        }
    }

    pub(super) fn reset_parser_form_owners_after_subtree_insertion(
        &mut self,
        inserted_roots: &[DomHandle],
        had_implicit_removal: bool,
        snapshot: &TreeMutationSnapshot,
    ) {
        for &control in &snapshot.external_controls {
            self.clear_parser_associated_form_owner(control);
        }

        for &control in &snapshot.internal_controls {
            let Some(owner) = self.parser_associated_form_owner(control) else {
                continue;
            };
            let preserves_parser_owner = if had_implicit_removal {
                inserted_roots
                    .iter()
                    .any(|root| self.contains(*root, owner))
            } else {
                self.root_node_handle(control) == self.root_node_handle(owner)
            };
            if !preserves_parser_owner {
                self.clear_parser_associated_form_owner(control);
            }
        }
    }

    pub(super) fn reset_parser_form_owner_for_form_attribute_mutation(
        &mut self,
        handle: DomHandle,
    ) {
        if !self
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(is_builtin_reassociateable_form_associated_element)
        {
            return;
        }
        self.clear_parser_associated_form_owner(handle);
    }

    fn parser_associated_form_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        self.node(handle)
            .and_then(Node::as_element)
            .and_then(Element::parser_associated_form_owner)
    }

    fn clear_parser_associated_form_owner(&mut self, handle: DomHandle) {
        let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return;
        };
        let _ = element.set_parser_associated_form_owner(None);
    }

    pub fn set_element_prefix(&mut self, handle: DomHandle, prefix: Option<String>) -> bool {
        let (previous_qualified_name, current_qualified_name) = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            let previous_qualified_name = element.qualified_name();
            if !element.set_prefix(prefix) {
                return false;
            }
            (previous_qualified_name, element.qualified_name())
        };
        self.rekey_qualified_name_query_index_candidate(
            handle,
            &previous_qualified_name,
            &current_qualified_name,
        );
        self.record_mutation(MutationScope::QueryState, [handle]);
        true
    }

    pub fn set_custom_element_is_name(
        &mut self,
        handle: DomHandle,
        is_name: Option<String>,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_custom_element_is_name(is_name)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn set_user_validity(&mut self, handle: DomHandle, value: bool) -> bool {
        let changed = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_user_validity(value));
        if changed {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        changed
    }

    pub fn set_custom_element_state(
        &mut self,
        handle: DomHandle,
        state: CustomElementState,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_custom_element_state(state)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn custom_state_names(&self, handle: DomHandle) -> Vec<String> {
        self.node(handle)
            .and_then(Node::as_element)
            .map(|element| element.custom_states().iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn has_custom_state(&self, handle: DomHandle, state: &str) -> bool {
        self.node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.has_custom_state(state))
    }

    pub fn insert_custom_state(&mut self, handle: DomHandle, state: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.insert_custom_state(state)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn remove_custom_state(&mut self, handle: DomHandle, state: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.remove_custom_state(state)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn clear_custom_states(&mut self, handle: DomHandle) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.clear_custom_states()
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn set_input_value(&mut self, handle: DomHandle, value: &str) -> bool {
        // Reflected writes also change attribute selectors and serialized markup.
        if self
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.input_value_reflects_content_attribute())
        {
            return self.set_attribute_ns(handle, None, None, "value", value);
        }
        let has_connected_datalist =
            self.is_connected(handle) && self.input_datalist_handle(handle).is_some();
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            let mut did_change =
                element.prepare_datalist_text_decoration_for_value_mutation(has_connected_datalist);
            did_change |= element.set_input_value(value);
            did_change
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_input_value_with_dirty(
        &mut self,
        handle: DomHandle,
        value: &str,
        dirty: bool,
    ) -> bool {
        let has_connected_datalist =
            self.is_connected(handle) && self.input_datalist_handle(handle).is_some();
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            let mut did_change =
                element.prepare_datalist_text_decoration_for_value_mutation(has_connected_datalist);
            did_change |= element.set_input_value_with_dirty(value, dirty);
            did_change
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_input_value_from_user_edit(&mut self, handle: DomHandle, value: &str) -> bool {
        let has_connected_datalist =
            self.is_connected(handle) && self.input_datalist_handle(handle).is_some();
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            let mut did_change =
                element.prepare_datalist_text_decoration_for_value_mutation(has_connected_datalist);
            did_change |= element.set_input_value_from_user_edit(value);
            did_change
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_autofilled_state(&mut self, handle: DomHandle, autofilled: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_autofilled(autofilled)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn set_input_files(&mut self, handle: DomHandle, files: Vec<SelectedFile>) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selected_files(files)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_selection_range(&mut self, handle: DomHandle, start: u32, end: u32) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selection_range(start, end)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_selection_range_with_direction(
        &mut self,
        handle: DomHandle,
        start: u32,
        end: u32,
        direction: &str,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selection_range_with_direction(start, end, direction)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_selection_start(&mut self, handle: DomHandle, start: u32) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selection_start(start)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_selection_end(&mut self, handle: DomHandle, end: u32) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selection_end(end)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_selection_direction(&mut self, handle: DomHandle, direction: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selection_direction(direction)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_custom_validation_message(&mut self, handle: DomHandle, message: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_custom_validation_message(message)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_popover_open(&mut self, handle: DomHandle, open: bool) -> DomMutationEffects {
        let focus_before = self.focus_before_top_layer_change(handle);
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return DomMutationEffects::default();
            };
            element.set_popover_open(open)
        };
        if !did_change {
            return DomMutationEffects::default();
        }
        let owner = self.owner_document_handle(handle);
        // A hide/show pair can move a popover above another top-layer entry
        // without changing its final style. A lone popover can still reuse
        // the publication when :popover-open settles back to its old value.
        let stacks_above_another = open
            && owner
                .and_then(|document| self.node(document))
                .and_then(Node::as_document)
                .is_some_and(|document| !document.top_layer().is_empty());
        self.dom.update_top_layer(owner, handle, open);
        let change = if stacks_above_another {
            LayoutInputChange::Native(LayoutTargetChange::Node)
        } else {
            LayoutInputChange::Style
        };
        self.record_mutation_with_layout_input(MutationScope::LocalState, [handle], change);
        let mut effects = DomMutationEffects::changed();
        self.finish_focus_mutation(focus_before, &mut effects);
        effects
    }

    pub fn set_web_mcp_activity(&mut self, handle: DomHandle, form: bool, submit: bool) -> bool {
        let changed = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_web_mcp_activity(form, submit));
        if changed {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        changed
    }

    pub fn set_dialog_modal(&mut self, handle: DomHandle, modal: bool) -> bool {
        self.set_dialog_modal_effects(handle, modal).did_change()
    }

    pub fn set_dialog_modal_effects(
        &mut self,
        handle: DomHandle,
        modal: bool,
    ) -> DomMutationEffects {
        let focus_before = self.focus_before_top_layer_change(handle);
        if !self.dom.set_dialog_modal(handle, modal) {
            return DomMutationEffects::default();
        }
        self.record_mutation(MutationScope::LocalState, [handle]);
        let mut effects = DomMutationEffects::changed();
        self.finish_focus_mutation(focus_before, &mut effects);
        effects
    }

    pub fn set_dialog_return_value(&mut self, handle: DomHandle, value: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_dialog_return_value(value)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_paused(&mut self, handle: DomHandle, paused: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_paused(paused)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_preserves_pitch(&mut self, handle: DomHandle, preserves_pitch: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_preserves_pitch(preserves_pitch)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_volume(&mut self, handle: DomHandle, volume: f64) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_volume(volume)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_muted(&mut self, handle: DomHandle, muted: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_muted(muted)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_seeking(&mut self, handle: DomHandle, seeking: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_seeking(seeking)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn media_seek_token(&self, handle: DomHandle) -> Option<u64> {
        self.node(handle)
            .and_then(Node::as_element)
            .filter(|element| element.is_html_media())
            .map(Element::media_seek_token)
    }

    pub fn advance_media_seek_token(&mut self, handle: DomHandle) -> Option<u64> {
        self.node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .and_then(Element::advance_media_seek_token)
    }

    pub fn set_media_playback_rate(&mut self, handle: DomHandle, rate: f64) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_playback_rate(rate)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_default_playback_rate(&mut self, handle: DomHandle, rate: f64) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_default_playback_rate(rate)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_current_src(&mut self, handle: DomHandle, selected_url: &str) {
        if let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.set_media_current_src(selected_url);
        }
    }

    pub fn set_media_current_time(&mut self, handle: DomHandle, current_time: f64) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_current_time(current_time)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_default_start_position(&mut self, handle: DomHandle, position: f64) -> bool {
        self.node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_media_default_start_position(position))
    }

    pub fn take_media_default_start_position(&mut self, handle: DomHandle) -> Option<f64> {
        self.node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .and_then(Element::take_media_default_start_position)
    }

    pub fn set_media_ready_state(&mut self, handle: DomHandle, ready_state: u32) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_ready_state(ready_state)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_network_state(&mut self, handle: DomHandle, network_state: u32) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_network_state(network_state)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_media_error_code(&mut self, handle: DomHandle, error_code: Option<u32>) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_media_error_code(error_code)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_checked_state(&mut self, handle: DomHandle, checked: bool) -> bool {
        !self
            .set_checked_state_changed_handles(handle, checked)
            .is_empty()
    }

    pub fn set_checked_state_changed_handles(
        &mut self,
        handle: DomHandle,
        checked: bool,
    ) -> Vec<DomHandle> {
        self.set_checked_state_internal(handle, checked, None)
    }

    pub fn set_checked_state_with_dirty(
        &mut self,
        handle: DomHandle,
        checked: bool,
        dirty: bool,
    ) -> bool {
        !self
            .set_checked_state_with_dirty_changed_handles(handle, checked, dirty)
            .is_empty()
    }

    pub fn set_checked_state_with_dirty_changed_handles(
        &mut self,
        handle: DomHandle,
        checked: bool,
        dirty: bool,
    ) -> Vec<DomHandle> {
        self.set_checked_state_internal(handle, checked, Some(dirty))
    }

    fn set_checked_state_internal(
        &mut self,
        handle: DomHandle,
        checked: bool,
        dirty: Option<bool>,
    ) -> Vec<DomHandle> {
        let mut changed_handles = self.uncheck_checked_radio_peers(handle, checked, dirty);

        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return changed_handles;
            };
            match dirty {
                Some(dirty) => element.set_checked_with_dirty(checked, dirty),
                None => element.set_checked(checked),
            }
        };
        if did_change {
            changed_handles.push(handle);
        }
        if !changed_handles.is_empty() {
            self.record_mutation(MutationScope::LocalState, changed_handles.iter().copied());
        }
        changed_handles
    }

    pub fn checked_state_change_candidate_handles(
        &self,
        handle: DomHandle,
        checked: bool,
    ) -> Vec<DomHandle> {
        if self.node(handle).and_then(Node::as_element).is_none() {
            return Vec::new();
        }
        let mut handles = Vec::from([handle]);
        handles.extend(self.checked_radio_peer_handles(handle, checked));
        handles
    }

    fn checked_radio_peer_handles(&self, handle: DomHandle, checked: bool) -> Vec<DomHandle> {
        if !checked {
            return Vec::new();
        }
        self.radio_group_members(handle)
            .into_iter()
            .filter(|radio_handle| *radio_handle != handle)
            .filter(|radio_handle| {
                self.node(*radio_handle)
                    .and_then(Node::as_element)
                    .is_some_and(Element::checked)
            })
            .collect()
    }

    fn uncheck_checked_radio_peers(
        &mut self,
        handle: DomHandle,
        checked: bool,
        dirty: Option<bool>,
    ) -> Vec<DomHandle> {
        let mut changed_handles = Vec::new();
        for radio_handle in self.checked_radio_peer_handles(handle, checked) {
            let changed = self
                .node_mut(radio_handle)
                .and_then(|node| node.data_mut().as_element_mut())
                .is_some_and(|element| {
                    let dirty = dirty.unwrap_or_else(|| element.checked_dirty());
                    element.set_checked_with_dirty(false, dirty)
                });
            if changed {
                changed_handles.push(radio_handle);
            }
        }
        changed_handles
    }

    fn is_checked_radio(&self, handle: DomHandle) -> bool {
        self.element(handle).is_some_and(is_checked_radio)
    }

    pub(super) fn checked_radio_form_owner_snapshot(
        &self,
        handle: DomHandle,
    ) -> Option<(DomHandle, Option<DomHandle>)> {
        self.is_checked_radio(handle)
            .then(|| (handle, self.form_control_owner(handle)))
    }

    pub(super) fn normalize_checked_radio_groups_after_form_owner_changes(
        &mut self,
        snapshots: &[(DomHandle, Option<DomHandle>)],
    ) {
        let mut changed_handles = Vec::new();
        for &(radio, previous_form_owner) in snapshots.iter().rev() {
            if !self.is_checked_radio(radio)
                || self.form_control_owner(radio) == previous_form_owner
            {
                continue;
            }
            changed_handles.extend(self.uncheck_checked_radio_peers(radio, true, None));
        }
        if !changed_handles.is_empty() {
            self.record_mutation(MutationScope::LocalState, changed_handles.iter().copied());
        }
    }

    pub fn set_selected_state(&mut self, handle: DomHandle, selected: bool) -> bool {
        self.set_selected_state_with_dirty(handle, selected, true)
    }

    pub fn set_selected_state_with_dirty(
        &mut self,
        handle: DomHandle,
        selected: bool,
        dirty: bool,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_selected_with_dirty(selected, dirty)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub(super) fn set_option_selectedness_preserving_dirty(
        &mut self,
        option: DomHandle,
        selected: bool,
    ) -> bool {
        let Some(element) = self.node(option).and_then(Node::as_element) else {
            return false;
        };
        element.selected() != selected
            && self.set_selected_state_with_dirty(option, selected, element.selected_dirty())
    }

    pub fn set_select_explicit_none_state(
        &mut self,
        handle: DomHandle,
        explicit_none: bool,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_select_explicit_none(explicit_none)
        };
        if did_change {
            self.record_mutation(MutationScope::QueryState, [handle]);
        }
        did_change
    }

    pub fn set_output_default_value_state(
        &mut self,
        handle: DomHandle,
        value: Option<DomStringValue>,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_output_default_value(value)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_indeterminate_state(&mut self, handle: DomHandle, indeterminate: bool) -> bool {
        self.set_indeterminate_override(handle, Some(indeterminate))
    }

    pub fn set_indeterminate_override(&mut self, handle: DomHandle, value: Option<bool>) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_indeterminate_override(value)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_script_force_async(&mut self, handle: DomHandle, force_async: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_script_force_async(force_async)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_script_already_started(&mut self, handle: DomHandle, already_started: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_script_already_started(already_started)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_script_parser_inserted_for_prepare(
        &mut self,
        handle: DomHandle,
        parser_inserted: bool,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_script_parser_inserted_for_prepare(parser_inserted)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_script_text_internal_slot(&mut self, handle: DomHandle, source: &str) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_script_text_internal_slot(source)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn note_script_children_changed_by_api(&mut self, handle: DomHandle) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.note_script_children_changed_by_api()
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub(in crate::native) fn finish_parsing_script_children(&mut self, handle: DomHandle) -> bool {
        let Some(source) = self.dom.direct_text_content(handle) else {
            return false;
        };
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.finish_parsing_script_children(&source)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    fn finish_parsing_link_children(&mut self, handle: DomHandle) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.finish_parsing_link_children()
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    /// Finish a parser-created style at its closing tag or EOF. Report the
    /// lifecycle transition without producing child or text mutation records.
    fn finish_parsing_style_children_effects(&mut self, handle: DomHandle) -> DomMutationEffects {
        let did_change = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(Element::finish_parsing_style_children);
        if !did_change {
            return DomMutationEffects::default();
        }
        self.record_mutation(MutationScope::LocalState, [handle]);
        let mut effects = DomMutationEffects::changed();
        effects.mark_stylesheet_owner_parsing_finished(
            handle,
            self.dom.stylesheet_candidate_tree_scope_for_node(handle),
        );
        effects
    }

    pub(in crate::native) fn finish_parsing_children_effects(
        &mut self,
        handle: DomHandle,
    ) -> DomMutationEffects {
        if self
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(Element::is_script_element)
        {
            self.finish_parsing_script_children(handle);
        } else if self.is_html_element_named(handle, "link") {
            self.finish_parsing_link_children(handle);
        } else {
            return self.finish_parsing_style_children_effects(handle);
        }
        DomMutationEffects::default()
    }

    pub fn set_cryptographic_nonce(&mut self, handle: DomHandle, nonce: Option<String>) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_cryptographic_nonce(nonce)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_link_explicitly_enabled(
        &mut self,
        handle: DomHandle,
        explicitly_enabled: bool,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_link_explicitly_enabled(explicitly_enabled)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
    }

    pub fn set_subtree_script_already_started(&mut self, root: DomHandle, already_started: bool) {
        // Only changed scripts need mutable access. Keep the light-tree
        // borrow separate from COW writes. Script-free fragments allocate
        // no worklist and resolve their root just once.
        let scripts: Vec<_> = self
            .dom
            .light_subtree_refs(root, true)
            .filter_map(|node| {
                let element = node.data().as_element()?;
                (element.is_script_element() && element.script_already_started() != already_started)
                    .then_some(node.id())
            })
            .collect();
        for script in scripts {
            let _ = self.set_script_already_started(script, already_started);
        }
    }

    pub fn set_select_value(&mut self, handle: DomHandle, value: &str) -> bool {
        if !self.is_html_element_named(handle, "select") {
            return false;
        }

        let options = self.select_option_elements(handle);
        let mut matched = false;
        let mut did_change = false;
        for option in options {
            if !matched && self.option_value(option).as_deref() == Some(value) {
                matched = true;
                did_change |= self.set_selected_state(option, true);
            } else if let Some(element) = self.node(option).and_then(Node::as_element)
                && element.selected()
            {
                let dirty = element.selected_dirty();
                did_change |= self.set_selected_state_with_dirty(option, false, dirty);
            }
        }

        did_change |= self.set_select_explicit_none_state(handle, !matched);

        did_change
    }
}
