//! Collect complete container results from Taffy's child layout and placement.
//!
//! Size-only shortcuts can omit baselines and content bounds. Run the
//! numeric algorithm through its final phase, keeping descendant callbacks in
//! measurement mode. Callers may collect numeric sizes without publishing
//! fragments or structural geometry. An inline flex or grid can also collect
//! an item's vertical-writing baseline during the accepted layout.

use super::*;
use std::collections::HashMap;

mod cache;
pub(crate) use cache::CompleteMeasureCache;

pub(crate) type MeasuredSizes = HashMap<LayoutBoxId, Size<f32>>;

/// Taffy reports a flex/grid container's Y baseline. For a vertical line we
/// need the item's X baseline *and* its final X position. Both are available
/// during the same solver pass, including when the child was a cache hit.
struct ItemBaseline {
    container: LayoutBoxId,
    item: NodeId,
    local: Option<f32>,
    origin: Option<f32>,
}

impl ItemBaseline {
    fn for_container<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        container: LayoutBoxId,
    ) -> Option<Self> {
        use taffy::{FlexDirection, FlexWrap, FlexboxContainerStyle};
        let root = &world.boxes[container];
        if root.style.uses_horizontal_writing_mode() || !root.style.display().is_inline_level() {
            return None;
        }
        // Numeric children are in order-modified document order. A single
        // item is unambiguous even when the container wraps. For multiple
        // items only a single flex line has known membership before layout.
        let mut items = root
            .layout_children
            .iter()
            .copied()
            .filter(|&id| {
                let style = &world.boxes[id].style;
                !style.is_out_of_flow() && style.display() != crate::LayoutDisplay::None
            })
            .peekable();
        let first = items.next()?;
        let style = root.style.numeric();
        let item = if items.peek().is_none() {
            first
        } else if root.style.display().is_flex_container() && style.flex_wrap() == FlexWrap::NoWrap
        {
            match style.flex_direction() {
                FlexDirection::ColumnReverse => items.last()?,
                FlexDirection::Column => first,
                FlexDirection::Row | FlexDirection::RowReverse => std::iter::once(first)
                    .chain(items)
                    .find(|&id| {
                        let item = world.boxes[id].style.numeric();
                        let margin = item.margin();
                        item.align_self().unwrap_or_else(|| style.align_items())
                            == taffy::AlignSelf::BASELINE
                            && !margin.left.is_auto()
                            && !margin.right.is_auto()
                    })
                    .unwrap_or(first),
            }
        } else {
            return None;
        };
        Some(Self {
            container,
            item: item.to_taffy(),
            local: None,
            origin: None,
        })
    }

    fn record<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        inputs: LayoutInput,
        output: &LayoutOutput,
    ) {
        let container = &world.boxes[self.container].style;
        let item = &world.boxes[LayoutBoxId::from_taffy(self.item)].style;
        // A child with incompatible axes or no natural baseline contributes
        // its own center. Relative positioning moves ink after alignment.
        let baseline = output
            .horizontal_baselines
            .first
            .filter(|_| item.writing_mode() == container.writing_mode())
            .unwrap_or(output.size.width * 0.5);
        let offset = if item.position() == crate::LayoutPosition::Relative {
            relative_atomic_inset_offset(item.numeric().inset(), inputs.parent_size, container).x
        } else {
            0.0
        };
        self.local = Some(baseline - offset);
    }
}

pub(super) struct ContainerTree<'a, N: Copy + Debug + Eq + Hash> {
    world: &'a mut LayoutWorld<N>,
    sizes: Option<&'a mut MeasuredSizes>,
    grid: Option<&'a mut subgrid::GridProbe>,
    baseline: Option<ItemBaseline>,
    publish: bool,
}

impl<'a, N: Copy + Debug + Eq + Hash> ContainerTree<'a, N> {
    pub(super) fn new(world: &'a mut LayoutWorld<N>, sizes: Option<&'a mut MeasuredSizes>) -> Self {
        Self {
            world,
            sizes,
            grid: None,
            baseline: None,
            publish: false,
        }
    }

