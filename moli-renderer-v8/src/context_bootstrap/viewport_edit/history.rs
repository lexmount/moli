//! Native undo for plain form controls. Rich editors handle the keydown
//! themselves. Never retain passwords or an unbounded trail of field values.
use super::editor::Editor;
use super::*;
use crate::native_bridge::element::{is_text_control_user_editable, text_control_value};

struct Change {
    before: String,
    selection: Range<usize>,
    after: String,
    caret: usize,
}

pub(crate) struct ControlHistory {
    target: DomHandle,
    changes: std::collections::VecDeque<Change>,
    cursor: usize,
}

impl ControlHistory {
    /// Reconstruct the value before the first preedit from the validated
    /// marked range. No intermediate candidate belongs on the undo stack.
    pub(super) fn record_replacement(
        host: &mut PageScriptHost,
        editor: Editor,
        composition: Option<&Composition>,
    ) {
        if !editor.is_text_control()
            || editor.password
            || active_target(host) != Some(editor.target)
        {
            return;
        }
        let target = editor.target;
        let (before, selection) = if let Some(state) = composition {
            let original = crate::util::utf16_units(&state.original);
            let start = state.marked.start;
            let before = crate::util::utf16_replace_units_range_lossy(
                &crate::util::utf16_units(&editor.text),
                start,
                state.marked.len(),
                &original,
            );
            (before, start..start + original.len())
        } else {
            (editor.text, editor.selection)
        };
        let after = text_control_value(host, target);
        if before != after
            && let Some(element) = host.dom_host().node(target).and_then(|n| n.as_element())
        {
            let caret = element.selection_end() as usize;
            Self::record(host, target, before, selection, after, caret);
        }
    }

    pub(crate) fn record(
        host: &mut PageScriptHost,
        target: DomHandle,
        before: String,
        selection: Range<usize>,
        after: String,
        caret: usize,
    ) {
        if before.len() + after.len() > 32 * 1024
            || host
                .dom_host()
                .node(target)
                .and_then(|n| n.as_element())
                .is_none_or(|el| {
                    el.is_html_input() && el.input_type() == moli_dom::forms::InputType::Password
                })
        {
            host.control_history = None;
            return;
        }
        let history = host.control_history.get_or_insert_with(|| {
            Box::new(Self {
                target,
                changes: Default::default(),
                cursor: 0,
            })
        });
        history.changes.truncate(history.cursor);
        if history.target != target
            || history
                .changes
                .back()
                .is_some_and(|last| last.after != before)
        {
            history.changes.clear();
            history.target = target;
        }
        if history.changes.len() == 32 {
            history.changes.pop_front();
        }
        history.changes.push_back(Change {
            before,
            selection,
            after,
            caret,
        });
        history.cursor = history.changes.len();
    }

    pub(crate) fn step(
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        target: DomHandle,
        redo: bool,
    ) -> bool {
        let runtime = unsafe { &mut *host };
        let Some(mut history) = runtime.control_history.take() else {
            return false;
        };
        if history.target != target || !is_text_control_user_editable(runtime, target) {
            return false;
        }
        let index = if redo {
            history.cursor
        } else {
            history.cursor.wrapping_sub(1)
        };
        let Some(change) = history.changes.get(index) else {
            runtime.control_history = Some(history);
            return false;
        };
        let Some(editor) = read_editor(scope, runtime, target) else {
            return false;
        };
        let (expected, value, selection, kind) = if redo {
            (
                &change.before,
                &change.after,
                change.caret..change.caret,
                TextEditInputType::HistoryRedo,
            )
        } else {
            (
                &change.after,
                &change.before,
                change.selection.clone(),
                TextEditInputType::HistoryUndo,
            )
        };
        if editor.password || editor.text != *expected {
            return false;
        }
        let revision = editor.revision(runtime);
        let applied = replace_range(
            scope,
            host,
            &editor,
            revision,
            &(0..expected.encode_utf16().count()),
            value,
            kind,
        );
        // beforeinput and input handlers can change the value, move focus
        // or perform another edit while the history is checked out.
        let runtime = unsafe { &mut *host };
        if runtime.control_history.is_none() && active_target(runtime) == Some(target) {
            if applied && text_control_value(runtime, target) == *value {
                history.cursor = index + usize::from(redo);
                set_range(scope, host, &editor, &selection);
            }
            unsafe { &mut *host }.control_history = Some(history);
        }
        applied
    }
}
