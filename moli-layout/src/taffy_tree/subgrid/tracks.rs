//! Mapping of a shared span to its local track sizes and line names.

use super::*;
use crate::style::GridTrackList;
use style::values::generics::grid::{GenericGridTemplateComponent, LineNameListValue, RepeatCount};

fn line_names(axis: &AxisInfo, start: usize, end: usize) -> Vec<Vec<Atom>> {
    if start == end {
        return Vec::new();
    }
    (start..=end)
        .map(|i| axis.names_for_line(i).to_vec())
        .collect()
}

fn merge_line_names(
    names: &mut [Vec<Atom>],
    template: &style::values::computed::GridTemplateComponent,
) {
    let GenericGridTemplateComponent::Subgrid(list) = template else {
        return;
    };
    let remaining = names.len().saturating_sub(list.expanded_line_names_length);
    let mut lines = names.iter_mut();
    for group in list.line_names.iter() {
        let (groups, count) = match group {
            LineNameListValue::LineNames(names) => (std::slice::from_ref(names), 1),
            LineNameListValue::Repeat(repeat) => {
                let groups = &*repeat.line_names;
                let count = match repeat.count {
                    RepeatCount::Number(n) => n as usize,
                    RepeatCount::AutoFill => remaining / groups.len(),
                    RepeatCount::AutoFit => 0,
                };
                (groups, count)
            }
        };
        for group in groups
            .iter()
            .cycle()
            .take(count.saturating_mul(groups.len()))
        {
            let Some(line) = lines.next() else { return };
            for ident in group.iter() {
                if !line.contains(&ident.0) {
                    line.push(ident.0.clone());
                }
            }
        }
    }
}

// A zero-sized track keeps its gutters. An empty auto-fit track does not.
// Preserve the portion from the first to the last collapsed track as a
// single auto-fit group, including any occupied tracks and internal names.
fn freeze_template(
    axis: &AxisInfo,
    start: usize,
    end: usize,
    names: &mut Vec<Vec<Atom>>,
) -> GridTrackList {
    use taffy::style_helpers::{length, percent};
    use taffy::{GridTemplateComponent as Track, GridTemplateRepetition, RepetitionCount};

    let width = |i: usize| axis.positions[i].end - axis.positions[i].start;
    let (Some(first), Some(last)) = (axis.collapsed_tracks.first(), axis.collapsed_tracks.last())
    else {
        return GridTrackList::Fixed((start..end).map(width).collect());
    };
    let single = |i| Track::Single(length(width(i)));
    let mut template: Vec<_> = (start..first.start).map(single).collect();
    let mut tracks: Vec<_> = (first.start..last.end).map(|i| length(width(i))).collect();
    // Taffy counts repetitions before collapsing unoccupied slots. A full
    // container breadth in the first such slot ensures exactly one copy,
    // even if the remaining fixed tracks would fit many times. That slot
    // collapses before sizing and never contributes to the used extent.
    tracks[0] = percent(1.0);
    let line_names = names
        .splice(first.start - start..=last.end - start, [vec![], vec![]])
        .collect();
    template.push(Track::Repeat(GridTemplateRepetition {
        count: RepetitionCount::AutoFit,
        tracks,
        line_names,
    }));
    template.extend((last.end..end).map(single));
    GridTrackList::AutoFit(template)
}

pub(super) fn freeze_tracks(style: &mut NumericStyle, direction: AbsoluteAxis, axis: &AxisInfo) {
    // A shared track list already carries its effective gap and stretch rules.
    if style.view().inherited_axes().get_abs(direction) {
        return;
    }
    let start = usize::from(axis.negative_implicit_tracks);
    let end = start + usize::from(axis.explicit_tracks);
    // The auto track pattern runs forward after the explicit grid and
    // backwards before it. Preserve the explicit origin for negative lines.
    let implicit = axis.positions[end..]
        .iter()
        .chain(&axis.positions[..start])
        .map(|pos| taffy::style_helpers::length(pos.end - pos.start))
        .collect();
    let mut names = line_names(axis, start, end);
    let template = freeze_template(axis, start, end, &mut names);
    style.set_grid_tracks(
        direction,
        GridTracks {
            template,
            names,
            implicit,
        },
    );
}

/// One shared axis in root grid coordinates. The two outer adjustments
/// include ancestor insets. The inner adjustments center the local gutter
/// on the corresponding parent line, including when it is narrower.
pub(super) struct SharedAxis {
    pub(super) id: LayoutBoxId,
    pub(super) span: Line<u16>,
    pub(super) reversed: bool,
    pub(super) edges: Line<f32>,
    gap: f32,
    names: Vec<Vec<Atom>>,
}

