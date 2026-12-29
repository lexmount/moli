use std::{fmt::Debug, hash::Hash, ops::Range};

use style::values::specified::{BreakBetween, BreakWithin};
use taffy::CoreStyle;

use crate::{LayoutBox, LayoutBoxId, LayoutDisplay, LayoutPoint, LayoutWorld};

/// Break opportunities in the main document's untransformed vertical flow.
#[derive(Default)]
pub struct PrintBreaks {
    pub forced: Vec<f64>,
    pub opportunities: Vec<f64>,
    pub avoid: Vec<Range<f64>>,
}

enum FlowVisit {
    Enter(LayoutBoxId, usize),
    Leave {
        id: LayoutBoxId,
        bottom: Option<f32>,
        break_after: bool,
    },
}

#[derive(Clone, Copy)]
enum MarginEdge {
    Top,
    Bottom,
}

#[derive(Default)]
pub(crate) struct PrintMarginTrims(Vec<(LayoutBoxId, MarginEdge)>);

impl PrintMarginTrims {
    pub(crate) fn apply<N: Copy + Debug + Eq + Hash>(self, world: &mut LayoutWorld<N>) -> bool {
        let changed = !self.0.is_empty();
        for (id, edge) in self.0 {
            world.boxes[id]
                .style
                .numeric
                .trim_vertical_margin(matches!(edge, MarginEdge::Top));
        }
        changed
    }
}

#[derive(Default)]
struct PrintFlow {
    breaks: PrintBreaks,
    break_pending: bool,
    completed_end: f32,
    previous_box: Option<LayoutBoxId>,
    first_end: Option<f32>,
}

impl PrintBreaks {
    /// Resolve breaks in flow order. The first measurement can also record
    /// negative margins to adjust before solving again.
    pub(crate) fn collect<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        mut trims: Option<&mut PrintMarginTrims>,
    ) -> Self {
        let origins = world.global_layout_origins();
        let mut flow = PrintFlow::default();
        let mut pending = vec![FlowVisit::Enter(world.root(), 0)];
        while let Some(visit) = pending.pop() {
            let (id, sibling_index) = match visit {
                FlowVisit::Enter(id, sibling_index) => (id, sibling_index),
                FlowVisit::Leave {
                    id,
                    bottom,
                    break_after,
                } => {
                    if let Some(bottom) = bottom {
                        flow.finish_content(id, bottom);
                    }
                    // A box's own overflowing descendants cannot consume
                    // its break-after.
                    flow.break_pending |= break_after;
                    continue;
                }
            };
            let layout_box = &world.boxes[id];
            if !participates_in_print_flow(layout_box) {
                continue;
            }

            let index = world.boxes.index_of(id);
            let origin = origins[index].y;
            let height = layout_box.final_layout().size.height;
            let document_box = id == world.root()
                || layout_box
                    .element_semantics()
                    .is_some_and(|element| element.is_html_element("body"));
            let style = layout_box.style();
            let computed = style.stylo_computed_values().filter(|_| !document_box);
            flow.break_pending |=
                computed.is_some_and(|computed| forces_page_break(computed.clone_break_before()));
            if !document_box && height > 0.0 {
                let top = origin;
                let bottom = origin + height;
                if flow.begin_content(top, || collapsed_leading_margin(world, &origins, id))
                    && let Some(trims) = trims.as_deref_mut()
                {
                    note_margin_trims(world, &origins, id, MarginEdge::Top, &mut trims.0);
                    if let Some(previous) = flow.previous_box {
                        note_margin_trims(
                            world,
                            &origins,
                            previous,
                            MarginEdge::Bottom,
                            &mut trims.0,
                        );
                        note_empty_sibling_margin_trims(
                            world,
                            &origins,
                            previous,
                            id,
                            sibling_index,
                            &mut trims.0,
                        );
                    }
                }
                flow.breaks.opportunities.push(f64::from(top));
                if computed.is_some_and(|computed| {
                    matches!(
                        computed.clone_break_inside(),
                        BreakWithin::Avoid | BreakWithin::AvoidPage
                    )
                }) {
                    flow.breaks.avoid.push(f64::from(top)..f64::from(bottom));
                }
            }
            // Empty blocks can carry a break to the next nonempty flow box.
            let break_after =
                computed.is_some_and(|computed| forces_page_break(computed.clone_break_after()));
            let traverses_contents = document_box || !style.clips_overflow();
            if traverses_contents && let Some(inline) = layout_box.inline_layout.as_ref() {
                let content = origin + world.inline_content_origin(id).y;
                for line in &inline.fragments.lines {
                    flow.begin_content(content + line.rect.y, || 0.0);
                    flow.breaks
                        .opportunities
                        .push(f64::from(content + line.rect.y));
                    flow.finish_content(id, content + line.rect.bottom());
                }
            }
            if !document_box && (height > 0.0 || break_after) {
                pending.push(FlowVisit::Leave {
                    id,
                    bottom: (height > 0.0).then_some(origin + height),
                    break_after,
                });
            }
            if traverses_contents {
                pending.extend(
                    layout_box
                        .children()
                        .iter()
                        .copied()
                        .enumerate()
                        .rev()
                        .map(|(index, id)| FlowVisit::Enter(id, index)),
                );
            }
        }

        let mut breaks = flow.breaks;
        if let Some(first_end) = flow.first_end {
            // A leading block margin isn't a place to end the first page.
            breaks
                .opportunities
                .retain(|&top| top >= f64::from(first_end));
        }
        breaks.opportunities.sort_unstable_by(f64::total_cmp);
        breaks.opportunities.dedup();
        breaks
    }
}

