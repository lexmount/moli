use super::{InputType, PageScriptHost, TextControlSelection};
use crate::document_runtime::DomHandle;
use crate::dom::native::DomMutationEffects;

impl PageScriptHost {
    pub(crate) fn reconcile_text_control_selection_dom_mutations(
        &mut self,
        effects: &DomMutationEffects,
    ) -> Vec<(DomHandle, bool)> {
        let mut changed = Vec::new();
        for mutation in effects.style().attribute_mutations() {
            if mutation.namespace().is_none() && matches!(mutation.local_name(), "type" | "value") {
                self.clear_text_control_history(mutation.target());
                self.reconcile_value_ranges(mutation.target(), None);
            }
            self.reconcile_text_control_selection_value(mutation.target());
            if mutation.namespace().is_none()
                && mutation.local_name() == "type"
                && self
                    .focused_input_needs_selection_restore(mutation.target(), mutation.old_value())
            {
                // The input acquired an editor or a different caret without a
                // focus event. Project its cached selection after the mutation.
                changed.push((mutation.target(), false));
            }
        }
        for change in effects.textarea_values() {
            let control = change.target();
            self.clear_text_control_history(control);
            self.reconcile_value_ranges(control, None);
            let Some(selection) = self.text_control_selection(control) else {
                continue;
            };
            let mut selection = selection.clamp(change.length());
            selection.direction = "none";
            let selection_changed = self.set_text_control_selection(
                control,
                selection.start,
                selection.end,
                selection.direction,
            );
            let focused = self.active_element_handle() == Some(control);
            let document = self.dom_host().owner_document_handle(control);
            if let Some(selected) = document
                .and_then(|document| {
                    self.selection_record_registry
                        .text_controls
                        .get_mut(&document)
                })
                .filter(|selected| selected.control == control)
            {
                selected.selection = if focused {
                    selection
                } else {
                    TextControlSelection::caret(0)
                };
            }
            if let Some((_, changed_selection)) =
                changed.iter_mut().find(|(handle, _)| *handle == control)
            {
                *changed_selection |= selection_changed;
            } else {
                changed.push((control, selection_changed));
            }
        }
        for &(control, _) in &changed {
            let value = self.dom_host().text_control_editing_value(control);
            let document = self.dom_host().owner_document_handle(control);
            if let Some(selected) = document
                .and_then(|document| {
                    self.selection_record_registry
                        .text_controls
                        .get_mut(&document)
                })
                .filter(|selected| selected.control == control)
            {
                selected.value = value;
            }
        }
        changed
    }

    fn focused_input_needs_selection_restore(
        &self,
        control: DomHandle,
        old_type: Option<&str>,
    ) -> bool {
        if self.active_element_handle() != Some(control)
            || !self.text_control_has_selection_editor(control)
        {
            return false;
        }
        let dom = self.dom_host();
        let Some(input) = dom
            .element(control)
            .filter(|element| element.is_html_input())
        else {
            return false;
        };
        if input.input_type() == InputType::from(old_type) {
            return false;
        }
        // A transition between compatible input types can keep the live Range.
        dom.owner_document_handle(control)
            .and_then(|document| self.selected_text_control(document))
            .is_none_or(|selected| {
                selected.control != control
                    || selected.selection != TextControlSelection::cached(input)
            })
    }
}
