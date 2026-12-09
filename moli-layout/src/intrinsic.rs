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
    AvailableSpace, BoxSizing, Layout, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, LeafLayoutContext, LengthPercentageAuto, MaybeMath, MaybeResolve, NodeId,
    RequestedAxis, ResolveOrZero, ResolvedAspectRatio, RunMode, Size, SizingMode, SizingPurpose,
    TraversePartialTree, WritingMode, compute_grid_layout, compute_leaf_layout_with_context,
};

use crate::{
    DocumentLayoutServices, LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutDisplay,
    LayoutElementCategory, LayoutError, LayoutNamespace, LayoutSize, LayoutSource,
    LayoutStyleResolver, LayoutWorld, RetainedLayoutWorld, build_layout_world,
    style::resolve_stylo_calc_value, taffy_tree::MeasuredSizes,
};

impl<N: Copy + Debug + Eq + Hash> RetainedLayoutWorld<N> {
    /// Obtain the border-box size of a plain text box whose insets leave enough
    /// room for its max-content width even in a zero-width containing block.
    ///
    /// The caller has verified that only this box's inline styles are dirty.
    /// Its static position comes from the published layout. The normal
    /// document pass will publish geometry for the rest of the page.
    pub fn measure_positioned_text_offset_size(
        &self,
        source: &impl LayoutSource<NodeId = N>,
        styles: &mut impl LayoutStyleResolver<N>,
        services: &mut DocumentLayoutServices,
    ) -> Result<Option<LayoutSize>, LayoutError> {
        let Some(id) = self.world.source_box(source.root()) else {
            return Ok(None);
        };
        let old = &self.world.boxes[id];
        let Some(left) = positioned_text_left(&self.world, old) else {
            return Ok(None);
        };
        if old.layout_parent.is_some()
            || self.world.is_viewport_defining_body(id)
            || !self.world.viewport_layout.children.contains(&id)
            || old.inline_context_owner.is_some()
            || self.world.boxes[self.world.root].style.direction()
                != crate::style::InlineDirection::Ltr
            || !old.parent.is_some_and(|parent| {
                super::taffy_tree::original_parent_uses_block_layout(&self.world, parent)
                    && self.world.boxes[parent]
                        .style
                        .uses_horizontal_writing_mode()
            })
            || old.unrounded_layout.size.width >= -left
        {
            return Ok(None);
        }

        let mut world = build_layout_world(source, styles)?;
        let root = world.root;
        if positioned_text_left(&world, &world.boxes[root]) != Some(left) {
            return Ok(None);
        }
        world.environment = self.world.environment;
        world.boxes[root].prepare_element_overflow();
        crate::inline::prepare_inline_contexts(&mut world, services);
        let prepared = crate::taffy_tree::prepare_world_layout(&mut world, self.viewport, false)?;
        crate::taffy_tree::compute_full_numeric_layout(&mut world, self.viewport, &prepared);

        let layout = &mut world.boxes[root].unrounded_layout;
        if !layout.size.width.is_finite()
            || !layout.size.height.is_finite()
            || layout.size.width >= -left
        {
            return Ok(None);
        }
        // The text stays left of the initial containing block and therefore
        // does not change the outside layout. Keep the published static
        // position for the same cumulative edge rounding as a document pass.
        layout.location = old.unrounded_layout.location;
        taffy::round_layout_with_origin(
            &mut world,
            root.to_taffy(),
            self.world.viewport_layout.unrounded_layout.location,
            crate::LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
        );
        let size = world.boxes[root].final_layout.size;
        Ok(Some(LayoutSize::new(size.width, size.height)))
    }
}

