//! Taffy owns placement and track sizing. Keep every real grid item in its
//! occupied area, and supply extra sizing contributions for the shared axis.
//! Only the final pass lays out the original boxes and produces paint geometry.

use super::*;
use crate::style::{GridTracks, NumericStyle};
use AbsoluteAxis::{Horizontal, Vertical};
mod tracks;
use taffy::{
    BoxGenerationMode, DetailedGridItemsInfo, DetailedGridTracksInfo, GridItemStyle, GridPlacement,
    LengthPercentageAuto,
};
use tracks::{SharedAxis, clamp_to_explicit, freeze_tracks};

type GridInfo = DetailedGridInfo<Atom>;
type AxisInfo = DetailedGridTracksInfo<Atom>;
type Styles = HashMap<LayoutBoxId, NumericStyle>;
// Half-open offsets in the full track list, including leading implicit tracks.
type Area = Size<Line<u16>>;

fn axes(info: &GridInfo) -> Size<&AxisInfo> {
    Size {
        width: &info.columns,
        height: &info.rows,
    }
}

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

fn pin(style: &mut NumericStyle, area: Area, grid: &GridInfo) {
    let placement = area.zip_map(axes(grid), |span, tracks| {
        let mut start = span.start as i16 + 1 - tracks.negative_implicit_tracks as i16;
        if start <= 0 {
            // Lines before the explicit grid are addressed from its end.
            start -= tracks.explicit_tracks as i16 + 2;
        }
        (start, span.end - span.start)
    });
    style.set_grid_area(placement.map(Some));
}

// A measurement can project the same source box into more than one span.
// Taffy addresses these entries by index (root at zero). Only the source
// box's real handle ever enters recursive layout or the world's caches.
struct ProbeNode {
    source: LayoutBoxId,
    style: NumericStyle,
    contribution: Option<Area>,
}

pub(super) struct GridProbe {
    nodes: Vec<ProbeNode>,
    pub(super) details: Option<GridInfo>,
    // Final child inputs from the local grid, including stretch, margins and
    // the percentage basis. Project only the axis being sized into the parent.
    cells: HashMap<LayoutBoxId, LayoutInput>,
    constraints: HashMap<LayoutBoxId, LayoutInput>,
    indefinite: HashSet<LayoutBoxId>,
    // Placement needs the independent axis only. Sizing needs the shared axis.
    measure: Option<AbsoluteAxis>,
}

struct Placement {
    rtl: bool,
    items: Vec<LayoutBoxId>,
    info: GridInfo,
    indefinite: HashSet<LayoutBoxId>,
    cells: HashMap<LayoutBoxId, LayoutInput>,
}

impl GridProbe {
    fn new(source: LayoutBoxId, style: NumericStyle, measure: Option<AbsoluteAxis>) -> Self {
        Self {
            nodes: vec![ProbeNode {
                source,
                style,
                contribution: None,
            }],
            details: None,
            cells: HashMap::new(),
            constraints: HashMap::new(),
            indefinite: HashSet::new(),
            measure,
        }
    }

    pub(super) fn children(&self) -> std::ops::Range<usize> {
        1..self.nodes.len()
    }

    pub(super) fn source(&self, node: NodeId) -> NodeId {
        self.nodes[usize::from(node)].source.to_taffy()
    }

