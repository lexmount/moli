//! GPUI asks for selection and marked text synchronously. Keep the current
//! preedit locally while Chromium processes the corresponding input commands.

use std::ops::Range;

use gpui::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};
use serde::Deserialize;
use serde_json::json;

use super::Pane;
use crate::{address::utf8_range, text_input::text_for_range};

#[derive(Deserialize)]
pub(super) struct Editor {
    text: String,
    offset: usize,
    selection: Range<usize>,
    reversed: bool,
    caret: [f32; 4],
    #[serde(skip)]
    marked: Option<Range<usize>>,
}

impl Editor {
    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let old = range
            .or(self.marked.take())
            .unwrap_or_else(|| self.selection.clone());
        if old.start >= self.offset && old.end <= self.offset + self.text.encode_utf16().count() {
            let bytes = utf8_range(&self.text, old.start - self.offset..old.end - self.offset);
            self.text.replace_range(bytes, text);
        } else {
            // The replacement extends outside the surrounding text snapshot.
            self.offset = old.start;
            self.text = text.to_owned();
        }
        let end = old.start + text.encode_utf16().count();
        self.selection = end..end;
        self.reversed = false;
        old.start..end
    }
}

impl Pane {
    pub(super) fn update_editor(&mut self, editor: Option<Editor>) {
        if let (Some(current), Some(next)) = (&mut self.editor, &editor)
            && current.marked.is_some()
        {
            // A selection notification can lag behind the next preedit.
            current.caret = next.caret;
        } else {
            self.editor = editor;
        }
    }

    pub(super) fn composing(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.marked.is_some())
    }

    pub(super) fn compose(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let len = text.encode_utf16().count();
        let selection = selection.unwrap_or(len..len);
        let start = selection.start.min(len);
        let end = selection.end.clamp(start, len);
        let mut params = json!({"text": text, "selectionStart":start, "selectionEnd":end});
        if let Some(replacement) = &range {
            params["replacementStart"] = json!(replacement.start);
            params["replacementEnd"] = json!(replacement.end);
        }
        if let Some(editor) = &mut self.editor {
            let marked = editor.replace(range, text);
            if !text.is_empty() {
                editor.selection = marked.start + start..marked.start + end;
                editor.marked = Some(marked);
            }
        }
        let _ = self.input.send(("Input.imeSetComposition", params));
    }

    fn commit(&mut self, range: Option<Range<usize>>, text: &str) {
        // insertText replaces the active composition or selection. For an
        // explicit replacement elsewhere, first give Chromium that range.
        if let Some(range) = range
            && self
                .editor
                .as_ref()
                .is_none_or(|editor| editor.marked.as_ref() != Some(&range))
        {
            self.compose(Some(range), text, None);
        }
        if let Some(editor) = &mut self.editor {
            editor.replace(None, text);
        }
        let _ = self.input.send(("Input.insertText", json!({"text": text})));
    }

    pub(super) fn finish_composition(&mut self) {
        if let Some(editor) = &self.editor
            && let Some(marked) = &editor.marked
            && let Some(text) =
                text_for_range(&editor.text, editor.offset, marked.clone(), &mut None)
        {
            self.commit(None, &text);
        }
    }

    pub(super) fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let [x, y, width, height] = self.editor.as_ref()?.caret;
        Some(Bounds::new(
            self.origin + point(px(x * self.zoom), px(y * self.zoom)),
            size(px((width * self.zoom).max(1.)), px(height * self.zoom)),
        ))
    }
}

impl EntityInputHandler for Pane {
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.editor.is_some()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let editor = self.editor.as_ref()?;
        text_for_range(&editor.text, editor.offset, range, actual)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let editor = self.editor.as_ref()?;
        Some(UTF16Selection {
            range: editor.selection.clone(),
            reversed: editor.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor.as_ref()?.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.finish_composition();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.commit(range, text);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.compose(range, text, selection);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.caret_bounds()
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let editor = self.editor.as_ref()?;
        self.caret_bounds()?
            .contains(&position)
            .then_some(if editor.reversed {
                editor.selection.start
            } else {
                editor.selection.end
            })
    }
}