    pub(super) fn layout_items(
        world: &'a mut LayoutWorld<N>,
        id: LayoutBoxId,
        inputs: LayoutInput,
        measure: bool,
        sizes: Option<&'a mut MeasuredSizes>,
    ) -> LayoutOutput {
        let grid = world.boxes[id].style.display().is_grid_container();
        let node = id.to_taffy();
        let baseline = if !inputs.parent_writing_mode.is_horizontal()
            && (measure || inputs.run_mode == RunMode::PerformLayout)
        {
            ItemBaseline::for_container(world, id)
        } else {
            None
        };
        if !measure && baseline.is_none() {
            return if grid {
                compute_grid_layout(world, node, inputs)
            } else {
                compute_flexbox_layout(world, node, inputs)
            };
        }
        let mut tree = Self {
            baseline,
            publish: !measure,
            ..Self::new(world, sizes)
        };
        let full = LayoutInput {
            run_mode: RunMode::PerformLayout,
            ..inputs
        };
        let mut output = if grid {
            compute_grid_layout(&mut tree, node, full)
        } else {
            compute_flexbox_layout(&mut tree, node, full)
        };
        if let Some(baseline) = tree.baseline
            && let (Some(x), Some(origin)) = (baseline.local, baseline.origin)
        {
            output.horizontal_baselines.first = Some(origin + x);
        }
        output
    }

    fn source(&self, node: NodeId) -> NodeId {
        self.grid.as_ref().map_or(node, |grid| grid.source(node))
    }

    pub(super) fn for_grid(
        world: &'a mut LayoutWorld<N>,
        grid: &'a mut subgrid::GridProbe,
    ) -> Self {
        Self {
            grid: Some(grid),
            ..Self::new(world, None)
        }
    }
}

pub(super) fn measure_block_subtree<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    root: LayoutBoxId,
    inputs: LayoutInput,
) -> MeasuredSizes {
    debug_assert_eq!(inputs.run_mode, RunMode::PerformLayout);
    let mut sizes = MeasuredSizes::new();
    compute_block_layout(
        &mut ContainerTree::new(world, Some(&mut sizes)),
        root.to_taffy(),
        inputs,
        None,
    );
    sizes
}

pub(super) enum MeasurementChildren<'a> {
    Boxes(ChildIter<'a>),
    Grid(std::ops::Range<usize>),
}

