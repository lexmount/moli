use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::{Rc, Weak},
};

use parley::{Alignment, BaseDirection, IndentOptions, Layout, TextStyle};

use crate::stylo_to_parley::TextBrush;

type TextLayout = Layout<TextBrush>;

/// The font context is constant throughout preparation. Keep a small window
/// of exact shaping inputs so repeated text can share an unbroken layout.
/// Each owner still has its own source map, selection and line placements.
#[derive(Default)]
pub(super) struct ParagraphPreparation {
    recent: VecDeque<PreparedParagraph>,
    pub(super) hits: usize,
}

struct PreparedParagraph {
    text: Box<str>,
    style: TextStyle<'static, 'static, TextBrush>,
    direction: BaseDirection,
    shape: Rc<TextLayout>,
    paragraph: Rc<InlineParagraph>,
}

impl ParagraphPreparation {
    pub(super) fn prepare(
        &mut self,
        text: &str,
        style: &TextStyle<'static, 'static, TextBrush>,
        direction: BaseDirection,
        build: impl FnOnce() -> TextLayout,
    ) -> (Rc<TextLayout>, Rc<InlineParagraph>) {
        const CAPACITY: usize = 8;
        if let Some(index) = self.recent.iter().rposition(|entry| {
            &*entry.text == text && entry.style == *style && entry.direction == direction
        }) {
            let entry = self
                .recent
                .remove(index)
                .expect("matched prepared paragraph");
            let prepared = (entry.shape.clone(), entry.paragraph.clone());
            self.recent.push_back(entry);
            self.hits += 1;
            return prepared;
        }
        let shape = Rc::new(build());
        let paragraph = Rc::new(InlineParagraph::default());
        if self.recent.len() == CAPACITY {
            self.recent.pop_front();
        }
        self.recent.push_back(PreparedParagraph {
            text: text.into(),
            style: style.clone(),
            direction,
            shape: shape.clone(),
            paragraph: paragraph.clone(),
        });
        (shape, paragraph)
    }
}

/// Line layout is independent of DOM identity for a plain shaped paragraph.
/// A weak reference lets the box owners determine the lifetime of each result.
#[derive(Debug, Default)]
pub(crate) struct InlineParagraph {
    lines: RefCell<VecDeque<(ParagraphLineInputs, Weak<TextLayout>)>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ParagraphLineInputs {
    advance: Option<u32>,
    indent: u32,
    each_line: bool,
    hanging: bool,
    alignment: Alignment,
}

impl ParagraphLineInputs {
    pub(crate) fn new(
        max_advance: Option<f32>,
        indent: f32,
        indent_options: IndentOptions,
        alignment: Alignment,
    ) -> Self {
        Self {
            advance: max_advance.map(f32::to_bits),
            indent: indent.to_bits(),
            each_line: indent_options.each_line,
            hanging: indent_options.hanging,
            alignment,
        }
    }
}

impl InlineParagraph {
    pub(crate) fn layout(&self, inputs: ParagraphLineInputs) -> Option<Rc<TextLayout>> {
        let lines = self.lines.borrow();
        lines
            .iter()
            .rfind(|(key, _)| *key == inputs)
            .and_then(|(_, layout)| layout.upgrade())
    }

    pub(crate) fn remember(&self, inputs: ParagraphLineInputs, layout: &Rc<TextLayout>) {
        const CAPACITY: usize = 32;
        let mut lines = self.lines.borrow_mut();
        lines.retain(|(key, weak)| *key != inputs && weak.strong_count() != 0);
        if lines.len() == CAPACITY {
            lines.pop_front();
        }
        lines.push_back((inputs, Rc::downgrade(layout)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_paragraphs_share_only_the_same_break_and_alignment_inputs() {
        let mut cache = ParagraphPreparation::default();
        let text = "a paragraph that can wrap";
        let style = TextStyle::default();
        let (first, paragraph) = cache.prepare(text, &style, BaseDirection::Ltr, Layout::new);
        let (matching, same) = cache.prepare(text, &style, BaseDirection::Ltr, Layout::new);
        assert!(Rc::ptr_eq(&first, &matching));
        assert!(Rc::ptr_eq(&paragraph, &same));
        let (_, other) = cache.prepare(text, &style, BaseDirection::Rtl, Layout::new);
        assert!(!Rc::ptr_eq(&paragraph, &other));

        let key = |width, alignment| {
            ParagraphLineInputs::new(Some(width), 0.0, IndentOptions::default(), alignment)
        };
        let aligned = key(100.0, Alignment::Start);
        paragraph.remember(aligned, &first);
        assert!(Rc::ptr_eq(&first, &same.layout(aligned).unwrap()));
        assert!(same.layout(key(90.0, Alignment::Start)).is_none());
        assert!(same.layout(key(100.0, Alignment::End)).is_none());
        drop(first);
        drop(matching);
        cache.recent.clear();
        assert!(same.layout(aligned).is_none());
    }
}
