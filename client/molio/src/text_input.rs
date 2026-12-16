use std::ops::Range;

use moli_core::{
    RendererDocumentLifecycleIdentity, RendererViewportClipboardAction as ClipboardAction,
    RendererViewportEdit, RendererViewportEditAction, RendererViewportEditor,
};

use crate::address::{utf8_range, utf16_range};
use crate::viewport_edit_sequence::ViewportEditSequence;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// Synchronous state for the platform input client. Versions refer to the
/// renderer's edit position, not the most recent raster frame.
#[derive(Default)]
pub struct MoliTextInputBridge {
    document: Option<RendererDocumentLifecycleIdentity>,
    editor: Option<RendererViewportEditor>,
    edits: ViewportEditSequence,
}

impl MoliTextInputBridge {
    pub fn clear(&mut self) {
        self.document = None;
        self.editor = None;
        self.edits.clear();
    }

    pub fn refresh(
        &mut self,
        document: Option<RendererDocumentLifecycleIdentity>,
        editor: Option<RendererViewportEditor>,
        ack: Option<u64>,
    ) -> bool {
        let same_target = self.document == document
            && self.editor.as_ref().map(|editor| editor.target)
                == editor.as_ref().map(|editor| editor.target);
        if !self.edits.accept_editor(same_target, ack) {
            return false;
        }
        let changed = self.document != document || self.editor != editor;
        self.document = document;
        self.editor = editor;
        changed
    }

    pub fn editor(&self) -> Option<&RendererViewportEditor> {
        self.editor.as_ref()
    }

    pub fn text(&self, range: Range<usize>, actual: &mut Option<Range<usize>>) -> Option<String> {
        let editor = self.editor()?;
        text_for_range(&editor.text, editor.text_start, range, actual)
    }

    /// Every shortcut can change the editor through keydown or clipboard
    /// listeners. Only predict default actions that replace text.
    pub fn clipboard(&mut self, action: &ClipboardAction) -> Option<u64> {
        self.document?;
        let editor = self.editor.as_mut()?;
        let (sequence, _) = self.edits.reserve();
        match action {
            ClipboardAction::Copy | ClipboardAction::CopyFrom(_) | ClipboardAction::Paste(None) => {
            }
            ClipboardAction::Cut => predict_cut(editor),
            ClipboardAction::Paste(Some(text)) => predict_paste(editor, text),
        }
        Some(sequence)
    }

    // A menu starts from an exact renderer revision, independently of any
    // pending IME edits. Let the reply update the bridge after validation.
    pub fn menu_edit(
        &mut self,
        editor: crate::host::MenuEditor,
        action: RendererViewportEditAction,
    ) -> RendererViewportEdit {
        self.edits
            .submit_at(editor.document, editor.target, editor.revision, action)
    }

    pub fn edit(&mut self, action: RendererViewportEditAction) -> Option<RendererViewportEdit> {
        let document = self.document?;
        let editor = self.editor.as_mut()?;
        let edit = self.edits.submit(document, editor, action);
        match &edit.action {
            RendererViewportEditAction::Compose {
                range,
                text,
                selection,
            } => {
                let replacement = replacement_range(editor, range);
                update_text(editor, &replacement, text);
                let length = text.encode_utf16().count();
                let start = replacement.start;
                editor.marked = Some(start..start + length);
                let selection = selection.clone().unwrap_or(length..length);
                editor.selection =
                    start + selection.start.min(length)..start + selection.end.min(length);
                editor.reversed = false;
            }
            RendererViewportEditAction::Commit { range, text } => {
                let replacement = replacement_range(editor, range);
                commit_text(editor, &replacement, text);
            }
            RendererViewportEditAction::Cut { .. } => predict_cut(editor),
            RendererViewportEditAction::Paste { text } => predict_paste(editor, text),
            RendererViewportEditAction::Copy { .. } | RendererViewportEditAction::SelectAll => {}
            RendererViewportEditAction::Finish | RendererViewportEditAction::Cancel => {
                editor.marked = None
            }
        }
        Some(edit)
    }
}

/// Platform ranges use UTF-16 offsets into the editor, even when the
/// renderer only supplies a slice of text around the caret.
pub fn text_for_range(
    text: &str,
    offset: usize,
    range: Range<usize>,
    actual: &mut Option<Range<usize>>,
) -> Option<String> {
    if range.end < offset || range.start > offset + text.encode_utf16().count() {
        return None;
    }
    let bytes = utf8_range(
        text,
        range.start.saturating_sub(offset)..range.end.saturating_sub(offset),
    );
    let units = utf16_range(text, bytes.clone());
    *actual = Some(offset + units.start..offset + units.end);
    Some(text[bytes].to_owned())
}

fn replacement_range(
    editor: &RendererViewportEditor,
    range: &Option<Range<usize>>,
) -> Range<usize> {
    range
        .clone()
        .or_else(|| editor.marked.clone())
        .unwrap_or_else(|| editor.selection.clone())
}

fn update_text(editor: &mut RendererViewportEditor, range: &Range<usize>, text: &str) {
    let end = editor.text_start + editor.text.encode_utf16().count();
    if !editor.password && range.start >= editor.text_start && range.end <= end {
        let local = range.start - editor.text_start..range.end - editor.text_start;
        let bytes = utf8_range(&editor.text, local);
        editor.text.replace_range(bytes, text);
    }
    editor.mark_rects.clear();
}

fn predict_cut(editor: &mut RendererViewportEditor) {
    // Keep the preedit available to Escape until the renderer replies.
    if editor.marked.is_none() && !editor.password && !editor.selection.is_empty() {
        let selection = editor.selection.clone();
        commit_text(editor, &selection, "");
    }
}

fn predict_paste(editor: &mut RendererViewportEditor, text: &str) {
    if !text.is_empty() {
        let replacement = replacement_range(editor, &None);
        commit_text(editor, &replacement, text);
    }
}

fn commit_text(editor: &mut RendererViewportEditor, range: &Range<usize>, text: &str) {
    update_text(editor, range, text);
    let caret = range.start + text.encode_utf16().count();
    editor.selection = caret..caret;
    editor.reversed = false;
    editor.marked = None;
}
