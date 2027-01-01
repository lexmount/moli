use super::*;
use crate::forms::{FormControlValidity, InputType};
use crate::native::{CustomElementState, DomStringValue, SelectedFile};
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(super) struct CheckedRadioGroup {
    radio: DomHandle,
    owner: Option<DomHandle>,
    connected_root: Option<DomHandle>,
}

fn is_checked_radio(element: &Element) -> bool {
    element.is_html_input() && element.input_type() == InputType::Radio && element.checked()
}

#[derive(Default)]
pub(super) struct FormInsertionSnapshot {
    parser_controls: Vec<DomHandle>,
    pub(super) external_controls: Vec<DomHandle>,
    pub(super) options: Vec<(DomHandle, Option<DomHandle>, bool)>,
}

impl DomHost {
    // The HTML parser can associate a control with its form-element pointer
    // even when that form is not an ancestor. That exception survives moves
    // which keep the control and form in one subtree, but the reset-the-form-
    // owner algorithm must discard it as soon as a mutation separates them.
    pub(super) fn parser_form_owner_resets_for_removed_subtrees(
        &self,
        roots: &[DomHandle],
    ) -> Vec<DomHandle> {
        let removed_forms = roots
            .iter()
            .flat_map(|root| {
                self.collect_matching_elements(*root, true, |handle| {
                    self.is_html_element_named(handle, "form")
                })
            })
            .collect::<Vec<_>>();
        self.external_parser_controls(roots, &removed_forms)
    }

    fn external_parser_controls(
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
        removed_root: DomHandle,
        controls_outside_removed_subtree: &[DomHandle],
    ) {
        let controls_in_removed_subtree =
            self.parser_associated_form_controls_in_subtrees(&[removed_root]);
        for &control in controls_outside_removed_subtree {
            self.clear_parser_associated_form_owner(control);
        }
        for control in controls_in_removed_subtree {
            let Some(owner) = self.parser_associated_form_owner(control) else {
                continue;
            };
            if self.root_node_handle(control) != self.root_node_handle(owner) {
                self.clear_parser_associated_form_owner(control);
            }
        }
    }

    // No script runs during the splice. Membership and the order of controls
    // within each inserted root are stable until we apply the owner changes.
    pub(super) fn form_insertion_snapshot(&self, roots: &[DomHandle]) -> FormInsertionSnapshot {
        let mut snapshot = FormInsertionSnapshot::default();
        let mut forms = Vec::new();
        for &root in roots {
            for handle in self.dom.light_subtree_handles(root, true) {
                let Some(element) = self.element(handle) else {
                    continue;
                };
                if element.parser_associated_form_owner().is_some() {
                    snapshot.parser_controls.push(handle);
                }
                if element.is_html_form() {
                    forms.push(handle);
                } else if element.is_html_option() {
                    snapshot.options.push((
                        handle,
                        self.option_nearest_ancestor_select(handle),
                        element.selected(),
                    ));
                }
            }
        }
        snapshot.external_controls = self.external_parser_controls(roots, &forms);
        snapshot
    }