fn positioned_text_left<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    item: &LayoutBox<N>,
) -> Option<f32> {
    use taffy::{ExpandedLengthPercentageAuto, OofItemStyle};

    let style = &item.style;
    let numeric = style.numeric();
    let inset = numeric.inset();
    let ExpandedLengthPercentageAuto::Length(left) = inset.left.expand() else {
        return None;
    };
    (left.is_finite()
        && left < 0.0
        && item.kind == LayoutBoxKind::PrincipalBlock
        && item.element_semantics().is_some_and(|element| {
            element.namespace == LayoutNamespace::Html
                && element.category == LayoutElementCategory::Generic
                && element.replaced.is_none()
        })
        && style.is_absolute_positioned()
        && style.uses_horizontal_writing_mode()
        && style.effective_zoom() == 1.0
        && style.overflow_is_visible_along_both_axes()
        && !style.has_deferred_intrinsic_sizing()
        && numeric.aspect_ratio().is_none()
        && item.size_query_axes().is_none()
        && numeric.contain() == taffy::Contain::NONE
        && numeric.align_self().is_none()
        && numeric.justify_self().is_none()
        && inset.right.is_auto()
        && inset.top.is_auto()
        && inset.bottom.is_auto()
        && numeric.size() == Size::auto()
        && numeric.min_size() == Size::auto()
        && numeric.max_size() == Size::auto()
        && numeric.padding() == taffy::Rect::zero()
        && numeric.border() == taffy::Rect::zero()
        && numeric.margin() == taffy::Rect::zero()
        && !item.children.is_empty()
        && item
            .children
            .iter()
            .all(|&child| world.boxes[child].kind == LayoutBoxKind::Text))
    .then_some(left)
}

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
            .expect("size query containers have computed style");
        let fallback = Size {
            width: computed.clone_contain_intrinsic_width(),
            height: computed.clone_contain_intrinsic_height(),
        }
        .zip_map(axes, |size, contained| match size {
            ContainIntrinsicSize::Length(length) | ContainIntrinsicSize::AutoLength(length)
                if contained =>
            {
                Some(length.0.px())
            }
            _ => None,
        });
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

    /// Measure the border-box width selected by CSS fit-content sizing.
    ///
    /// Taffy's block and flex absolute-layout paths use the same two intrinsic
    /// measurements internally. Moli also needs the operation at the
    /// IFC seam, where an out-of-flow placeholder is owned by Parley and the
    /// positioned box cannot remain a normal child of Taffy's numeric tree.
    pub(crate) fn measure_fit_content_width(
        &mut self,
        child: LayoutBoxId,
        inputs: LayoutInput,
        available_width: f32,
    ) -> f32 {
        let intrinsic_input = |width| LayoutInput {
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            available_space: Size {
                width,
                height: inputs.available_space.height,
            },
            run_mode: RunMode::ComputeSize,
            sizing_purpose: SizingPurpose::IntrinsicContribution,
            axis: RequestedAxis::Horizontal,
            ..inputs
        };
        let min_content = self
            .compute_child_size(
                child.to_taffy(),
                intrinsic_input(AvailableSpace::MinContent),
            )
            .size
            .width;
        let max_content = self
            .compute_child_size(
                child.to_taffy(),
                intrinsic_input(AvailableSpace::MaxContent),
            )
            .size
            .width;

        available_width.max(0.0).max(min_content).min(max_content)
    }

    /// Lay out one non-replaced atomic inline-level box.
    ///
    /// CSS 2.2 §10.3.9 defines an auto-width inline-block as fit-content:
    /// `min(max(min-content, available), max-content)`. A single Taffy call
    /// with definite available space cannot express that contract for an
    /// inline-block containing block-level children: the auto-width child
    /// block legitimately stretches and makes the outer contribution equal to
    /// the whole line. Measure both intrinsic constraints first, then perform
    /// the final child layout with the selected border-box width.
    pub(crate) fn compute_atomic_inline_layout(
        &mut self,
        child: LayoutBoxId,
        mut inputs: LayoutInput,
        horizontal_margin: f32,
        needs_baseline: bool,
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        let layout_box = &self.boxes[child];
        let preferred_width = layout_box.style.numeric().size().width;
        let is_replaced = layout_box.is_replaced();
        let uses_fit_content = !is_replaced
            && (preferred_width.is_auto() || preferred_width.is_fit_content())
            && matches!(
                layout_box.style.display(),
                LayoutDisplay::InlineBlock
                    | LayoutDisplay::InlineFlex
                    | LayoutDisplay::InlineGrid
                    | LayoutDisplay::InlineListItem
                    | LayoutDisplay::InlineTable
            );
        if uses_fit_content
            && let AvailableSpace::Definite(available_width) = inputs.available_space.width
        {
            let intrinsic_inputs = LayoutInput {
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                ..inputs
            };
            let fit_content = self.measure_fit_content_width(
                child,
                intrinsic_inputs,
                available_width - horizontal_margin,
            );
            inputs.known_dimensions.width = Some(fit_content);
            inputs.known_dimensions_are_definite.width = true;
            inputs.known_dimensions_are_definite.height |= inputs.known_dimensions.height.is_none();
        } else if !uses_fit_content
            && !is_replaced
            && inputs.sizing_mode == SizingMode::InherentSize
            && inputs.known_dimensions.width.is_none()
        {
            // The IFC owns an atomic inline's preferred intrinsic width just
            // as Taffy's block parent owns its children's sizing keywords.
            // A definite line width must not turn min-content into fit-content.
            inputs.available_space.width = if preferred_width.is_min_content() {
                AvailableSpace::MinContent
            } else if preferred_width.is_max_content() {
                AvailableSpace::MaxContent
            } else {
                inputs.available_space.width
            };
        }

        // Apply the automatic content minimum only for this layout pass.
        // Restore the numeric snapshot after either the baseline or size path.
        let previous_numeric = self
            .atomic_ratio_content_minimum(child, inputs)
            .map(|minimum| {
                let numeric = &mut self.boxes[child].style.numeric;
                let previous = numeric.clone();
                let mut min_size = numeric.view().min_size();
                min_size.height = minimum;
                numeric.set_min_size(min_size);
                previous
            });

        // A size-only result can omit the baseline. The containing line needs
        // it to measure the box's ascent and descent on the block axis.
        let output = if needs_baseline
            && !is_replaced
            && inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != RequestedAxis::from(inputs.parent_writing_mode.inline_axis())
        {
            self.measure_complete_layout(child.to_taffy(), inputs, measured_sizes)
        } else {
            self.compute_child_layout_with_measurements(child.to_taffy(), inputs, measured_sizes)
        };
        if let Some(previous) = previous_numeric {
            self.boxes[child].style.numeric = previous;
        }
        output
    }

    /// CSS Sizing 4 §4.3: a non-replaced, non-scrolling atomic flow box with
    /// an automatic ratio-dependent height cannot shrink below its content.
    fn atomic_ratio_content_minimum(
        &mut self,
        child: LayoutBoxId,
        inputs: LayoutInput,
    ) -> Option<LengthPercentageAuto> {
        let layout_box = &self.boxes[child];
        let style = layout_box.style.numeric();
        if layout_box.is_replaced()
            || layout_box.style.display() != LayoutDisplay::InlineBlock
            || layout_box.style.writing_mode() != WritingMode::HorizontalTb
            || layout_box.resolved_aspect_ratio().is_none()
            || !style.size().height.is_auto()
            || !style.min_size().height.is_auto()
            || style.overflow().y.is_scroll_container()
            || inputs.known_dimensions.height.is_some()
            || inputs.sizing_mode != SizingMode::InherentSize
            || inputs.axis == RequestedAxis::Horizontal
        {
            return None;
        }
        let padding_border = (style
            .padding()
            .resolve_or_zero(inputs.parent_size.width, resolve_stylo_calc_value)
            + style
                .border()
                .resolve_or_zero(inputs.parent_size.width, resolve_stylo_calc_value))
        .sum_axes();
        let adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            padding_border
        } else {
            Size::ZERO
        };
        let width = inputs.known_dimensions.width.or_else(|| {
            style
                .size()
                .width
                .maybe_resolve(inputs.parent_size.width, resolve_stylo_calc_value)
                .maybe_add(adjustment.width)
                .maybe_clamp(
                    style
                        .min_size()
                        .width
                        .maybe_resolve(inputs.parent_size.width, resolve_stylo_calc_value)
                        .maybe_add(adjustment.width),
                    style
                        .max_size()
                        .width
                        .maybe_resolve(inputs.parent_size.width, resolve_stylo_calc_value)
                        .maybe_add(adjustment.width),
                )
        })?;
        let maximum = style
            .max_size()
            .height
            .maybe_resolve(inputs.parent_size.height, resolve_stylo_calc_value)
            .maybe_add(adjustment.height);
        let measured = self.compute_child_layout(
            child.to_taffy(),
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::ContentSize,
                known_dimensions: Size {
                    width: Some(width),
                    height: None,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(width),
                    height: AvailableSpace::MaxContent,
                },
                ..inputs
            },
        );
        Some(LengthPercentageAuto::length(
            (measured.size.height.maybe_min(maximum) - adjustment.height).max(0.0),
        ))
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