impl PrintFlow {
    fn begin_content(&mut self, top: f32, leading_margin: impl FnOnce() -> f32) -> bool {
        let last_break = self.breaks.forced.last().copied().unwrap_or_default();
        if !std::mem::take(&mut self.break_pending) || self.completed_end <= 0.0 {
            return false;
        }
        // Keep the following block's positive margin, to the extent it
        // lies between the two boxes. Earlier margins end with the old page.
        let cut = (top - leading_margin()).max(self.completed_end.min(top));
        if f64::from(cut) > last_break {
            self.breaks.forced.push(f64::from(cut));
        }
        top < self.completed_end
    }

    fn finish_content(&mut self, id: LayoutBoxId, bottom: f32) {
        self.completed_end = self.completed_end.max(bottom);
        self.previous_box = Some(id);
        self.first_end = Some(self.first_end.map_or(bottom, |end| end.min(bottom)));
    }
}

fn participates_in_print_flow<N>(layout_box: &LayoutBox<N>) -> bool {
    let style = layout_box.style();
    // Inline and table-cell contents fragment with their line or row.
    !style.is_out_of_flow()
        && !style.is_floated()
        && !style.display().is_inline_level()
        && !matches!(
            style.display(),
            LayoutDisplay::TableCell | LayoutDisplay::TableColumn | LayoutDisplay::TableColumnGroup
        )
}

fn collapsed_leading_margin<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    origins: &[LayoutPoint],
    id: LayoutBoxId,
) -> f32 {
    let mut margin = 0.0_f32;
    visit_adjoining_boxes(world, origins, id, MarginEdge::Top, |_, edge_margin| {
        margin = margin.max(edge_margin);
    });
    margin
}

fn note_margin_trims<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    origins: &[LayoutPoint],
    id: LayoutBoxId,
    edge: MarginEdge,
    trims: &mut Vec<(LayoutBoxId, MarginEdge)>,
) {
    visit_adjoining_boxes(world, origins, id, edge, |id, margin| {
        let layout_box = &world.boxes[id];
        if margin < 0.0 && layout_box.style().uses_horizontal_writing_mode() {
            trims.push((id, edge));
        }
    });
}

fn note_empty_sibling_margin_trims<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    origins: &[LayoutPoint],
    previous: LayoutBoxId,
    next: LayoutBoxId,
    next_index: usize,
    trims: &mut Vec<(LayoutBoxId, MarginEdge)>,
) {
    let Some(parent) = world.boxes[next].parent else {
        return;
    };
    if world.boxes[previous].parent != Some(parent)
        || world.boxes[previous].layout_parent != Some(parent)
        || world.boxes[next].layout_parent != Some(parent)
        || !world.boxes[parent].style().numeric().uses_block_layout()
        || !world.boxes[parent].style().uses_horizontal_writing_mode()
    {
        return;
    }

    // The adjoining empty siblings can affect this boundary through their
    // own margins, including when their formatting context stops collapse
    // into descendants. The margin walk below handles that inner boundary.
    for &sibling in world.boxes[parent].children()[..next_index].iter().rev() {
        if sibling == previous {
            break;
        }
        let layout_box = &world.boxes[sibling];
        if !participates_in_print_flow(layout_box) {
            continue;
        }
        if layout_box.layout_parent != Some(parent)
            || layout_box.final_layout().size.height != 0.0
            || layout_box
                .inline_layout
                .as_ref()
                .is_some_and(|inline| !inline.fragments.lines.is_empty())
        {
            break;
        }
        note_margin_trims(world, origins, sibling, MarginEdge::Top, trims);
        note_margin_trims(world, origins, sibling, MarginEdge::Bottom, trims);
    }
}

fn collapses_child_margins<N>(layout_box: &LayoutBox<N>) -> bool {
    let style = layout_box.style();
    let numeric = style.numeric();
    numeric.is_block()
        && !numeric.is_replaced()
        && style.uses_horizontal_writing_mode()
        && numeric.align_content() == taffy::AlignContent::NORMAL
        && !numeric
            .contain()
            .establishes_independent_formatting_context()
        && !numeric.overflow().x.is_scroll_container()
        && !numeric.overflow().y.is_scroll_container()
}

fn visit_adjoining_boxes<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    origins: &[LayoutPoint],
    mut id: LayoutBoxId,
    edge: MarginEdge,
    mut visit: impl FnMut(LayoutBoxId, f32),
) {
    let position = |id: LayoutBoxId| {
        let top = origins[world.boxes.index_of(id)].y;
        match edge {
            MarginEdge::Top => top,
            MarginEdge::Bottom => top + world.boxes[id].final_layout().size.height,
        }
    };
    let boundary = position(id);
    while position(id) == boundary {
        let layout_box = &world.boxes[id];
        let layout = layout_box.final_layout();
        visit(
            id,
            match edge {
                MarginEdge::Top => layout.margin.top,
                MarginEdge::Bottom => layout.margin.bottom,
            },
        );
        if !collapses_child_margins(layout_box) {
            break;
        }
        let mut children = layout_box
            .children()
            .iter()
            .copied()
            .filter(|&child| participates_in_print_flow(&world.boxes[child]));
        let child = match edge {
            MarginEdge::Top if layout.border.top + layout.padding.top == 0.0 => children.next(),
            MarginEdge::Bottom
                if layout.border.bottom + layout.padding.bottom == 0.0
                    && layout_box.style().numeric().size().height.is_auto() =>
            {
                children.next_back()
            }
            _ => None,
        };
        let Some(child) = child else {
            break;
        };
        id = child;
    }
}

fn forces_page_break(value: BreakBetween) -> bool {
    matches!(
        value,
        BreakBetween::Page | BreakBetween::Always | BreakBetween::Recto | BreakBetween::Verso
    )
}