    pub(super) fn finish_form_insertion(
        &mut self,
        inserted_roots: &[DomHandle],
        had_implicit_removal: bool,
        snapshot: FormInsertionSnapshot,
        option_selections_before_move: &[(DomHandle, Option<DomHandle>)],
    ) {
        for control in snapshot.external_controls {
            self.clear_parser_associated_form_owner(control);
        }

        for control in snapshot.parser_controls {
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
        self.normalize_selected_options_after_owner_select_changes(
            &snapshot.options,
            option_selections_before_move,
        );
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

    fn parser_associated_form_controls_in_subtrees(&self, roots: &[DomHandle]) -> Vec<DomHandle> {
        roots
            .iter()
            .flat_map(|root| {
                self.collect_matching_elements(*root, true, |handle| {
                    self.parser_associated_form_owner(handle).is_some()
                })
            })
            .collect()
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
        is_name: Option<DomStringValue>,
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

    pub fn set_internals_form_validity(
        &mut self,
        handle: DomHandle,
        validity: FormControlValidity,
    ) -> bool {
        let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return false;
        };
        let was_form_associated = element.is_form_associated_custom_element();
        if !element.set_internals_form_validity(validity) {
            return false;
        }
        let scope = if was_form_associated == element.is_form_associated_custom_element() {
            MutationScope::LocalState
        } else {
            MutationScope::QueryState
        };
        self.record_mutation(scope, [handle]);
        true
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

    pub fn set_input_value(
        &mut self,
        handle: DomHandle,
        value: impl Into<crate::native::DomStringValue>,
    ) -> bool {
        let value = value.into();
        // Reflected writes also change attribute selectors and serialized markup.
        if self
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.input_value_reflects_content_attribute())
        {
            return self
                .set_attribute_ns_utf16_units_mutation_outcome(
                    handle,
                    None,
                    None,
                    "value",
                    value.as_str_lossy(),
                    value.utf16_units().into_owned(),
                )
                .into_effects()
                .did_change();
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
        value: impl Into<crate::native::DomStringValue>,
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

    pub fn set_input_value_from_user_edit(
        &mut self,
        handle: DomHandle,
        value: impl Into<crate::native::DomStringValue>,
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

    pub fn set_user_validity(&mut self, handle: DomHandle, user_validity: bool) -> bool {
        let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return false;
        };
        if !element.set_user_validity(user_validity) {
            return false;
        }
        self.record_mutation(MutationScope::QueryState, [handle]);
        true
    }

    pub fn mark_text_control_user_validity_pending(&mut self, handle: DomHandle) {
        if let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            && (element.is_html_input() || element.is_html_textarea())
        {
            element.mark_user_validity_pending();
        }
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
        self.set_popover_open_with_source(handle, open, None)
    }

    pub fn set_popover_open_with_source(
        &mut self,
        handle: DomHandle,
        open: bool,
        source: Option<DomHandle>,
    ) -> DomMutationEffects {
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
        self.dom.update_top_layer(owner, handle, open, source);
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

    pub fn set_dialog_previously_focused_element(
        &mut self,
        handle: DomHandle,
        focused: Option<DomHandle>,
    ) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_dialog_previously_focused_element(focused)
        };
        if did_change {
            self.record_mutation(MutationScope::LocalState, [handle]);
        }
        did_change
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

    fn menu_radio_group_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        std::iter::successors(self.parent_node(handle), |&node| self.parent_node(node)).find(
            |&node| {
                self.element(node).is_some_and(|element| {
                    element.is_html_fieldset()
                        || element.is_html_element("menulist")
                        || element.is_html_element("menubar")
                })
            },
        )
    }

    fn checked_radio_peer_handles(&self, handle: DomHandle, checked: bool) -> Vec<DomHandle> {
        if !checked {
            return Vec::new();
        }
        if self.is_html_element_named(handle, "menuitemradio") {
            let Some(owner) = self.menu_radio_group_owner(handle) else {
                return Vec::new();
            };
            return self.collect_matching_elements(owner, false, |peer| {
                peer != handle
                    && self
                        .element(peer)
                        .is_some_and(|e| e.is_html_element("menuitemradio") && e.checked())
                    && self.menu_radio_group_owner(peer) == Some(owner)
            });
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

    fn connected_radio_tree_root(&self, handle: DomHandle) -> Option<DomHandle> {
        if self.is_connected_to_document(handle) {
            self.root_node_handle(handle)
        } else {
            None
        }
    }

    pub(super) fn checked_radio_group(&self, radio: DomHandle) -> Option<CheckedRadioGroup> {
        let element = self.element(radio)?;
        if element.is_html_element("menuitemradio") && element.checked() {
            return Some(CheckedRadioGroup {
                radio,
                owner: self.menu_radio_group_owner(radio),
                // Menu groups are exclusive even in disconnected trees.
                connected_root: None,
            });
        }
        if !is_checked_radio(element) {
            return None;
        }
        Some(CheckedRadioGroup {
            radio,
            owner: self.form_control_owner(radio),
            connected_root: self.connected_radio_tree_root(radio),
        })
    }

    pub(super) fn checked_radio_groups_referencing_forms<'a>(
        &self,
        root: DomHandle,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Vec<CheckedRadioGroup> {
        let mut snapshots = self
            .input_handles_referencing_forms(ids)
            .into_iter()
            .filter(|&input| self.root_node_handle(input) == Some(root))
            .filter_map(|input| self.checked_radio_group(input))
            .collect::<Vec<_>>();
        snapshots.sort_unstable_by(|a, b| self.compare_handles_in_document_order(a.radio, b.radio));
        snapshots
    }

    pub(super) fn checked_radio_groups_before_tree_change(
        &self,
        parent: DomHandle,
        subtrees: &[DomHandle],
        parser_form_owner_resets: &[DomHandle],
    ) -> Vec<CheckedRadioGroup> {
        let mut snapshots = Vec::new();
        let mut ids = HashSet::new();
        let mut scopes = Vec::new();
        for root in std::iter::once(parent).chain(subtrees.iter().copied()) {
            if let Some(scope) = self.connected_radio_tree_root(root)
                && !scopes.contains(&scope)
            {
                scopes.push(scope);
            }
        }
        for &root in subtrees {
            let tree = self.root_node_handle(root);
            for handle in self.shadow_including_subtree(root) {
                if let Some(snapshot) = self.checked_radio_group(handle) {
                    snapshots.push(snapshot);
                }
                if !scopes.is_empty()
                    && let Some(id) = self
                        .node(handle)
                        .and_then(Node::as_element)
                        .and_then(Element::id)
                    && self.root_node_handle(handle) == tree
                {
                    ids.insert(id);
                }
            }
        }
        snapshots.extend(
            parser_form_owner_resets
                .iter()
                .filter_map(|&radio| self.checked_radio_group(radio)),
        );
        if !ids.is_empty() {
            let mut seen: HashSet<_> = snapshots.iter().map(|snapshot| snapshot.radio).collect();
            for scope in scopes {
                snapshots.extend(
                    self.checked_radio_groups_referencing_forms(scope, ids.iter().copied())
                        .into_iter()
                        .filter(|snapshot| seen.insert(snapshot.radio)),
                );
            }
        }
        snapshots
    }

    pub(super) fn normalize_checked_radio_groups_after_owner_changes(
        &mut self,
        snapshots: &[CheckedRadioGroup],
        effects: &mut DomMutationEffects,
    ) {
        let mut changed_handles = Vec::new();
        for previous in snapshots.iter().rev() {
            let Some(current) = self.checked_radio_group(previous.radio) else {
                continue;
            };
            if current.owner != previous.owner
                || (current.connected_root.is_some()
                    && current.connected_root != previous.connected_root)
            {
                changed_handles.extend(self.uncheck_checked_radio_peers(current.radio, true, None));
            }
        }
        self.record_radio_group_changes(changed_handles, effects);
    }

    pub(super) fn normalize_menu_radio_default(
        &mut self,
        handle: DomHandle,
        effects: &mut DomMutationEffects,
    ) {
        if self.element(handle).is_some_and(|e| {
            e.is_html_element("menuitemradio") && e.checked() && !e.checked_dirty()
        }) {
            let changes = self.uncheck_checked_radio_peers(handle, true, None);
            self.record_radio_group_changes(changes, effects);
        }
    }

    fn record_radio_group_changes(
        &mut self,
        changed_handles: Vec<DomHandle>,
        effects: &mut DomMutationEffects,
    ) {
        if !changed_handles.is_empty() {
            self.record_mutation(MutationScope::LocalState, changed_handles.iter().copied());
            effects.extend_radio_checkedness_changes(changed_handles);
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

    pub fn set_blocks_form_submission(&mut self, handle: DomHandle, blocks: bool) -> bool {
        let did_change = {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                return false;
            };
            element.set_blocks_form_submission(blocks)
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
        } else if let Some(select) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .filter(|element| element.is_html_select())
        {
            select.finish_parsing_select_children();
            let mut effects = DomMutationEffects::default();
            if select.has_attribute_ns("", "multiple") {
                effects.mark_selectedcontent_update(handle);
            }
            return effects;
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
        for script in self.script_handles_in_light_subtree(root) {
            let _ = self.set_script_already_started(script, already_started);
        }
    }

    pub fn set_select_value(
        &mut self,
        handle: DomHandle,
        value: impl Into<DomStringValue>,
    ) -> bool {
        if !self.is_html_element_named(handle, "select") {
            return false;
        }

        let value = value.into();
        let options = self.select_option_elements(handle);
        let mut matched = false;
        let mut did_change = false;
        for option in options {
            if !matched && self.option_value_dom_string(option).as_ref() == Some(&value) {
                matched = true;
                did_change |= self.set_selected_state(option, true);
            } else {
                did_change |= self.set_option_selectedness_preserving_dirty(option, false);
            }
        }

        did_change |= self.set_select_explicit_none_state(handle, !matched);

        did_change
    }
}
