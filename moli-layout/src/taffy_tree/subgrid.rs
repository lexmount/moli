//! Share tracks with a grid item without flattening its box or paint tree.
//! Taffy exposes resolved placement and track edges through DetailedGridInfo.
//! Use the placement alone to map subgrid items into the parent for sizing,
//! then lay out the original boxes with the same resolved track sizes.

use super::*;
use crate::style::{GridTracks, NumericStyle};
use taffy::{BoxGenerationMode, DetailedGridItemsInfo, DetailedGridTracksInfo};

#[derive(Default)]
pub(super) struct GridProbe {
    pub(super) items: Vec<LayoutBoxId>,
    pub(super) styles: HashMap<LayoutBoxId, NumericStyle>,
    pub(super) placement_only: bool,
    pub(super) details: Option<DetailedGridInfo<Atom>>,
}

impl GridProbe {
    fn run<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &mut LayoutWorld<N>,
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> Option<DetailedGridInfo<Atom>> {
        // Only PerformLayout reports grid details. FullMeasurementTree keeps
        // all descendant geometry and paint writes out of this probe.
        compute_grid_layout(
            &mut FullMeasurementTree::for_grid(world, self),
            id.to_taffy(),
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            },
        );
        self.details.take()
    }

    fn place<N: Copy + Debug + Eq + Hash>(
        world: &mut LayoutWorld<N>,
        id: LayoutBoxId,
        inputs: LayoutInput,
        tracks: Option<Size<Option<GridTracks>>>,
    ) -> Option<(Vec<LayoutBoxId>, DetailedGridInfo<Atom>)> {
        let mut probe = Self {
            placement_only: true,
            items: world.boxes[id]
                .layout_children
                .iter()
                .copied()
                .filter(|&child| {
                    let style = world.boxes[child].style.numeric();
                    style.box_generation_mode() != BoxGenerationMode::None
                        && !style.position().is_out_of_flow()
                })
                .collect(),
            ..Self::default()
        };
        if let Some(tracks) = tracks {
            let mut style = world.boxes[id].style.numeric.clone();
            style.set_grid_tracks(tracks);
            probe.styles.insert(id, style);
        }
        let details = probe.run(world, id, inputs)?;
        Some((probe.items, details))
    }

    fn add(&mut self, id: LayoutBoxId, mut style: NumericStyle, area: Area, parent: &GridInfo) {
        // Pin every item to its original area. Otherwise projecting a child
        // changes the occupancy seen by later auto-placed siblings.
        let placement = area.zip_map(axes(parent), |span, tracks| {
            let mut start = span.start as i16 + 1 - tracks.negative_implicit_tracks as i16;
            if start <= 0 {
                // Lines before the explicit grid are addressed from its end.
                start -= tracks.explicit_tracks as i16 + 2;
            }
            (start, span.end - span.start)
        });
        style.set_grid_area(placement.height, placement.width);
        self.items.push(id);
        self.styles.insert(id, style);
    }
}

type GridInfo = DetailedGridInfo<Atom>;
type AxisInfo = DetailedGridTracksInfo<Atom>;
// Half-open offsets in the full track list, including leading implicit tracks.
type Area = Size<Line<u16>>;

fn area(item: &DetailedGridItemsInfo) -> Area {
    Size {
        width: Line {
            start: item.column_start - 1,
            end: item.column_end - 1,
        },
        height: Line {
            start: item.row_start - 1,
            end: item.row_end - 1,
        },
    }
}

fn axes(info: &GridInfo) -> Size<&AxisInfo> {
    Size {
        width: &info.columns,
        height: &info.rows,
    }
}

struct Subgrid {
    id: LayoutBoxId,
    area: Area,
    shared: Size<bool>,
}

impl Subgrid {
    fn placement_tracks(&self, parent: &GridInfo) -> Size<Option<GridTracks>> {
        // Placement only needs the track count and inherited line names.
        self.area
            .zip_map(self.shared, |span, shared| shared.then_some(span))
            .zip_map(axes(parent), |span, axis| {
                let span = span?;
                let start = usize::from(span.start);
                let end = usize::from(span.end);
                Some(GridTracks {
                    sizes: vec![0.0; end - start],
                    names: line_names(axis, start, end),
                    ..Default::default()
                })
            })
    }

