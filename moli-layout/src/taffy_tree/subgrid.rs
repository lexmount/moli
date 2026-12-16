//! Taffy owns placement and track sizing. Keep every real grid item in its
//! occupied area, and supply extra sizing contributions for the shared axis.
//! Only the final pass lays out the original boxes and produces paint geometry.

use super::*;
use crate::style::{GridTracks, NumericStyle};
use AbsoluteAxis::{Horizontal, Vertical};
mod tracks;
use taffy::{
    BoxGenerationMode, DetailedGridItemsInfo, DetailedGridTracksInfo, GridItemStyle,
    LengthPercentageAuto,
};
use tracks::{SharedAxis, clamp_to_explicit, resolved_tracks};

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

pub(super) struct GridProbe {
    pub(super) items: Vec<LayoutBoxId>,
    pub(super) styles: Styles,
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
    fn new(measure: Option<AbsoluteAxis>) -> Self {
        Self {
            items: Vec::new(),
            styles: Styles::new(),
            details: None,
            cells: HashMap::new(),
            constraints: HashMap::new(),
            indefinite: HashSet::new(),
            measure,
        }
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
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> Option<Placement> {
        compute_grid_layout(
            &mut FullMeasurementTree::for_grid(world, self),
            id.to_taffy(),
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            },
        );
        let info = self.details.take()?;
        (self.items.len() == info.items.len()).then_some(Placement {
            rtl: world.boxes[id].style.numeric().direction().is_rtl(),
            items: std::mem::take(&mut self.items),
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
        let mut probe = Self::new((independent == Horizontal).then_some(Horizontal));
        let shared = style.view().inherited_axes();
        probe.styles.insert(id, style);
        for &child in &world.boxes[id].layout_children {
            let item = world.boxes[child].style.numeric();
            if item.box_generation_mode() != BoxGenerationMode::None
                && !item.position().is_out_of_flow()
            {
                probe.items.push(child);
            }
        }
        let placed = probe.run(world, id, inputs)?;
        let overflow = shared.zip_map(axes(&placed.info), |shared, tracks| {
            shared && tracks.positions.len() > usize::from(tracks.explicit_tracks)
        });
        if !overflow.width && !overflow.height {
            return Some(placed);
        }

        // Distinct line references can clamp to the same track. Feed only
        // those definite positions back to Taffy so that auto-placement on
        // the other axis accounts for their actual occupancy.
        for (&child, item) in placed.items.iter().zip(&placed.info.items) {
            let style = &world.boxes[child].style;
            let numeric = style.numeric();
            let spans = area(item);
            let clamp = |span, tracks: &AxisInfo| {
                let bounded = clamp_to_explicit(span, tracks);
                (bounded != span).then_some((
                    (bounded.start - tracks.negative_implicit_tracks + 1) as i16,
                    bounded.end - bounded.start,
                ))
            };
            let width = if overflow.width && numeric.grid_column().is_definite() {
                clamp(spans.width, &placed.info.columns)
            } else {
                None
            };
            let height = if overflow.height && numeric.grid_row().is_definite() {
                clamp(spans.height, &placed.info.rows)
            } else {
                None
            };
            if width.is_some() || height.is_some() {
                let mut adjusted = style.numeric.clone();
                adjusted.set_grid_area(Size { width, height });
                probe.styles.insert(child, adjusted);
            }
        }
        if probe.styles.len() == 1 {
            return Some(placed);
        }
        probe.items = placed.items;
        probe.run(world, id, inputs)
    }

    fn add(&mut self, id: LayoutBoxId, mut style: NumericStyle, area: Area, parent: &GridInfo) {
        pin(&mut style, area, parent);
        self.items.push(id);
        self.styles.insert(id, style);
    }
}

/// Resolve one axis at a time. The root occupancy comes from the original
/// children. Descendants can contribute only inside those occupied areas.
struct AxisSizing<'a> {
    axis: AbsoluteAxis,
    root: &'a GridInfo,
    sizing: GridProbe,
    shared: Vec<SharedAxis>,
    styles: &'a mut Styles,
}

impl AxisSizing<'_> {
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
                let mut margin = numeric
                    .margin()
                    .resolve_or_zero(cell.parent_size.width, resolve_stylo_calc_value);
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
                item.set_margin(margin.map(LengthPercentageAuto::length));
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
            self.styles
                .entry(id)
                .or_insert_with(|| world.boxes[id].style.numeric.clone())
                .set_grid_tracks(cross, resolved_tracks(axes(&local.info).get_abs(cross)));
        }
        // Preserve the entire occupied span for auto-fit. The subgrid acts
        // as an empty box on this axis. Its contents contribute separately.
        let mut size = Size::ZERO;
        if local.items.is_empty() {
            match axis {
                Horizontal => size.width = grid.edges.sum().max(0.0),
                Vertical => size.height = grid.edges.sum().max(0.0),
            }
        }
        let mut placeholder = NumericStyle::initial(None, Display::Block, false);
        placeholder.set_size(size.map(Dimension::length));
        let mut leading = grid.edges.start != 0.0;
        let mut trailing = grid.edges.end != 0.0;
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
            leading &= child_span.start > span.start;
            trailing &= child_span.end < span.end;
            let mapped = match axis {
                Horizontal => Size {
                    width: child_span,
                    ..projected
                },
                Vertical => Size {
                    height: child_span,
                    ..projected
                },
            };
            self.collect(world, &local, child, child_area, mapped, Some(&grid))?;
        }
        // Where no item touches an outer edge its inset cannot be charged
        // to an item directly. Keep the aggregate intrinsic contribution
        // across the span so Taffy can distribute it over the empty tracks.
        if (leading || trailing) && !local.items.is_empty() {
            placeholder = world.boxes[id].style.numeric.clone();
            placeholder.set_size(Size::auto());
            placeholder.set_min_size(Size::auto());
            placeholder.set_max_size(Size::auto());
        }
        self.sizing.add(id, placeholder, projected, self.root);
        self.shared.push(grid);
        Some(())
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    fn subgrid_styles(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        axes_to_size: Size<bool>,
    ) -> Option<Styles> {
        let mut styles = Styles::new();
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
            let mut plan = AxisSizing {
                axis,
                root: &parent.info,
                sizing: GridProbe::new(Some(axis)),
                shared: Vec::new(),
                styles: &mut styles,
            };
            for (&child, item) in parent.items.iter().zip(&parent.info.items) {
                let area = area(item);
                plan.collect(self, &parent, child, area, area, None)?;
            }
            if plan.shared.is_empty() {
                continue;
            }
            if axis == Vertical {
                // Row contributions must not redistribute the columns that
                // supplied the local widths for auto-repeat and line breaking.
                let mut fixed = self.boxes[id].style.numeric.clone();
                fixed.set_grid_tracks(Horizontal, resolved_tracks(&parent.info.columns));
                plan.sizing.styles.insert(id, fixed);
            }
            let resolved = plan.sizing.run(self, id, inputs)?;
            let tracks = axes(&resolved.info).get_abs(axis);
            for grid in plan.shared {
                let style = styles
                    .entry(grid.id)
                    .or_insert_with(|| self.boxes[grid.id].style.numeric.clone());
                style.set_grid_tracks(axis, grid.tracks(tracks));
            }
            styles
                .entry(id)
                .or_insert_with(|| self.boxes[id].style.numeric.clone())
                .set_grid_tracks(axis, resolved_tracks(tracks));
            if axis == Horizontal {
                parent.info.columns = resolved.info.columns;
                parent.cells = resolved.cells;
                parent.indefinite = resolved.indefinite;
            }
        }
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
        let mut styles = self.subgrid_styles(id, inputs, shared).unwrap_or_default();
        let swap = |world: &mut Self, styles: &mut Styles| {
            for (&item, style) in styles.iter_mut() {
                if item != id && world.boxes[item].style.display().is_grid_container() {
                    world.clear_layout_caches(item);
                }
                std::mem::swap(&mut world.boxes[item].style.numeric, style);
            }
        };
        swap(self, &mut styles);
        let result = layout(self);
        swap(self, &mut styles);
        self.complete_measurements = outer;
        result
    }
}
