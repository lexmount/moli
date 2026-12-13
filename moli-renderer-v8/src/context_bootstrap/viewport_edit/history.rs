// Viewport preedits may span several replacements. Only the committed
// replacement belongs in the control's shared undo history.
use super::{PageScriptHost, Range, active_target, editor::Editor};
use crate::document_runtime::DomHandle;
use crate::dom::native::DomStringValue;
use crate::native_bridge::element::text_control_value_dom_string;

pub(super) struct PendingControlEdit {
    before: DomStringValue,
    range: Range<usize>,
    reversed: bool,
}

impl PendingControlEdit {
    pub(super) fn capture(
        host: &PageScriptHost,
        editor: &Editor,
        range: Range<usize>,
    ) -> Option<Self> {
        if !editor.is_text_control() || editor.password || editor.text.len() > 32 * 1024 {
            return None;
        }
        Some(Self {
            before: text_control_value_dom_string(host, editor.target),
            range,
            reversed: editor.reversed,
        })
    }

    pub(super) fn commit(self, host: &mut PageScriptHost, target: DomHandle) {
        if active_target(host) != Some(target) {
            return;
        }
        let Some(mut selection) = host.text_control_selection(target) else {
            return;
        };
        let before = self.before.utf16_units();
        if self.range.end > before.len() || self.range.start > self.range.end {
            return;
        }
        selection.start = self.range.start as u32;
        selection.end = self.range.end as u32;
        selection.direction = if self.reversed { "backward" } else { "forward" };
        host.record_text_control_edit(target, Some(selection), &before, self.range);
    }
}