    fn project(&self, item: &DetailedGridItemsInfo, local: &GridInfo) -> Area {
        let local = area(item).zip_map(axes(local), |span, tracks| {
            span.map(|line| line.saturating_sub(tracks.negative_implicit_tracks))
        });
        self.area
            .zip_map(self.shared, |span, shared| (span, shared))
            .zip_map(local, |(span, shared), child| {
                if !shared {
                    return span;
                }
                // A subgridded axis cannot create implicit tracks outside its span.
                let start = (span.start + child.start).min(span.end - 1);
                let end = (span.start + child.end).clamp(start + 1, span.end);
                Line { start, end }
            })
    }

    fn inherited(
        &self,
        style: &crate::ResolvedLayoutStyle,
        parent: &GridInfo,
    ) -> Option<Size<Option<GridTracks>>> {
        use style::values::generics::length::GenericLengthPercentageOrNormal::Normal;
        let position = style.stylo_computed_values()?.get_position();
        let numeric = style.numeric();
        let parent_area = self.area.zip_map(axes(parent), |span, tracks| {
            tracks
                .positions
                .get(usize::from(span.start)..usize::from(span.end))
        });
        let columns = parent_area.width?;
        let rows = parent_area.height?;
        if columns.is_empty() || rows.is_empty() {
            return None;
        }
        let width = Some(extent(columns));
        let edges = numeric
            .padding()
            .resolve_or_zero(width, resolve_stylo_calc_value)
            + numeric
                .border()
                .resolve_or_zero(width, resolve_stylo_calc_value)
            + numeric
                .margin()
                .resolve_or_zero(width, resolve_stylo_calc_value);
        let gap = taffy::GridContainerStyle::gap(&numeric);
        let mut tracks = self.placement_tracks(parent);
        if let Some(axis) = &mut tracks.width {
            let gap = (!matches!(position.column_gap, Normal))
                .then(|| gap.width.resolve_or_zero(width, resolve_stylo_calc_value));
            inherit(axis, columns, edges.horizontal_components(), gap);
        }
        if let Some(axis) = &mut tracks.height {
            let gap = (!matches!(position.row_gap, Normal)).then(|| {
                gap.height
                    .resolve_or_zero(Some(extent(rows)), resolve_stylo_calc_value)
            });
            inherit(axis, rows, edges.vertical_components(), gap);
        }
        Some(tracks)
    }
}

fn line_names(axis: &AxisInfo, start: usize, end: usize) -> Vec<Vec<Atom>> {
    // A wholly implicit axis has no template or template line-name list.
    if start == end {
        return Vec::new();
    }
    (start..=end)
        .map(|i| axis.names_for_line(i).to_vec())
        .collect()
}

fn extent(positions: &[Line<f32>]) -> f32 {
    let first = positions[0];
    let last = positions[positions.len() - 1];
    first.end.max(last.end) - first.start.min(last.start)
}

fn inherit(tracks: &mut GridTracks, positions: &[Line<f32>], edges: Line<f32>, gap: Option<f32>) {
    let last = positions.len() - 1;
    let reversed = positions[0].start > positions[last].start;
    let gap_between = |a: Line<f32>, b: Line<f32>| a.start.max(b.start) - a.end.min(b.end);
    let inherited_gap = if last == 0 {
        0.0
    } else {
        gap_between(positions[0], positions[1])
    };
    let gap = gap.unwrap_or(inherited_gap).max(0.0);
    tracks.gap = Some(gap);
    // Gutters are centered on the parent's grid lines. At the outer
    // edges the subgrid's own margin, border and padding consume space.
    for (i, pos) in positions.iter().enumerate() {
        let before = if i == 0 {
            if reversed { edges.end } else { edges.start }
        } else {
            (gap - gap_between(positions[i - 1], *pos)) / 2.0
        };
        let after = if i == last {
            if reversed { edges.start } else { edges.end }
        } else {
            (gap - gap_between(*pos, positions[i + 1])) / 2.0
        };
        tracks.sizes[i] = (pos.end - pos.start - before - after).max(0.0);
    }
}

