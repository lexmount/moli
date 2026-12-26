use super::{PageScriptHost, SelectionRecordHandle};
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::dom::native::{DomStringValue, Element, Node};
use icu_segmenter::GraphemeClusterSegmenter;

mod history;
mod mutations;
pub(super) use history::ControlHistory;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextControlSelection {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) direction: &'static str,
}

impl TextControlSelection {
    fn cached(element: &Element) -> Self {
        Self {
            start: element.selection_start(),
            end: element.selection_end(),
            direction: match element.selection_direction() {
                "backward" => "backward",
                "forward" => "forward",
                _ => "none",
            },
        }
    }

    fn caret(offset: u32) -> Self {
        Self {
            start: offset,
            end: offset,
            direction: "none",
        }
    }

    fn clamp(mut self, length: u32) -> Self {
        self.end = self.end.min(length);
        self.start = self.start.min(self.end);
        self
    }
}

pub(super) struct SelectedTextControl {
    pub(super) control: DomHandle,
    selection: TextControlSelection,
    // Consecutive vertical moves can cross shorter lines without losing
    // the column that the user started from.
    preferred_column: Option<usize>,
    // This is the text underlying the Document's selection. Cached control
    // offsets may change independently while the control is not focused.
    value: DomStringValue,
}

impl SelectedTextControl {
    fn text(&self, password: bool) -> DomStringValue {
        let units = self.value.utf16_units();
        let mut result = Vec::new();
        let mut previous = 0;
        for boundary in GraphemeClusterSegmenter::new()
            .segment_utf16(&units)
            .skip(1)
        {
            if previous as u32 >= self.selection.end {
                break;
            }
            if previous as u32 >= self.selection.start {
                if password {
                    result.push(0x2022);
                } else {
                    result.extend_from_slice(&units[previous..boundary]);
                }
            }
            previous = boundary;
        }
        DomStringValue::from_utf16(&result)
    }
}

impl PageScriptHost {
    pub(crate) fn cached_text_control_selection(
        &self,
        control: DomHandle,
    ) -> Option<TextControlSelection> {
        let element = self.dom_host().node(control)?.as_element()?;
        Some(TextControlSelection::cached(element))
    }

    pub(crate) fn set_text_control_selection(
        &mut self,
        control: DomHandle,
        start: u32,
        end: u32,
        direction: &str,
    ) -> bool {
        let before = self.cached_text_control_selection(control);
        // Storing an implicit default for the first time is not a selection change.
        self.set_selection_range_with_direction(control, start, end, direction)
            && self.cached_text_control_selection(control) != before
    }

    pub(crate) fn text_control_has_selection_editor(&self, control: DomHandle) -> bool {
        self.dom_host()
            .node(control)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_textarea()
                    || element.is_html_input()
                        && matches!(
                            element.input_type(),
                            InputType::Text
                                | InputType::Search
                                | InputType::Tel
                                | InputType::Url
                                | InputType::Email
                                | InputType::Password
                                | InputType::Number
                        )
            })
    }

    pub(crate) fn note_text_control_selection(&mut self, control: DomHandle) {
        if !self.text_control_has_selection_editor(control) {
            return;
        }
        let Some(document) = self.dom_host().owner_document_handle(control) else {
            return;
        };
        let Some(element) = self.dom_host().node(control).and_then(Node::as_element) else {
            return;
        };
        let selection = TextControlSelection::cached(element);
        if let Some(selected) = self
            .selection_record_registry
            .text_controls
            .get_mut(&document)
            && selected.control == control
        {
            selected.selection = selection.clamp(selected.value.utf16_units().len() as u32);
            selected.preferred_column = None;
            return;
        }
        let value = self.dom_host().text_control_editing_value(control);
        let selection = selection.clamp(value.utf16_units().len() as u32);
        self.selection_record_registry.text_controls.insert(
            document,
            SelectedTextControl {
                control,
                selection,
                preferred_column: None,
                value,
            },
        );
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn text_control_preferred_column(&self, control: DomHandle) -> Option<usize> {
        let document = self.dom_host().owner_document_handle(control)?;
        self.selected_text_control(document)
            .filter(|selected| selected.control == control)?
            .preferred_column
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn remember_text_control_column(&mut self, control: DomHandle, column: usize) {
        if let Some(document) = self.dom_host().owner_document_handle(control)
            && let Some(selected) = self
                .selection_record_registry
                .text_controls
                .get_mut(&document)
            && selected.control == control
        {
            selected.preferred_column = Some(column);
        }
    }

    pub(crate) fn document_selected_text_control(&self, document: DomHandle) -> Option<DomHandle> {
        self.selected_text_control(document)
            .map(|selected| selected.control)
    }

    fn selected_text_control(&self, document: DomHandle) -> Option<&SelectedTextControl> {
        let selected = self
            .selection_record_registry
            .text_controls
            .get(&document)?;
        (self.dom_host().is_connected(selected.control)
            && self.dom_host().owner_document_handle(selected.control) == Some(document)
            && self.text_control_has_selection_editor(selected.control))
        .then_some(selected)
    }

    pub(crate) fn text_control_selection(
        &self,
        control: DomHandle,
    ) -> Option<TextControlSelection> {
        if self.active_element_handle() != Some(control) {
            return self.cached_text_control_selection(control);
        }
        let document = self.dom_host().owner_document_handle(control)?;
        if let Some(selected) = self.selected_text_control(document)
            && selected.control == control
        {
            return Some(selected.selection);
        }
        // Focusing does not make the cached range authoritative. An explicit
        // Document Selection can be empty or lie outside the focused control.
        Some(TextControlSelection::caret(0))
    }

    pub(crate) fn selection_record_text_control(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<TextControlSelection> {
        let record = self.selection_record_registry.records.get(&handle)?;
        if !record.has_range() {
            return None;
        }
        Some(
            self.selected_text_control(record.owner_document?)?
                .selection,
        )
    }

    pub(crate) fn selection_record_text_control_text(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<DomStringValue> {
        let record = self.selection_record_registry.records.get(&handle)?;
        if !record.has_range() {
            return None;
        }
        self.document_text_control_selection_text(record.owner_document?)
    }

    pub(crate) fn document_text_control_selection_text(
        &self,
        document: DomHandle,
    ) -> Option<DomStringValue> {
        let selected = self.selected_text_control(document)?;
        let element = self.dom_host().node(selected.control)?.as_element()?;
        let password = element.is_html_input() && element.input_type() == InputType::Password;
        Some(selected.text(password))
    }

    pub(crate) fn reconcile_text_control_selection_value(&mut self, control: DomHandle) {
        let Some(document) = self.dom_host().owner_document_handle(control) else {
            return;
        };
        if !self
            .selection_record_registry
            .text_controls
            .get(&document)
            .is_some_and(|selected| selected.control == control)
        {
            return;
        }
        if !self.text_control_has_selection_editor(control) {
            self.selection_record_registry
                .text_controls
                .remove(&document);
            return;
        }
        let value = self.dom_host().text_control_editing_value(control);
        let selected = self
            .selection_record_registry
            .text_controls
            .get_mut(&document)
            .expect("selected control checked");
        if selected.value != value {
            selected.selection = TextControlSelection::caret(0);
            selected.preferred_column = None;
            selected.value = value;
        }
    }
}