impl SharedAxis {
    pub(super) fn project(&self, local: Line<u16>) -> Line<u16> {
        if self.reversed {
            Line {
                start: self.span.end - local.end,
                end: self.span.end - local.start,
            }
        } else {
            local.map(|i| self.span.start + i)
        }
    }

    pub(super) fn adjustments(&self, span: Line<u16>, root: &AxisInfo) -> Line<f32> {
        let half_difference = |i: u16| {
            let i = usize::from(i);
            let (a, b) = (root.positions[i - 1], root.positions[i]);
            (self.gap - (a.start.max(b.start) - a.end.min(b.end))) * 0.5
        };
        Line {
            start: if span.start == self.span.start {
                self.edges.start
            } else {
                half_difference(span.start)
            },
            end: if span.end == self.span.end {
                self.edges.end
            } else {
                half_difference(span.end)
            },
        }
    }

    pub(super) fn tracks(&self, root: &AxisInfo) -> GridTracks {
        let mut sizes = (self.span.start..self.span.end)
            .map(|i| {
                let pos = root.positions[usize::from(i)];
                let inset = self.adjustments(
                    Line {
                        start: i,
                        end: i + 1,
                    },
                    root,
                );
                // Keep the signed distance between the two gutter edges.
                // They can overlap. Taffy clamps the item's available space
                // to zero, but still needs this distance to place later lines.
                pos.end - pos.start - inset.sum()
            })
            .collect::<Vec<_>>();
        if self.reversed {
            sizes.reverse();
        }
        GridTracks {
            template: GridTrackList::Inherited {
                sizes,
                gap: self.gap,
            },
            names: self.names.clone(),
            implicit: Vec::new(),
        }
    }
}

pub(super) fn clamp_to_explicit(span: Line<u16>, axis: &AxisInfo) -> Line<u16> {
    // Resolve against hypothetical implicit lines first. Clamp the result
    // and use the exact same lines for contribution and final placement.
    if axis.explicit_tracks == 0 {
        return span;
    }
    let first = axis.negative_implicit_tracks;
    let end = first + axis.explicit_tracks;
    let start = span.start.clamp(first, end - 1);
    Line {
        start,
        end: span.end.clamp(start + 1, end),
    }
}

fn gap_for_span(axis: &AxisInfo, span: Line<u16>, rtl: bool) -> f32 {
    let positions = &axis.positions[usize::from(span.start)..usize::from(span.end)];
    // Use the two edges that face each other, even when the provisional
    // track is narrower than its padding and its start lies past its end.
    match positions {
        [a, b, ..] if rtl => a.start - b.end,
        [a, b, ..] => b.start - a.end,
        _ => 0.0,
    }
}

impl Placement {
    /// Resolve edges and line names in the immediate parent's coordinates.
    /// Both axes must use the same gap rules, even if only one is projected
    /// into a more distant ancestor.
    pub(super) fn inherit(
        &self,
        id: LayoutBoxId,
        style: &crate::ResolvedLayoutStyle,
        axis: AbsoluteAxis,
        area: Area,
    ) -> Option<SharedAxis> {
        use style::values::generics::length::GenericLengthPercentageOrNormal::Normal;
        let numeric = style.numeric();
        let tracks = axes(&self.info).get_abs(axis);
        let span = area.get_abs(axis);
        let basis = self.cells.get(&id)?.parent_size;
        let inset = numeric
            .margin()
            .resolve_or_zero(basis.width, resolve_stylo_calc_value)
            + numeric
                .padding()
                .resolve_or_zero(basis.width, resolve_stylo_calc_value)
            + numeric
                .border()
                .resolve_or_zero(basis.width, resolve_stylo_calc_value);
        let position = style.stylo_computed_values()?.get_position();
        let (mut edges, normal, template) = match axis {
            Horizontal => (
                inset.horizontal_components(),
                matches!(position.column_gap, Normal),
                &position.grid_template_columns,
            ),
            Vertical => (
                inset.vertical_components(),
                matches!(position.row_gap, Normal),
                &position.grid_template_rows,
            ),
        };
        if axis == Horizontal && self.rtl {
            std::mem::swap(&mut edges.start, &mut edges.end);
        }
        let gap = if normal {
            gap_for_span(tracks, span, axis == Horizontal && self.rtl)
        } else {
            taffy::GridContainerStyle::gap(&numeric)
                .get_abs(axis)
                .resolve_or_zero(basis.get_abs(axis), resolve_stylo_calc_value)
        };
        let reversed = axis == Horizontal && self.rtl != numeric.direction().is_rtl();
        let mut names = line_names(tracks, span.start.into(), span.end.into());
        if reversed {
            names.reverse();
        }
        merge_line_names(&mut names, template);
        Some(SharedAxis {
            id,
            span,
            reversed,
            edges,
            gap,
            names,
        })
    }
}
