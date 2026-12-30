// SPDX-License-Identifier: MIT OR Apache-2.0

//! Share Parley storage without sharing a formatting context. Object numbers
//! and style slots in a paragraph are local indices. Each owner still maps
//! them to its own boxes and computes its own placements and fragments.

use std::{
    cell::RefCell,
    fmt::Debug,
    hash::Hash,
    ops::{Deref, Range},
    rc::{Rc, Weak},
};

use parley::{
    Alignment, BaseDirection, IndentOptions, InlineBox, InlineBoxBidi, InlineBoxKind, Layout,
    TextStyle,
};

use super::{InlineStyleTable, LayoutBoxId, LayoutWorld, TextBrush};
use crate::text::ParleyDocumentServices;

/// All variable inputs to the style-run builder, apart from the text itself.
/// The previous owner already holds the text and layout, so keep just one
/// input record during preparation with the same font context.
#[derive(PartialEq)]
pub(super) struct ShapeInputs {
    pub(super) quantize: bool,
    pub(super) direction: BaseDirection,
    pub(super) styles: Vec<TextStyle<'static, 'static, TextBrush>>,
    pub(super) runs: Vec<(Range<usize>, usize)>,
    pub(super) objects: Vec<(usize, InlineBoxKind, InlineBoxBidi)>,
}

impl ShapeInputs {
    pub(super) fn shape<N: Copy + Debug + Eq + Hash>(
        &self,
        text: &str,
        world: &LayoutWorld<N>,
        parley: &mut ParleyDocumentServices,
        previous: Option<&(LayoutBoxId, Self)>,
    ) -> InlineParagraph {
        if let Some((id, inputs)) = previous
            && let Some(context) = &world.boxes[*id].inline_layout
            && context.text == text
            && inputs == self
            && let Some(paragraph) = &context.measurement_layout
        {
            return paragraph.clone();
        }
        let mut builder = parley.layout_context.style_run_builder(
            &mut parley.font_context,
            text,
            1.0,
            self.quantize,
        );
        builder.set_base_direction(self.direction);
        InlineStyleTable::push_runs(&self.styles, &mut builder, &self.runs);
        for (id, &(index, kind, bidi)) in self.objects.iter().enumerate() {
            builder.push_inline_box_with_bidi(
                InlineBox {
                    id: u64::try_from(id).expect("one IFC exceeded the u64 object limit"),
                    kind,
                    index,
                    width: 0.0,
                    height: 0.0,
                    baseline: None,
                    vertical_align: parley::VerticalAlign::default(),
                },
                bidi,
            );
        }
        builder.build(text).into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineInputs {
    pub(crate) indent: f32,
    pub(crate) options: IndentOptions,
    pub(crate) max_advance: Option<f32>,
    pub(crate) alignment: Alignment,
}

#[derive(Clone, Debug, Default)]
struct ParagraphData {
    layout: Layout<TextBrush>,
    // A sibling may have broken the very same shaped paragraph already.
    // Never keep that sibling's lines alive just for a possible match.
    lines: RefCell<Option<(LineInputs, Weak<ParagraphData>)>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InlineParagraph(Rc<ParagraphData>);

impl From<Layout<TextBrush>> for InlineParagraph {
    fn from(layout: Layout<TextBrush>) -> Self {
        Self(Rc::new(ParagraphData {
            layout,
            lines: RefCell::new(None),
        }))
    }
}

impl Deref for InlineParagraph {
    type Target = Layout<TextBrush>;

    fn deref(&self) -> &Self::Target {
        &self.0.layout
    }
}

impl InlineParagraph {
    /// Unique paragraphs keep their allocation across probes. A later probe
    /// must detach before changing lines observed by paint or another owner.
    pub(crate) fn begin_probe(&mut self) -> (Option<Self>, &mut Layout<TextBrush>) {
        // The last owner can still use the first owner's accepted lines.
        let original = (Rc::strong_count(&self.0) > 1 || self.0.lines.borrow().is_some())
            .then(|| self.clone());
        let data = Rc::make_mut(&mut self.0);
        *data.lines.get_mut() = None;
        (original, &mut data.layout)
    }

    /// Both owners started with the same paragraph and independently ran
    /// Parley's ordinary breaker and alignment. Only the indent, constraints
    /// and measured inline boxes can vary between those calls.
    pub(crate) fn share_lines(&mut self, original: Self, inputs: LineInputs) {
        let mut last = original.0.lines.borrow_mut();
        if let Some((previous, lines)) = &*last
            && *previous == inputs
            && let Some(lines) = lines.upgrade()
            && lines.layout.inline_boxes().eq(self.inline_boxes())
        {
            self.0 = lines;
        } else {
            *last = Some((inputs, Rc::downgrade(&self.0)));
        }
    }
}
