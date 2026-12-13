use super::{
    DomHandle, DomStringValue, PageScriptHost, TextControlSelection, text_control_value_dom_string,
};
use crate::native_bridge::document::editing_history::{Direction, HISTORY_LIMIT};
use std::collections::VecDeque;
use std::ops::Range;

// Control values change without DOM mutations. Keep the UTF-16 slices
// and their selections so replay can update live value ranges at the edit.
struct Side {
    text: Box<[u16]>,
    selection: TextControlSelection,
}

struct Edit {
    offset: usize,
    before: Side,
    after: Side,
}

#[derive(Default)]
pub(in crate::native_bridge::context_host::selection_records) struct ControlHistory {
    edits: VecDeque<Edit>,
    cursor: usize,
}

impl ControlHistory {
    fn index(&self, direction: Direction) -> Option<usize> {
        match direction {
            Direction::Undo => self.cursor.checked_sub(1),
            Direction::Redo => (self.cursor < self.edits.len()).then_some(self.cursor),
        }
    }

    fn push(&mut self, edit: Edit) {
        self.edits.truncate(self.cursor);
        if self.edits.len() == HISTORY_LIMIT {
            self.edits.pop_front();
        }
        self.edits.push_back(edit);
        self.cursor = self.edits.len();
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn clear_text_control_history(&mut self, control: DomHandle) {
        self.selection_record_registry
            .control_history
            .remove(&control);
    }

    pub(in crate::native_bridge) fn record_text_control_edit(
        &mut self,
        control: DomHandle,
        selection: Option<TextControlSelection>,
        previous: &[u16],
        replaced: Range<usize>,
    ) {
        let Some((before, current)) = selection.zip(
            self.dom_host()
                .owner_document_handle(control)
                .and_then(|document| self.selected_text_control(document))
                .filter(|selected| selected.control == control),
        ) else {
            self.clear_text_control_history(control);
            return;
        };
        let next = current.value.utf16_units();
        if previous == next.as_ref() {
            return;
        }
        // Keep the original offsets even for runs of equal characters.
        // Value sanitization may also have removed text outside the range.
        let offset = previous[..replaced.start]
            .iter()
            .zip(next.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = previous[replaced.end..]
            .iter()
            .rev()
            .zip(next[offset..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let edit = Edit {
            offset,
            before: Side {
                text: previous[offset..previous.len() - suffix].into(),
                selection: before,
            },
            after: Side {
                text: next[offset..next.len() - suffix].into(),
                selection: current.selection,
            },
        };
        self.selection_record_registry
            .control_history
            .entry(control)
            .or_default()
            .push(edit);
    }

    pub(in crate::native_bridge) fn can_apply_text_control_history(
        &self,
        control: DomHandle,
        direction: Direction,
    ) -> bool {
        self.selection_record_registry
            .control_history
            .get(&control)
            .and_then(|history| history.index(direction))
            .is_some()
    }

    pub(in crate::native_bridge) fn apply_text_control_history(
        &mut self,
        control: DomHandle,
        direction: Direction,
    ) -> Option<TextControlSelection> {
        let history = self
            .selection_record_registry
            .control_history
            .get(&control)?;
        let index = history.index(direction)?;
        let edit = &history.edits[index];
        let (from, to, cursor) = match direction {
            Direction::Undo => (&edit.after, &edit.before, index),
            Direction::Redo => (&edit.before, &edit.after, index + 1),
        };
        let selection = to.selection;
        let value = text_control_value_dom_string(self, control);
        let mut units = value.utf16_units().into_owned();
        let range = edit.offset..edit.offset + from.text.len();
        if units.get(range.clone()) != Some(from.text.as_ref()) {
            self.clear_text_control_history(control);
            return None;
        }
        units.splice(range.clone(), to.text.iter().copied());
        let next = DomStringValue::from_utf16(&units);
        if !self.set_input_value_from_user_edit(control, next, range.start as u32..range.end as u32)
        {
            return None;
        }
        self.mark_text_control_change_pending(control, &value);
        self.selection_record_registry
            .control_history
            .get_mut(&control)?
            .cursor = cursor;
        Some(selection)
    }
}
