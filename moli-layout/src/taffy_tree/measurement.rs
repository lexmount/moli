//! Retain the complete numeric result of Taffy's algorithms during measurement.
//!
//! Their size-only shortcuts may omit baselines and content bounds. Run the
//! numeric algorithm through its final phase, keeping descendant callbacks in
//! measurement mode. Callers may collect numeric sizes without publishing
//! fragments or structural geometry.

use super::*;
use std::collections::HashMap;

mod cache;
pub(crate) use cache::CompleteMeasureCache;

pub(crate) type MeasuredSizes = HashMap<LayoutBoxId, Size<f32>>;

pub(super) struct FullMeasurementTree<'a, N: Copy + Debug + Eq + Hash> {
    world: &'a mut LayoutWorld<N>,
    sizes: Option<&'a mut MeasuredSizes>,
    grid: Option<&'a mut subgrid::GridProbe>,
}

impl<'a, N: Copy + Debug + Eq + Hash> FullMeasurementTree<'a, N> {
    pub(super) fn new(world: &'a mut LayoutWorld<N>, sizes: Option<&'a mut MeasuredSizes>) -> Self {
        Self {
            world,
            sizes,
            grid: None,
        }
    }

    fn source(&self, node: NodeId) -> NodeId {
        self.grid.as_ref().map_or(node, |grid| grid.source(node))
    }

    pub(super) fn for_grid(
        world: &'a mut LayoutWorld<N>,
        grid: &'a mut subgrid::GridProbe,
    ) -> Self {
        Self {
            world,
            sizes: None,
            grid: Some(grid),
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
        &mut FullMeasurementTree::new(world, Some(&mut sizes)),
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

impl<N: Copy + Debug + Eq + Hash> TraversePartialTree for FullMeasurementTree<'_, N> {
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

impl<N: Copy + Debug + Eq + Hash> LayoutPartialTree for FullMeasurementTree<'_, N> {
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
        if let Some(sizes) = &mut self.sizes {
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
        if self.world.should_hide(node_id, inputs) {
            return LayoutOutput::HIDDEN;
        }
        // The legacy Taffy size probes also use this callback. Check the
        // original mode before converting full requests to measurement mode.
        let full_layout = inputs.run_mode == RunMode::PerformLayout;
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

impl<N: Copy + Debug + Eq + Hash> LayoutBlockContainer for FullMeasurementTree<'_, N> {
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

impl<N: Copy + Debug + Eq + Hash> LayoutFlexboxContainer for FullMeasurementTree<'_, N> {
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

impl<N: Copy + Debug + Eq + Hash> LayoutGridContainer for FullMeasurementTree<'_, N> {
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

    fn set_detailed_grid_info(&mut self, _: NodeId, info: DetailedGridInfo<Atom>) {
        if let Some(grid) = &mut self.grid {
            grid.details = Some(info);
        }
    }
}
