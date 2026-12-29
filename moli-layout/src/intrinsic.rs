//! Intrinsic sizing adapters for CSS roles that Taffy's numeric style does not retain.
//!
//! Taffy sees an `inline-block` as a `flow-root`; the inline outer display is
//! deliberately owned by Moli's box tree. Consequently the parent IFC
//! must select fit-content sizing before it asks Taffy to perform the child's
//! final inner formatting-context layout.

use std::{fmt::Debug, hash::Hash};
use taffy::CoreStyle;

use style::{Atom, values::computed::ContainIntrinsicSize};
use taffy::{
    AvailableSpace, Layout, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    LeafLayoutContext, MaybeResolve, NodeId, RequestedAxis, ResolvedAspectRatio, RunMode, Size,
    SizingMode, SizingPurpose, TraversePartialTree, WritingMode, compute_grid_layout,
    compute_leaf_layout_with_context,
};

use crate::{
    LayoutBoxId, LayoutDisplay, LayoutWorld, style::resolve_stylo_calc_value,
    taffy_tree::MeasuredSizes,
};

impl<N> LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    /// Measure a container without its children. Explicit intrinsic sizes
    /// replace the content contribution, while an empty grid still has tracks.
    pub(crate) fn measure_size_contained_box(
        &self,
        child: LayoutBoxId,
        inputs: LayoutInput,
        axes: Size<bool>,
    ) -> LayoutOutput {
        debug_assert_eq!(inputs.run_mode, RunMode::ComputeSize);
        let layout_box = &self.boxes[child];
        let style = &layout_box.style;
        let computed = style
            .stylo_computed_values()
            .expect("size-contained boxes have computed style");
        let fallback = Size {
            width: computed.clone_contain_intrinsic_width(),
            height: computed.clone_contain_intrinsic_height(),
        }
        .zip_map(
            style.numeric.remembered_size(),
            |size, remembered| match size {
                ContainIntrinsicSize::None => None,
                ContainIntrinsicSize::Length(length) => Some(length.0.px()),
                ContainIntrinsicSize::AutoLength(length) => remembered.or(Some(length.0.px())),
                ContainIntrinsicSize::AutoNone => remembered,
            },
        )
        .zip_map(axes, |size, contained| size.filter(|_| contained));
        let context = LeafLayoutContext::new(
            style.writing_mode(),
            layout_box.resolved_aspect_ratio(),
            taffy::Rect::ZERO,
        );
        let measure_leaf = || {
            compute_leaf_layout_with_context(
                inputs,
                &style.numeric(),
                context,
                resolve_stylo_calc_value,
                |_, _| fallback.map(|size| size.unwrap_or(0.0)),
            )
        };
        if !style.display().is_grid_container() {
            return measure_leaf();
        }

        // Resolve contain-intrinsic-size to a border-box size on each
        // overridden axis before asking grid to measure its own tracks.
        let mut grid_inputs = inputs;
        if fallback.width.is_some() || fallback.height.is_some() {
            grid_inputs.known_dimensions = inputs
                .known_dimensions
                .or(fallback.zip_map(measure_leaf().size, |fallback, size| fallback.map(|_| size)));
        }
        compute_grid_layout(&mut EmptyGrid(self), child.to_taffy(), grid_inputs)
    }

    /// Fix the container's content-dependent axes before laying out its real
    /// children. The parent's constraints and definite authored sizes retain
    /// their normal sizing and percentage-resolution behavior.
    pub(crate) fn resolve_size_contained_layout(
        &self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        axes: Size<bool>,
    ) -> LayoutInput {
        let layout_box = &self.boxes[id];
        let specified = if inputs.sizing_mode == SizingMode::InherentSize {
            layout_box
                .style
                .numeric()
                .size()
                .maybe_resolve(inputs.parent_size, resolve_stylo_calc_value)
        } else {
            Size::NONE
        };
        let unresolved = axes.zip_map(inputs.known_dimensions.or(specified), |contained, size| {
            contained && size.is_none()
        });
        if !unresolved.width && !unresolved.height {
            return inputs;
        }
        let measured = self.measure_size_contained_box(
            id,
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: if unresolved.height {
                    RequestedAxis::Both
                } else {
                    RequestedAxis::Horizontal
                },
                ..inputs
            },
            axes,
        );
        let definite = inputs
            .known_dimensions
            .zip_map(inputs.known_dimensions_are_definite, |size, definite| {
                size.filter(|_| definite)
            })
            .or(specified);
        let has_ratio = inputs.sizing_mode == SizingMode::InherentSize
            && layout_box.resolved_aspect_ratio().is_some();
        LayoutInput {
            known_dimensions: inputs
                .known_dimensions
                .or(unresolved
                    .zip_map(measured.size, |unresolved, size| unresolved.then_some(size))),
            // A size derived from empty contents is still an intrinsic size.
            // A definite opposite axis can transfer through aspect-ratio.
            known_dimensions_are_definite: Size {
                width: if unresolved.width {
                    has_ratio && definite.height.is_some()
                } else {
                    inputs.known_dimensions_are_definite.width
                },
                height: if unresolved.height {
                    has_ratio && definite.width.is_some()
                } else {
                    inputs.known_dimensions_are_definite.height
                },
            },
            ..inputs
        }
    }

    /// Measure min/max-content on the child's inline axis. The orthogonal
    /// axis keeps its original constraint for both probes.
    fn fit_atomic_inline_size(
        &mut self,
        child: LayoutBoxId,
        inputs: LayoutInput,
        available: f32,
    ) -> f32 {
        let mode = self.boxes[child].style.writing_mode();
        let axis = mode.inline_axis();
        let mut measure = |limit| {
            let mut space = mode.to_logical(inputs.available_space);
            space.inline_size = limit;
            self.compute_child_size(
                child.to_taffy(),
                LayoutInput {
                    available_space: mode.to_physical(space),
                    run_mode: RunMode::ComputeSize,
                    sizing_purpose: SizingPurpose::IntrinsicContribution,
                    axis: RequestedAxis::from(axis),
                    ..inputs
                },
            )
            .size
            .get_abs(axis)
        };
        let min = measure(AvailableSpace::MinContent);
        let max = measure(AvailableSpace::MaxContent);
        available.max(0.0).max(min).min(max)
    }

    /// Lay out one atomic inline-level box.
    ///
    /// An inline-block with automatic inline size uses fit-content:
    /// `min(max(min-content, available), max-content)`. A single Taffy call
    /// with definite available space cannot express that contract for an
    /// inline-block containing block-level children: the auto-width child
    /// block legitimately stretches and makes the outer contribution equal to
    /// the whole line. Measure both intrinsic constraints first, then perform
    /// the final child layout with the selected border-box inline size.
    pub(crate) fn compute_atomic_inline_layout(
        &mut self,
        child: LayoutBoxId,
        mut inputs: LayoutInput,
        margins: taffy::Rect<f32>,
        needs_baseline: bool,
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        let layout_box = &self.boxes[child];
        let mode = layout_box.style.writing_mode();
        let axis = mode.inline_axis();
        let preferred = layout_box.style.numeric().size().get_abs(axis);
        let is_replaced = layout_box.is_replaced();
        let resolves_ratio_block_size = !is_replaced
            && layout_box.style.display() == LayoutDisplay::InlineBlock
            && mode.is_horizontal();
        let uses_fit_content = !is_replaced
            && (preferred.is_auto() || preferred.is_fit_content())
            && matches!(
                layout_box.style.display(),
                LayoutDisplay::InlineBlock
                    | LayoutDisplay::InlineFlex
                    | LayoutDisplay::InlineGrid
                    | LayoutDisplay::InlineListItem
                    | LayoutDisplay::InlineTable
            );
        let mut space = mode.to_logical(inputs.available_space);
        if uses_fit_content && let AvailableSpace::Definite(available) = space.inline_size {
            let mut known = mode.to_logical(inputs.known_dimensions);
            known.inline_size = Some(self.fit_atomic_inline_size(
                child,
                inputs,
                available - margins.grid_axis_sum(axis),
            ));
            inputs.known_dimensions = mode.to_physical(known);
        } else if !is_replaced && inputs.sizing_mode == SizingMode::InherentSize {
            // The IFC owns intrinsic keywords just as a block parent does.
            // A definite line length must not turn min-content into fit-content.
            space.inline_size = if preferred.is_min_content() {
                AvailableSpace::MinContent
            } else if preferred.is_max_content() {
                AvailableSpace::MaxContent
            } else {
                space.inline_size
            };
            inputs.available_space = mode.to_physical(space);
        }

        if resolves_ratio_block_size {
            inputs = taffy::compute::resolve_ratio_block_inputs(self, child.to_taffy(), inputs);
        }

        // A size-only result can omit the baseline. The containing line needs
        // it to measure the box's ascent and descent on the block axis.
        if needs_baseline
            && !is_replaced
            && inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != RequestedAxis::from(inputs.parent_writing_mode.inline_axis())
        {
            self.measure_complete_layout(child.to_taffy(), inputs, measured_sizes)
        } else {
            self.compute_child_layout_with_measurements(child.to_taffy(), inputs, measured_sizes)
        }
    }
}