fn resolved_tracks(axis: &AxisInfo) -> GridTracks {
    let start = usize::from(axis.negative_implicit_tracks);
    let end = start + usize::from(axis.explicit_tracks);
    // The auto track pattern runs forward after the explicit grid and
    // backwards before it. Preserve the explicit origin for negative lines.
    let implicit = axis.positions[end..]
        .iter()
        .chain(&axis.positions[..start])
        .map(|pos| taffy::style_helpers::length(pos.end - pos.start))
        .collect();
    GridTracks {
        sizes: axis.positions[start..end]
            .iter()
            .map(|pos| pos.end - pos.start)
            .collect(),
        names: line_names(axis, start, end),
        implicit,
        gap: None,
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    fn resolve_subgrids(
        &mut self,
        root: LayoutBoxId,
        inputs: LayoutInput,
        items: &[LayoutBoxId],
        parent: &GridInfo,
        axis: AbsoluteAxis,
    ) -> Option<Vec<(LayoutBoxId, NumericStyle)>> {
        let mut sizing = GridProbe::default();
        let mut subgrids = Vec::new();
        let shared = Size {
            width: axis == AbsoluteAxis::Horizontal,
            height: axis == AbsoluteAxis::Vertical,
        };
        for (&id, item) in items.iter().zip(&parent.items) {
            let style = &self.boxes[id].style;
            let area = area(item);
            let Some(axes) = style.subgrid_axes().filter(|axes| axes.get_abs(axis)) else {
                sizing.add(id, style.numeric.clone(), area, parent);
                continue;
            };
            let subgrid = Subgrid {
                id,
                area,
                shared: axes,
            };
            let (children, local) = GridProbe::place(
                self,
                id,
                LayoutInput::HIDDEN,
                Some(subgrid.placement_tracks(parent)),
            )?;
            if children.is_empty() {
                // An empty subgrid can still establish implicit parent tracks.
                sizing.add(id, self.boxes[id].style.numeric.clone(), area, parent);
            }
            for (child, placement) in children.into_iter().zip(&local.items) {
                let projected = subgrid.project(placement, &local);
                sizing.add(
                    child,
                    self.boxes[child].style.numeric.clone(),
                    projected,
                    parent,
                );
            }
            subgrids.push(Subgrid { shared, ..subgrid });
        }
        if subgrids.is_empty() {
            return None;
        }
        let resolved = sizing.run(self, root, inputs)?;
        let mut styles = Vec::with_capacity(subgrids.len() + 1);
        for grid in subgrids {
            let style = &self.boxes[grid.id].style;
            let mut numeric = style.numeric.clone();
            numeric.set_grid_tracks(grid.inherited(style, &resolved)?);
            styles.push((grid.id, numeric));
        }
        let mut style = self.boxes[root].style.numeric.clone();
        style.set_grid_tracks(shared.zip_map(axes(&resolved), |shared, axis| {
            shared.then(|| resolved_tracks(axis))
        }));
        styles.push((root, style));
        Some(styles)
    }

    pub(super) fn layout_grid(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        full_measurement: bool,
        sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        let layout = |world: &mut Self| {
            if full_measurement {
                compute_grid_layout(
                    &mut FullMeasurementTree::new(world, sizes),
                    id.to_taffy(),
                    LayoutInput {
                        run_mode: RunMode::PerformLayout,
                        ..inputs
                    },
                )
            } else {
                compute_grid_layout(world, id.to_taffy(), inputs)
            }
        };
        let shared = self.boxes[id]
            .layout_children
            .iter()
            .filter_map(|&item| self.boxes[item].style.subgrid_axes())
            .reduce(|a, b| a.zip_map(b, |a, b| a || b));
        let Some(shared) = shared.filter(|_| self.boxes[id].style.uses_horizontal_writing_mode())
        else {
            return layout(self);
        };
        let Some((items, parent)) = GridProbe::place(self, id, inputs, None) else {
            return layout(self);
        };
        // Track distributions can change without changing the container size.
        // Taffy cache keys do not include pass-local style overrides.
        let outer = self.complete_measurements.take();
        let mut originals = Vec::new();
        // Size columns first. A grid sharing only columns contributes its
        // own height to the row pass with those column widths in effect.
        for axis in [AbsoluteAxis::Horizontal, AbsoluteAxis::Vertical] {
            if shared.get_abs(axis)
                && let Some(styles) = self.resolve_subgrids(id, inputs, &items, &parent, axis)
            {
                for (item, style) in styles {
                    if item != id {
                        self.clear_layout_caches(item);
                    }
                    originals.push((
                        item,
                        std::mem::replace(&mut self.boxes[item].style.numeric, style),
                    ));
                }
            }
        }
        let result = layout(self);
        for (item, style) in originals.into_iter().rev() {
            if item != id {
                self.clear_layout_caches(item);
            }
            self.boxes[item].style.numeric = style;
        }
        self.complete_measurements = outer;
        result
    }
}