impl Iterator for MeasurementChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        match self {
            Self::Boxes(children) => children.next(),
            Self::Grid(indices) => indices.next().map(NodeId::from),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> TraversePartialTree for ContainerTree<'_, N> {
    type ChildIter<'a>
        = MeasurementChildren<'a>
    where
        Self: 'a;

    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        match &self.grid {
            Some(grid) => MeasurementChildren::Grid(grid.children()),
            None => MeasurementChildren::Boxes(self.world.child_ids(node_id)),
        }
    }

    fn child_count(&self, node_id: NodeId) -> usize {
        match &self.grid {
            Some(grid) => grid.children().len(),
            None => self.world.child_count(node_id),
        }
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        match &self.grid {
            Some(grid) => NodeId::from(grid.children().start + index),
            None => self.world.get_child_id(node_id, index),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutPartialTree for ContainerTree<'_, N> {
    type CoreContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type CustomIdent = Atom;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        match &self.grid {
            Some(grid) => grid.style(node_id),
            None => self.world.get_core_container_style(node_id),
        }
    }

    fn get_writing_mode(&self, node_id: NodeId) -> taffy::WritingMode {
        self.world.get_writing_mode(self.source(node_id))
    }

    fn get_parent_writing_mode(&self, node: NodeId) -> taffy::WritingMode {
        self.world.get_parent_writing_mode(self.source(node))
    }

    fn get_resolved_aspect_ratio(&self, node_id: NodeId) -> Option<taffy::ResolvedAspectRatio> {
        self.world.get_resolved_aspect_ratio(self.source(node_id))
    }

    fn resolve_calc_value(&self, value: *const (), basis: f32) -> f32 {
        self.world.resolve_calc_value(value, basis)
    }

    fn set_unrounded_layout(&mut self, node: NodeId, layout: &Layout) {
        if let Some(baseline) = &mut self.baseline
            && baseline.item == node
        {
            baseline.origin = Some(layout.location.x);
        }
        if self.publish {
            self.world.set_unrounded_layout(node, layout);
        } else if let Some(sizes) = &mut self.sizes {
            // Later placements replace the size from an earlier attempt.
            sizes.insert(LayoutBoxId::from_taffy(node), layout.size);
        }
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let node_id = self.source(node_id);
        let mut inputs = inputs;
        if let Some(grid) = &mut self.grid
            && !grid.prepare(node_id, &mut inputs)
        {
            return LayoutOutput::DEFAULT;
        }
        if !self.publish && self.world.should_hide(node_id, inputs) {
            return LayoutOutput::HIDDEN;
        }
        // The legacy Taffy size probes also use this callback. Check the
        // original mode before converting full requests to measurement mode.
        let full_layout = inputs.run_mode == RunMode::PerformLayout;
        let output = if self.publish {
            self.world.compute_child_layout(node_id, inputs)
        } else {
            let sizes = self.sizes.as_deref_mut().filter(|_| full_layout);
            self.world.with_baseline_measurement(full_layout, |world| {
                world.compute_child_layout_with_measurements(
                    node_id,
                    LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        ..inputs
                    },
                    sizes,
                )
            })
        };
        if full_layout
            && let Some(baseline) = &mut self.baseline
            && baseline.item == node_id
        {
            baseline.record(self.world, inputs, &output);
        }
        output
    }

    fn compute_child_size(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> taffy::IntrinsicSizeResult {
        let node_id = self.source(node_id);
        let mut inputs = inputs;
        if let Some(grid) = &mut self.grid
            && !grid.prepare(node_id, &mut inputs)
        {
            return LayoutOutput::DEFAULT.into_intrinsic_size_result();
        }
        self.world.compute_child_size(node_id, inputs)
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutBlockContainer for ContainerTree<'_, N> {
    type BlockContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.world.get_block_container_style(node_id)
    }

    fn get_block_child_style(&self, node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.world.get_block_child_style(node_id)
    }

    fn get_inherited_block_percentage_resolution_height(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<f32> {
        self.world
            .get_inherited_block_percentage_resolution_height(node_id, inputs)
    }

    fn block_alignment_includes_floats(&self, node_id: NodeId) -> bool {
        self.world.block_alignment_includes_floats(node_id)
    }

    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if self.world.should_hide(node_id, inputs) {
            return LayoutOutput::HIDDEN;
        }
        let full_layout = inputs.run_mode == RunMode::PerformLayout;
        let sizes = self.sizes.as_deref_mut().filter(|_| full_layout);
        self.world.with_baseline_measurement(full_layout, |world| {
            world.compute_block_child_layout_with_measurements(
                node_id,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    ..inputs
                },
                block_context,
                sizes,
            )
        })
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutFlexboxContainer for ContainerTree<'_, N> {
    type FlexboxContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.world.get_flexbox_container_style(node_id)
    }

    fn get_flexbox_child_style(&self, node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.world.get_flexbox_child_style(node_id)
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutGridContainer for ContainerTree<'_, N> {
    type GridContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_grid_child_style(&self, node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn set_detailed_grid_info(&mut self, node: NodeId, info: DetailedGridInfo<Atom>) {
        if self.publish {
            self.world.set_detailed_grid_info(node, info);
        } else if let Some(grid) = &mut self.grid {
            grid.details = Some(info);
        }
    }
}
