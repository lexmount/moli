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
        bottom: Option<f32>,
        break_after: bool,
    },
}

#[derive(Default)]
struct PrintFlow {
    breaks: PrintBreaks,
    break_pending: bool,
    completed_end: f32,
    first_end: Option<f32>,
    offset: f32,
}

impl PrintBreaks {
    /// Resolve forced breaks in flow order before projecting any paint or
    /// link geometry. A break-after is armed on leaving the entire box, so
    /// overflowing descendants cannot consume their own ancestor's break.
    pub(crate) fn prepare<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>) -> (Self, bool) {
        let origins = world.global_layout_origins();
        let mut offsets = vec![None; world.len()];
        let mut flow = PrintFlow::default();
        let mut pending = vec![FlowVisit::Enter(world.root())];
        while let Some(visit) = pending.pop() {
            let id = match visit {
                FlowVisit::Enter(id) => id,
                FlowVisit::Leave {
                    bottom,
                    break_after,
                } => {
                    if let Some(bottom) = bottom {
                        flow.finish_content(bottom);
                    }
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
                flow.begin_content(origin, || collapsed_leading_margin(world, &origins, id));
                let top = origin + flow.offset;
                let bottom = top + height;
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
                        .push(f64::from(content + line.rect.y + flow.offset));
                    flow.finish_content(content + line.rect.bottom() + flow.offset);
                }
            }
            offsets[index] = Some(flow.offset);
            if !document_box && (height > 0.0 || break_after) {
                pending.push(FlowVisit::Leave {
                    bottom: (height > 0.0).then_some(origin + flow.offset + height),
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

        // Rebase subsequent flow into the printable coordinate space when a
        // negative collapsed margin would overlap two sides of a break.
        let moved_content = flow.offset != 0.0;
        if moved_content {
            for (index, offset) in offsets.iter().copied().enumerate() {
                let Some(offset) = offset else { continue };
                let parent_offset = world.boxes[index]
                    .layout_parent
                    .and_then(|parent| offsets[world.boxes.index_of(parent)])
                    .unwrap_or_default();
                world.boxes[index].final_layout.location.y += offset - parent_offset;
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
        (breaks, moved_content)
    }
}

impl PrintFlow {
    fn begin_content(&mut self, origin: f32, leading_margin: impl FnOnce() -> f32) {
        let last_break = self.breaks.forced.last().copied().unwrap_or_default();
        if !std::mem::take(&mut self.break_pending) || f64::from(self.completed_end) <= last_break {
            return;
        }
        let top = origin + self.offset;
        self.offset += (self.completed_end - top).max(0.0);
        // Keep the following block's positive margin, to the extent it
        // lies between the two boxes. Earlier margins end with the old page.
        let cut = (top - leading_margin()).max(self.completed_end);
        self.breaks.forced.push(f64::from(cut));
    }

    fn finish_content(&mut self, bottom: f32) {
        self.completed_end = self.completed_end.max(bottom);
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
    mut id: LayoutBoxId,
) -> f32 {
    let top = origins[world.boxes.index_of(id)].y;
    let mut margin = 0.0_f32;
    loop {
        let layout_box = &world.boxes[id];
        margin = margin.max(layout_box.final_layout().margin.top);
        let Some(child) = layout_box
            .children()
            .iter()
            .copied()
            .find(|&child| participates_in_print_flow(&world.boxes[child]))
        else {
            break;
        };
        if origins[world.boxes.index_of(child)].y != top {
            break;
        }
        id = child;
    }
    margin
}

fn forces_page_break(value: BreakBetween) -> bool {
    matches!(value, BreakBetween::Page | BreakBetween::Always)
}
