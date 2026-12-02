use std::{fmt::Debug, hash::Hash, ops::Range};

use style::values::specified::{BreakBetween, BreakWithin};

use crate::{LayoutBoxGeometry, LayoutDisplay, LayoutFragment, LayoutFragmentKind, LayoutWorld};

/// Break opportunities in the main document's untransformed vertical flow.
#[derive(Default)]
pub struct PrintBreaks {
    pub forced: Vec<f64>,
    pub opportunities: Vec<f64>,
    pub avoid: Vec<Range<f64>>,
}

impl PrintBreaks {
    pub(crate) fn collect<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        geometry: &[LayoutBoxGeometry],
        fragments: &[LayoutFragment],
    ) -> Self {
        let mut breaks = Self::default();
        let mut break_after = Vec::new();
        let mut flow_ends = Vec::new();
        let mut leading_margins = Vec::new();
        let mut pending = vec![world.root()];
        while let Some(id) = pending.pop() {
            let layout_box = &world.boxes[id];
            let style = layout_box.style();
            let display = style.display();
            // Positioned and floated content do not introduce breaks in the
            // surrounding flow. Inline and table-cell contents fragment with
            // their enclosing line or row.
            if style.is_out_of_flow()
                || style.is_floated()
                || display.is_inline_level()
                || matches!(
                    display,
                    LayoutDisplay::TableCell
                        | LayoutDisplay::TableColumn
                        | LayoutDisplay::TableColumnGroup
                )
            {
                continue;
            }
            let geometry = &geometry[world.boxes.index_of(id)];
            let top = f64::from(geometry.layout_origin_in_document.y);
            let bottom = top + f64::from(geometry.border_box.height);
            let document_box = id == world.root() || geometry.is_body_element;
            if !document_box {
                if top < bottom {
                    breaks.opportunities.push(top);
                    flow_ends.push(bottom);
                    let margin = f64::from(layout_box.final_layout().margin.top);
                    if margin > 0.0 {
                        leading_margins.push((top, margin));
                    }
                }
                if let Some(computed) = style.stylo_computed_values() {
                    if forces_page_break(computed.clone_break_before()) {
                        if top < bottom {
                            breaks.forced.push(top);
                        } else {
                            // An empty break marker hands the break to the
                            // next piece of flow content.
                            break_after.push(top);
                        }
                    }
                    if forces_page_break(computed.clone_break_after()) {
                        break_after.push(bottom);
                    }
                    if matches!(
                        computed.clone_break_inside(),
                        BreakWithin::Avoid | BreakWithin::AvoidPage
                    ) && top < bottom
                    {
                        breaks.avoid.push(top..bottom);
                    }
                }
            }
            if document_box || !style.clips_overflow() {
                for id in &geometry.fragments {
                    let fragment = &fragments[id.index()];
                    if matches!(fragment.kind, LayoutFragmentKind::Line { .. }) {
                        breaks.opportunities.push(top + f64::from(fragment.rect.y));
                        flow_ends.push(top + f64::from(fragment.rect.bottom()));
                    }
                }
                pending.extend(layout_box.children().iter().rev().copied());
            }
        }

        breaks.opportunities.sort_unstable_by(f64::total_cmp);
        breaks.opportunities.dedup();
        // A break after a box goes before the following flow content. The
        // last box has no following break opportunity, so it adds no sheet.
        for bottom in break_after {
            let next = breaks.opportunities.partition_point(|&top| top < bottom);
            if let Some(&top) = breaks.opportunities.get(next) {
                breaks.forced.push(top);
            }
        }
        breaks.forced.sort_unstable_by(f64::total_cmp);
        breaks.forced.dedup();
        if !breaks.forced.is_empty() {
            flow_ends.sort_unstable_by(f64::total_cmp);
            leading_margins.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            breaks.forced.retain_mut(|top| {
                let prior = flow_ends.partition_point(|&end| end <= *top);
                let Some(&prior_end) = prior.checked_sub(1).and_then(|i| flow_ends.get(i)) else {
                    // A break before the first flow content adds no sheet.
                    return false;
                };
                // Keep the following block's margin at a forced break. A
                // first child's collapsed margin shares its parent's origin.
                let start = leading_margins.partition_point(|&(y, _)| y < *top);
                let margin = leading_margins[start..]
                    .iter()
                    .take_while(|&&(y, _)| y == *top)
                    .fold(0.0_f64, |margin, &(_, next)| margin.max(next));
                *top = (*top - margin).max(prior_end);
                true
            });
            breaks.forced.sort_unstable_by(f64::total_cmp);
            breaks.forced.dedup();
        }
        if let Some(first_end) = flow_ends.into_iter().min_by(f64::total_cmp) {
            // A leading block margin isn't a place to end the first page.
            breaks.opportunities.retain(|&top| top >= first_end);
        }
        breaks
    }
}

fn forces_page_break(value: BreakBetween) -> bool {
    matches!(value, BreakBetween::Page | BreakBetween::Always)
}
