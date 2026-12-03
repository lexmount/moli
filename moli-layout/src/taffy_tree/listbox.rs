use super::*;
use crate::{LayoutAnonymousReason, LayoutElementCategory, LayoutFormControlKind};
use taffy::{RequestedAxis, geometry::LogicalSize};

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
        let mut output = LayoutOutput::from_sizes(size, size);
        if inputs.run_mode == RunMode::PerformLayout {
            // The parent sizes <select> as a replaced control. Inside that
            // border box, a block formatting context lays out its scrollable
            // contents during the same numeric pass as the surrounding tree.
            let contents = compute_block_layout(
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
            output.scrollable_overflow_rect = contents.scrollable_overflow_rect;
            output.oof_candidates = contents.oof_candidates;
            output.oof_positioning_area = contents.oof_positioning_area;
        }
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
        let Some(row_size) = self.measure_listbox_rows(id, probe_inputs, block_axis) else {
            return size;
        };
        natural_size.block_size = row_size * f32::from(rows);
        let context = ReplacedContext::form_control(writing_mode.to_physical(natural_size));
        self.compute_replaced_size(id, inputs, context)
    }

    fn measure_listbox_rows(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        block_axis: AbsoluteAxis,
    ) -> Option<f32> {
        let outer_rows = self.measured_listbox_rows.replace(Default::default());
        // Cached complete measurements contain a box's size, but do not
        // replay the measurement writes of its descendants.
        let outer_measurements = self.complete_measurements.take();
        compute_block_layout(&mut FullMeasurementTree(self), id.to_taffy(), inputs, None);
        self.complete_measurements = outer_measurements;
        std::mem::replace(&mut self.measured_listbox_rows, outer_rows)
            .expect("listbox row measurement scope")
            .into_values()
            .map(|size| size.get_abs(block_axis))
            .reduce(f32::max)
    }

    pub(super) fn record_measured_listbox_row(&mut self, node: NodeId, size: Size<f32>) {
        let Some(rows) = &mut self.measured_listbox_rows else {
            return;
        };
        let id = LayoutBoxId::from_taffy(node);
        let child = &self.boxes[id];
        let is_option = child.element_semantics.as_ref().is_some_and(|semantics| {
            semantics.category == LayoutElementCategory::FormControl(LayoutFormControlKind::Option)
        });
        if (is_option || child.anonymous_reason == Some(LayoutAnonymousReason::OptgroupLabel))
            && !child.style.is_out_of_flow()
        {
            rows.insert(id, size);
        }
    }
}
