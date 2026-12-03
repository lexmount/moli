use super::*;
use crate::{LayoutAnonymousReason, LayoutElementCategory, LayoutFormControlKind};
use taffy::{RequestedAxis, WritingMode, geometry::LogicalSize};

impl<N> LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(super) fn compute_listbox_layout(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let natural_size = if inputs.known_dimensions.width.is_some()
            && inputs.known_dimensions.height.is_some()
        {
            Size::ZERO
        } else {
            self.measure_listbox(id, inputs)
        };
        let size =
            self.compute_replaced_size(id, inputs, ReplacedContext::form_control(natural_size));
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
        }
        output
    }

    fn measure_listbox(&mut self, id: LayoutBoxId, inputs: LayoutInput) -> Size<f32> {
        let control = &self.boxes[id];
        let writing_mode = control.style.writing_mode();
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
        let inline_size = if needs_measurement(writing_mode.inline_axis()) {
            contents
                .map_or(0.0, |contents| {
                    self.measure_listbox_child(contents, writing_mode, writing_mode.inline_axis())
                })
                .max(minimum_inline_size)
        } else {
            0.0
        };
        let block_size = if needs_measurement(writing_mode.block_axis()) {
            contents
                .and_then(|contents| self.measure_listbox_rows(contents, writing_mode))
                .unwrap_or(fallback_row)
                * f32::from(rows)
        } else {
            0.0
        };
        let size = LogicalSize {
            inline_size,
            block_size,
        };
        writing_mode.to_physical(size) + self.get_scrollbar_insets(id.to_taffy()).sum_axes()
    }

    fn measure_listbox_rows(
        &mut self,
        parent: LayoutBoxId,
        writing_mode: WritingMode,
    ) -> Option<f32> {
        let parent_writing_mode = self.boxes[parent].style.writing_mode();
        (0..self.boxes[parent].layout_children.len())
            .filter_map(|index| {
                let id = self.boxes[parent].layout_children[index];
                let child = &self.boxes[id];
                if child.style.is_out_of_flow() {
                    return None;
                }
                let is_option = child.element_semantics.as_ref().is_some_and(|semantics| {
                    semantics.category
                        == LayoutElementCategory::FormControl(LayoutFormControlKind::Option)
                });
                if is_option || child.anonymous_reason == Some(LayoutAnonymousReason::OptgroupLabel)
                {
                    Some(self.measure_listbox_child(
                        id,
                        parent_writing_mode,
                        writing_mode.block_axis(),
                    ))
                } else {
                    self.measure_listbox_rows(id, writing_mode)
                }
            })
            .reduce(f32::max)
    }

    fn measure_listbox_child(
        &mut self,
        id: LayoutBoxId,
        parent_writing_mode: WritingMode,
        axis: AbsoluteAxis,
    ) -> f32 {
        self.compute_child_size(
            id.to_taffy(),
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_purpose: SizingPurpose::IntrinsicContribution,
                axis: RequestedAxis::from(axis),
                parent_writing_mode,
                ..LayoutInput::HIDDEN
            },
        )
        .size
        .get_abs(axis)
    }
}
