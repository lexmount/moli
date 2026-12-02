use std::{fmt::Debug, hash::Hash, ops::Range};

use style::values::specified::{BreakBetween, BreakWithin};

use crate::{LayoutBox, LayoutBoxId, LayoutDisplay, LayoutPoint, LayoutWorld};

/// Break opportunities in the main document's untransformed vertical flow.
#[derive(Default)]
pub struct PrintBreaks {
    pub forced: Vec<f64>,
    pub opportunities: Vec<f64>,
    pub avoid: Vec<Range<f64>>,
}

enum FlowVisit {
    Enter(LayoutBoxId),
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
struct PrintFlow {
    breaks: PrintBreaks,
    break_pending: bool,
    completed_end: f32,
    previous_box: Option<LayoutBoxId>,
    first_end: Option<f32>,
}

impl PrintBreaks {
    /// Resolve breaks in flow order. On the first measurement, trim negative
    /// margins adjoining an overlapping forced break and return the boxes that
    /// need another numeric layout. All projected geometry uses that layout.
    pub(crate) fn prepare<N: Copy + Debug + Eq + Hash>(
        world: &mut LayoutWorld<N>,
        trim_overlaps: bool,
    ) -> (Self, Vec<LayoutBoxId>) {
        let origins = world.global_layout_origins();
        let mut trims = Vec::new();
        let mut empty_boxes = Vec::new();
        let mut flow = PrintFlow::default();
        let mut pending = vec![FlowVisit::Enter(world.root())];
        while let Some(visit) = pending.pop() {
            let id = match visit {
                FlowVisit::Enter(id) => id,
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
                    && trim_overlaps
                {
                    note_margin_trims(world, &origins, id, MarginEdge::Top, &mut trims);
                    if let Some(previous) = flow.previous_box {
                        note_margin_trims(
                            world,
                            &origins,
                            previous,
                            MarginEdge::Bottom,
                            &mut trims,
                        );
                    }
                    // A zero-height sibling can collapse its margins into
                    // the interval between the two nonempty flow boxes.
                    for empty in empty_boxes.iter().copied() {
                        note_margin_trims(world, &origins, empty, MarginEdge::Top, &mut trims);
                        note_margin_trims(world, &origins, empty, MarginEdge::Bottom, &mut trims);
                    }
                }
                empty_boxes.clear();
                flow.breaks.opportunities.push(f64::from(top));
                if computed.is_some_and(|computed| {
                    matches!(
                        computed.clone_break_inside(),
                        BreakWithin::Avoid | BreakWithin::AvoidPage
                    )
                }) {
                    flow.breaks.avoid.push(f64::from(top)..f64::from(bottom));
                }
            } else if trim_overlaps && !document_box {
                empty_boxes.push(id);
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
                    empty_boxes.clear();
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
                        .rev()
                        .copied()
                        .map(FlowVisit::Enter),
                );
            }
        }

        let mut changed_boxes = Vec::with_capacity(trims.len());
        for (id, edge) in trims {
            let margin = &mut world.boxes[id].style.taffy.margin;
            match edge {
                MarginEdge::Top => margin.top = taffy::LengthPercentageAuto::length(0.0),
                MarginEdge::Bottom => margin.bottom = taffy::LengthPercentageAuto::length(0.0),
            }
            changed_boxes.push(id);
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
        (breaks, changed_boxes)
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
        let style = &layout_box.style().taffy;
        if style.display != taffy::Display::Block {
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
                    && style.size.height.is_auto() =>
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
    matches!(value, BreakBetween::Page | BreakBetween::Always)
}
