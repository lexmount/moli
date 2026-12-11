use std::{fmt::Debug, hash::Hash};

use style::context::QuirksMode;
use taffy::{CoreStyle, LayoutInput, LayoutPartialTree, NodeId, ResolveOrZero};

use crate::{LayoutBoxId, LayoutDisplay, LayoutWorld, style::resolve_stylo_calc_value};

#[derive(Clone, Copy, Debug)]
pub(crate) struct QuirksPercentageHeight {
    pub(crate) owner: NodeId,
    pub(crate) border_box: f32,
    pub(crate) content_box: f32,
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    pub(super) fn quirks_percentage_height_for_children(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<QuirksPercentageHeight> {
        if self.quirks_mode != QuirksMode::Quirks || !inputs.parent_writing_mode.is_horizontal() {
            return None;
        }
        let parent_height = inputs.parent_size.height?;
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        let style = self.get_core_container_style(node_id);
        if !layout_box.style.uses_horizontal_writing_mode()
            || !style.size().height.is_auto()
            || style.position().is_out_of_flow()
            || layout_box.is_replaced()
            || !matches!(
                layout_box.style.display(),
                LayoutDisplay::Block
                    | LayoutDisplay::FlowRoot
                    | LayoutDisplay::InlineBlock
                    | LayoutDisplay::BlockListItem
            )
        {
            return None;
        }

        let inline_size = inputs.parent_size.width;
        let padding = style
            .padding()
            .resolve_or_zero(inline_size, resolve_stylo_calc_value);
        let border = style
            .border()
            .resolve_or_zero(inline_size, resolve_stylo_calc_value);
        let insets = (padding + border + self.get_scrollbar_insets(node_id)).vertical_axis_sum();
        let html_root = self.root_is_document_element
            && self.boxes[self.root]
                .element_semantics
                .as_ref()
                .is_some_and(|element| element.is_html_element("html"));
        let viewport_body = layout_box.structural_parent == Some(self.root)
            && layout_box
                .element_semantics
                .as_ref()
                .is_some_and(|element| element.is_html_element("body"))
            && !layout_box.style.display().is_inline_level()
            && !layout_box.style.is_floated();
        // Auto-height flow boxes pass on the ancestor's percentage basis.
        // The viewport-filling HTML and body boxes reserve their own edges.
        let content_box = if html_root && (id == self.root || viewport_body) {
            let margin = style
                .margin()
                .resolve_or_zero(inline_size, resolve_stylo_calc_value);
            (parent_height - margin.vertical_axis_sum() - insets).max(0.0)
        } else {
            parent_height
        };
        Some(QuirksPercentageHeight {
            owner: node_id,
            border_box: content_box + insets,
            content_box,
        })
    }
}
