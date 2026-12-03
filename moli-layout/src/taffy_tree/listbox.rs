use super::*;
use crate::{LayoutAnonymousReason, LayoutElementCategory, LayoutFormControlKind};
use taffy::{Baselines, CollapsibleMarginSet, RequestedAxis, geometry::LogicalSize};

impl<N> LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(super) fn compute_listbox_layout(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let size = if inputs.known_dimensions.width.is_some()
            && inputs.known_dimensions.height.is_some()
        {
            self.compute_replaced_size(id, inputs, ReplacedContext::form_control(Size::ZERO))
        } else {
            self.measure_listbox_size(id, inputs)
        };
        if inputs.run_mode != RunMode::PerformLayout {
            return LayoutOutput::from_sizes(size, size);
        }
        let mut output = compute_block_layout(
            self,
            id.to_taffy(),
            LayoutInput {
                known_dimensions: size.map(Some),
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                ..inputs
            },
            None,
        );
        // The parent sees a replaced control with a synthesized baseline and
        // no collapsing descendant margins. Everything inside its scrollport
        // uses the block layout result.
        output.size = size;
        output.baselines = Baselines::NONE;
        output.horizontal_baselines = Baselines::NONE;
        output.block_content_end = None;
        output.top_margin = CollapsibleMarginSet::ZERO;
        output.bottom_margin = CollapsibleMarginSet::ZERO;
        output.margins_can_collapse_through = false;
        output
    }

    fn measure_listbox_size(&mut self, id: LayoutBoxId, inputs: LayoutInput) -> Size<f32> {
        let control = &self.boxes[id];
        let writing_mode = control.style.writing_mode();
        let inline_axis = writing_mode.inline_axis();
        let block_axis = writing_mode.block_axis();
        let needs_both_axes =
            inputs.run_mode == RunMode::PerformLayout || control.resolved_aspect_ratio().is_some();
        // An intrinsic contribution only consumes its requested axis, unless
        // a preferred ratio can transfer a constraint from the other axis.
        let needs_measurement = |axis| {
            inputs.known_dimensions.get_abs(axis).is_none()
                && (needs_both_axes || inputs.axis.contains(axis))
        };
        let rows = control
            .element_semantics
            .as_ref()
            .and_then(|semantics| semantics.metadata.form_control.as_ref())
            .map_or(4, |data| data.select_rows());
        let font_size = control.style.font_size();
        let fallback_row = control.style.line_height().max(font_size);
        let minimum_inline_size = (font_size * 0.6).max(1.0) + 4.0;
        let contents = control.children.first().copied();
        let measure_rows = needs_measurement(block_axis);
        let inline_size = if needs_measurement(inline_axis)
            || (measure_rows && inputs.known_dimensions.get_abs(inline_axis).is_none())
        {
            contents
                .map_or(0.0, |contents| {
                    self.compute_child_size(
                        contents.to_taffy(),
                        LayoutInput {
                            run_mode: RunMode::ComputeSize,
                            sizing_purpose: SizingPurpose::IntrinsicContribution,
                            parent_writing_mode: writing_mode,
                            axis: RequestedAxis::from(inline_axis),
                            ..LayoutInput::HIDDEN
                        },
                    )
                    .size
                    .get_abs(inline_axis)
                })
                .max(minimum_inline_size)
        } else {
            0.0
        };
        let mut natural_size = LogicalSize {
            inline_size,
            block_size: if measure_rows {
                fallback_row * f32::from(rows)
            } else {
                0.0
            },
        };
        let context = ReplacedContext::form_control(writing_mode.to_physical(natural_size));
        let size = self.compute_replaced_size(id, inputs, context);
        if !measure_rows {
            return size;
        }

        // Resolve the inline size with the replaced control's constraints, then
        // probe the subtree with that size.
        // The layout algorithms supply each row's own containing block, even
        // inside groups or wrappers with their own padding or formatting.
        let probe_inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            known_dimensions: writing_mode.to_physical(LogicalSize {
                inline_size: Some(size.get_abs(inline_axis)),
                block_size: None,
            }),
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            ..inputs
        };
        let row_size = measurement::measure_block_subtree(self, id, probe_inputs)
            .into_iter()
            .filter_map(|(id, size)| {
                let child = &self.boxes[id];
                let is_option = child.element_semantics.as_ref().is_some_and(|semantics| {
                    semantics.category
                        == LayoutElementCategory::FormControl(LayoutFormControlKind::Option)
                });
                ((is_option
                    || child.anonymous_reason == Some(LayoutAnonymousReason::OptgroupLabel))
                    && !child.style.is_out_of_flow())
                .then(|| size.get_abs(block_axis))
            })
            .reduce(f32::max);
        let Some(row_size) = row_size else {
            return size;
        };
        natural_size.block_size = row_size * f32::from(rows);
        let context = ReplacedContext::form_control(writing_mode.to_physical(natural_size));
        self.compute_replaced_size(id, inputs, context)
    }
}