    pub(super) fn style(&self, node: NodeId) -> LayoutStyleView<'_> {
        self.nodes[usize::from(node)].style.view()
    }

    pub(super) fn prepare(&mut self, node: NodeId, inputs: &mut LayoutInput) -> bool {
        let id = LayoutBoxId::from_taffy(node);
        if inputs.run_mode == RunMode::PerformLayout {
            // The final alignment callback gives us the local available space
            // without having to actually lay out the item's descendants.
            self.cells.insert(id, *inputs);
            return false;
        }
        let Some(measure) = self.measure.filter(|&axis| inputs.axis.contains(axis)) else {
            return false;
        };
        if inputs.parent_size.get_abs(measure).is_none() {
            self.indefinite.insert(id);
        }
        if let Some(local) = self.constraints.get(&id) {
            match measure {
                Vertical => {
                    inputs.parent_size.width = local.parent_size.width;
                    inputs.known_dimensions.width = local.known_dimensions.width;
                    inputs.known_dimensions_are_definite.width =
                        local.known_dimensions_are_definite.width;
                    inputs.available_space.width = local.available_space.width;
                }
                Horizontal => {
                    inputs.parent_size.height = local.parent_size.height;
                    inputs.known_dimensions.height = local.known_dimensions.height;
                    inputs.known_dimensions_are_definite.height =
                        local.known_dimensions_are_definite.height;
                    inputs.available_space.height = local.available_space.height;
                }
            }
        }
        true
    }

    fn run<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &mut LayoutWorld<N>,
        inputs: LayoutInput,
    ) -> Option<Placement> {
        compute_grid_layout(
            &mut FullMeasurementTree::for_grid(world, self),
            NodeId::new(0),
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            },
        );
        let info = self.details.take()?;
        (self.children().len() == info.items.len()).then(|| Placement {
            rtl: self.nodes[0].style.view().direction().is_rtl(),
            items: self.nodes[1..].iter().map(|node| node.source).collect(),
            info,
            indefinite: std::mem::take(&mut self.indefinite),
            cells: std::mem::take(&mut self.cells),
        })
    }

    fn place<N: Copy + Debug + Eq + Hash>(
        world: &mut LayoutWorld<N>,
        id: LayoutBoxId,
        inputs: LayoutInput,
        style: NumericStyle,
        independent: AbsoluteAxis,
    ) -> Option<Placement> {
        // Columns are resolved first. Before that pass there is no definite
        // width for measuring row content, so only collect the placements.
        let limits = style.view().inherited_track_counts();
        let mut probe = Self::new(id, style, (independent == Horizontal).then_some(Horizontal));
        for &child in &world.boxes[id].layout_children {
            let mut item = world.boxes[child].style.numeric.clone();
            if item.view().box_generation_mode() == BoxGenerationMode::None
                || item.view().position().is_out_of_flow()
            {
                continue;
            }
            // Bound an automatic span before it can grow the implicit grid
            // and change the placement cursor for all subsequent items.
            for axis in [Horizontal, Vertical] {
                let Some(limit) = limits.get_abs(axis) else {
                    continue;
                };
                let placement = item.view().grid_placement(axis);
                if !placement.is_definite()
                    && let (GridPlacement::Span(n), _) | (_, GridPlacement::Span(n)) =
                        (placement.start, placement.end)
                    && n > limit
                {
                    item.set_grid_placement(axis, (0, limit));
                }
            }
            probe.nodes.push(ProbeNode {
                source: child,
                style: item,
                contribution: None,
            });
        }
        let placed = probe.run(world, inputs)?;
        // Distinct line references can clamp to the same track. Feed only
        // those definite positions back to Taffy so that auto-placement on
        // the other axis accounts for their actual occupancy.
        let mut changed = false;
        for axis in [Horizontal, Vertical] {
            let tracks = axes(&placed.info).get_abs(axis);
            if limits.get_abs(axis).is_none()
                || tracks.positions.len() == usize::from(tracks.explicit_tracks)
            {
                continue;
            }
            for (node, item) in probe.nodes[1..].iter_mut().zip(&placed.info.items) {
                let span = area(item).get_abs(axis);
                let bounded = clamp_to_explicit(span, tracks);
                if span != bounded && node.style.view().grid_placement(axis).is_definite() {
                    node.style.set_grid_placement(
                        axis,
                        (
                            (bounded.start - tracks.negative_implicit_tracks + 1) as i16,
                            bounded.end - bounded.start,
                        ),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            probe.run(world, inputs)
        } else {
            Some(placed)
        }
    }

    fn add(&mut self, id: LayoutBoxId, mut style: NumericStyle, area: Area, parent: &GridInfo) {
        pin(&mut style, area, parent);
        self.nodes.push(ProbeNode {
            source: id,
            style,
            contribution: Some(area),
        });
    }
}

/// Resolve one axis at a time. The root occupancy comes from the original
/// children. Descendants can contribute only inside those occupied areas.
struct AxisSizing<'a> {
    axis: AbsoluteAxis,
    root: &'a GridInfo,
    sizing: GridProbe,
    shared: Vec<SharedAxis>,
    styles: Styles,
}

fn with_span(mut area: Area, axis: AbsoluteAxis, span: Line<u16>) -> Area {
    match axis {
        Horizontal => area.width = span,
        Vertical => area.height = span,
    }
    area
}

fn inflate(style: &mut NumericStyle, axis: AbsoluteAxis, basis: Option<f32>, extra: Line<f32>) {
    let mut margin = style
        .view()
        .margin()
        .resolve_or_zero(basis, resolve_stylo_calc_value);
    match axis {
        Horizontal => {
            margin.left += extra.start;
            margin.right += extra.end;
        }
        Vertical => {
            margin.top += extra.start;
            margin.bottom += extra.end;
        }
    }
    style.set_margin(margin.map(LengthPercentageAuto::length));
}

impl AxisSizing<'_> {
    // CSS Grid 2 §9. Extend each span at the nearest occupied track out to
    // the empty edge. Taffy takes the largest contribution for equal spans.
    // These aliases share their source's local measurement constraints.
    fn empty_edges(&mut self, grid: &SharedAxis, occupied: Line<u16>, first: usize) {
        let start = occupied.start > grid.span.start && grid.edges.start != 0.0;
        let end = occupied.end < grid.span.end && grid.edges.end != 0.0;
        if !start && !end {
            return;
        }
        // Only visit the original contributions, never the aliases just added.
        for i in first..self.sizing.nodes.len() {
            let Some(area) = self.sizing.nodes[i].contribution else {
                continue;
            };
            let span = area.get_abs(self.axis);
            let mut extend = |span, extra| {
                let node = &self.sizing.nodes[i];
                let mut style = node.style.clone();
                inflate(&mut style, self.axis, None, extra);
                self.sizing.add(
                    node.source,
                    style,
                    with_span(area, self.axis, span),
                    self.root,
                );
            };
            if start && span.start == occupied.start {
                extend(
                    Line {
                        start: grid.span.start,
                        ..span
                    },
                    Line {
                        start: grid.edges.start,
                        end: 0.0,
                    },
                );
            }
            if end && span.end == occupied.end {
                extend(
                    Line {
                        end: grid.span.end,
                        ..span
                    },
                    Line {
                        start: 0.0,
                        end: grid.edges.end,
                    },
                );
            }
        }
    }

    fn empty_subgrid(&mut self, grid: &SharedAxis, area: Area) {
        if grid.span.end - grid.span.start > 1 {
            for (start, inset) in [
                (grid.span.start, grid.edges.start),
                (grid.span.end - 1, grid.edges.end),
            ] {
                if inset > 0.0 {
                    let track = Line {
                        start,
                        end: start + 1,
                    };
                    self.spacer(grid.id, with_span(area, self.axis, track), inset);
                }
            }
        }
        self.spacer(grid.id, area, grid.edges.sum());
    }

    fn spacer(&mut self, id: LayoutBoxId, area: Area, length: f32) {
        let mut size = Size::ZERO;
        match self.axis {
            Horizontal => size.width = length.max(0.0),
            Vertical => size.height = length.max(0.0),
        }
        let mut placeholder = NumericStyle::initial(None, Display::Block, false);
        placeholder.set_size(size.map(Dimension::length));
        self.sizing.add(id, placeholder, area, self.root);
    }

    fn collect<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &mut LayoutWorld<N>,
        parent: &Placement,
        id: LayoutBoxId,
        local_area: Area,
        projected: Area,
        ancestor: Option<&SharedAxis>,
    ) -> Option<()> {
        let axis = self.axis;
        let span = projected.get_abs(axis);
        let root = axes(self.root).get_abs(axis);
        let cell = *parent.cells.get(&id)?;
        let extra = ancestor.map_or(
            Line {
                start: 0.0,
                end: 0.0,
            },
            |grid| grid.adjustments(span, root),
        );
        let style = &world.boxes[id].style;
        let numeric = style.numeric();
        let Some(shared) = style.subgrid_axes().filter(|axes| axes.get_abs(axis)) else {
            let mut item = self.styles.get(&id).unwrap_or(&style.numeric).clone();
            if ancestor.is_some() {
                inflate(&mut item, axis, cell.parent_size.width, extra);
                self.sizing.constraints.insert(id, cell);
            }
            self.sizing.add(id, item, projected, self.root);
            return Some(());
        };

        let mut grid = parent.inherit(id, style, axis, local_area)?;
        if ancestor.is_some_and(|parent| parent.reversed) {
            std::mem::swap(&mut grid.edges.start, &mut grid.edges.end);
            grid.reversed = !grid.reversed;
        }
        grid.span = span;
        grid.edges.start += extra.start;
        grid.edges.end += extra.end;
        let mut local_style = self.styles.get(&id).unwrap_or(&style.numeric).clone();
        local_style.set_grid_tracks(axis, grid.tracks(root));

        // A nested grid can share both axes with a parent that only shares
        // one. Its independent ancestor supplies the other local track list.
        let cross = axis.other_axis();
        if shared.get_abs(cross) && !local_style.view().inherited_axes().get_abs(cross) {
            let other = parent.inherit(id, style, cross, local_area)?;
            local_style.set_grid_tracks(cross, other.tracks(axes(&parent.info).get_abs(cross)));
        }
        // An automatic repetition on an intrinsic independent axis must use
        // the size available during track sizing, before final stretch.
        let mut local_inputs = cell;
        let intrinsic_repeat = !shared.get_abs(cross)
            && parent.indefinite.contains(&id)
            && taffy::GridContainerStyle::grid_template_tracks(&numeric, cross)
                .is_some_and(|mut tracks| tracks.any(|track| track.is_auto_repetition()));
        if intrinsic_repeat {
            match cross {
                Horizontal => local_inputs.known_dimensions.width = None,
                Vertical => local_inputs.known_dimensions.height = None,
            }
        }
        let local = GridProbe::place(world, id, local_inputs, local_style, cross)?;
        if intrinsic_repeat {
            let style = self
                .styles
                .entry(id)
                .or_insert_with(|| world.boxes[id].style.numeric.clone());
            freeze_tracks(style, cross, axes(&local.info).get_abs(cross));
        }
        let first = self.sizing.nodes.len();
        let mut occupied = Line {
            start: span.end,
            end: span.start,
        };
        for (&child, item) in local.items.iter().zip(&local.info.items) {
            let mut child_area = area(item);
            if shared.width {
                child_area.width = clamp_to_explicit(child_area.width, &local.info.columns);
            }
            if shared.height {
                child_area.height = clamp_to_explicit(child_area.height, &local.info.rows);
            }
            let style = self
                .styles
                .entry(child)
                .or_insert_with(|| world.boxes[child].style.numeric.clone());
            pin(style, child_area, &local.info);
            let origin = axes(&local.info).get_abs(axis).negative_implicit_tracks;
            let child_span = grid.project(child_area.get_abs(axis).map(|i| i - origin));
            occupied.start = occupied.start.min(child_span.start);
            occupied.end = occupied.end.max(child_span.end);
            self.collect(
                world,
                &local,
                child,
                child_area,
                with_span(projected, axis, child_span),
                Some(&grid),
            )?;
        }
        // Keep the entire subgrid occupied for auto-fit, independent of the
        // projected descendants that contribute intrinsic sizes.
        if local.items.is_empty() {
            self.empty_subgrid(&grid, projected);
        } else {
            self.empty_edges(&grid, occupied, first);
            self.spacer(id, projected, 0.0);
        }
        self.shared.push(grid);
        Some(())
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    fn swap_grid_styles(&mut self, root: LayoutBoxId, styles: &mut Styles) {
        for (&item, style) in styles {
            if item != root && self.boxes[item].style.display().is_grid_container() {
                self.clear_layout_caches(item);
            }
            std::mem::swap(&mut self.boxes[item].style.numeric, style);
        }
    }

    fn resolve_subgrid_axes(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        axes_to_size: Size<bool>,
        originals: &mut Styles,
    ) -> Option<()> {
        let cross = if axes_to_size.width {
            Vertical
        } else {
            Horizontal
        };
        let mut parent = GridProbe::place(
            self,
            id,
            inputs,
            self.boxes[id].style.numeric.clone(),
            cross,
        )?;
        for axis in [Horizontal, Vertical] {
            if !axes_to_size.get_abs(axis) {
                continue;
            }
            let mut root = self.boxes[id].style.numeric.clone();
            if axis == Vertical && !axes_to_size.width {
                freeze_tracks(&mut root, Horizontal, &parent.info.columns);
            }
            let mut plan = AxisSizing {
                axis,
                root: &parent.info,
                sizing: GridProbe::new(id, root, Some(axis)),
                shared: Vec::new(),
                styles: Styles::new(),
            };
            for (&child, item) in parent.items.iter().zip(&parent.info.items) {
                let area = area(item);
                plan.collect(self, &parent, child, area, area, None)?;
            }
            if plan.shared.is_empty() {
                continue;
            }
            let resolved = plan.sizing.run(self, inputs)?;
            let mut styles = plan.styles;
            let tracks = axes(&resolved.info).get_abs(axis);
            for grid in plan.shared {
                let style = styles
                    .entry(grid.id)
                    .or_insert_with(|| self.boxes[grid.id].style.numeric.clone());
                style.set_grid_tracks(axis, grid.tracks(tracks));
            }
            let style = styles
                .entry(id)
                .or_insert_with(|| self.boxes[id].style.numeric.clone());
            freeze_tracks(style, axis, tracks);
            // Recursive measurements read the world directly. Publish each
            // axis before measuring the next one, including pinned children.
            self.swap_grid_styles(id, &mut styles);
            if originals.is_empty() {
                *originals = styles;
            } else {
                for (item, previous) in styles {
                    originals.entry(item).or_insert(previous);
                }
            }
            if axis == Horizontal {
                parent.info.columns = resolved.info.columns;
                parent.cells = resolved.cells;
                parent.indefinite = resolved.indefinite;
            }
        }
        Some(())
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
        let root = &self.boxes[id];
        let inherited = root.style.numeric().inherited_axes();
        let shared = root
            .layout_children
            .iter()
            .filter_map(|&item| self.boxes[item].style.subgrid_axes())
            .reduce(|a, b| a.zip_map(b, |a, b| a || b))
            .map(|axes| axes.zip_map(inherited, |shared, inherited| shared && !inherited));
        // Taffy skips the row pass for a width-only query. Do the same here
        // so an intrinsic column measurement cannot recursively size all
        // descendant row subgrids before we collect their contributions.
        let width_only = inputs.run_mode == RunMode::ComputeSize
            && inputs.axis == taffy::RequestedAxis::Horizontal
            && !full_measurement;
        let Some(shared) = shared.filter(|s| {
            (s.width || s.height && !width_only) && root.style.uses_horizontal_writing_mode()
        }) else {
            return layout(self);
        };

        // Pass-local placement and track overrides aren't part of Taffy's cache key.
        let outer = self.complete_measurements.take();
        let mut originals = Styles::new();
        let result = if self
            .resolve_subgrid_axes(id, inputs, shared, &mut originals)
            .is_some()
        {
            let result = layout(self);
            self.swap_grid_styles(id, &mut originals);
            result
        } else {
            // A failed row probe can already have installed column overrides.
            self.swap_grid_styles(id, &mut originals);
            layout(self)
        };
        self.complete_measurements = outer;
        result
    }
}