/// A read-only view for the size-only grid algorithm. Its style retains the
/// explicit template and gutters, and its empty child list contributes no tracks.
struct EmptyGrid<'a, N: Copy + Debug + Eq + Hash>(&'a LayoutWorld<N>);

impl<N: Copy + Debug + Eq + Hash> TraversePartialTree for EmptyGrid<'_, N> {
    type ChildIter<'a>
        = std::iter::Empty<NodeId>
    where
        Self: 'a;

    fn child_ids(&self, _: NodeId) -> Self::ChildIter<'_> {
        std::iter::empty()
    }

    fn child_count(&self, _: NodeId) -> usize {
        0
    }

    fn get_child_id(&self, _: NodeId, _: usize) -> NodeId {
        unreachable!("an empty grid has no items")
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutPartialTree for EmptyGrid<'_, N> {
    type CoreContainerStyle<'a>
        = crate::style::LayoutStyleView<'a>
    where
        Self: 'a;
    type CustomIdent = Atom;

    fn get_core_container_style(&self, node: NodeId) -> Self::CoreContainerStyle<'_> {
        self.0.get_core_container_style(node)
    }

    fn get_writing_mode(&self, node: NodeId) -> WritingMode {
        self.0.get_writing_mode(node)
    }

    fn get_resolved_aspect_ratio(&self, node: NodeId) -> Option<ResolvedAspectRatio> {
        self.0.get_resolved_aspect_ratio(node)
    }

    fn resolve_calc_value(&self, value: *const (), basis: f32) -> f32 {
        resolve_stylo_calc_value(value, basis)
    }

    fn set_unrounded_layout(&mut self, _: NodeId, _: &Layout) {
        unreachable!("size-only measurement does not publish geometry")
    }

    fn compute_child_layout(&mut self, _: NodeId, _: LayoutInput) -> LayoutOutput {
        unreachable!("an empty grid has no items")
    }
}

impl<N: Copy + Debug + Eq + Hash> LayoutGridContainer for EmptyGrid<'_, N> {
    type GridContainerStyle<'a>
        = crate::style::LayoutStyleView<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = crate::style::LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node: NodeId) -> Self::GridContainerStyle<'_> {
        self.0.get_grid_container_style(node)
    }

    fn get_grid_child_style(&self, _: NodeId) -> Self::GridItemStyle<'_> {
        unreachable!("an empty grid has no items")
    }
}
