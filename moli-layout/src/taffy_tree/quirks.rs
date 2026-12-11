use std::{fmt::Debug, hash::Hash};

use style::context::QuirksMode;
use taffy::{CoreStyle, LayoutInput, LayoutPartialTree, NodeId, ResolveOrZero};

use crate::{
    LayoutBoxId, LayoutBoxKind, LayoutDisplay, LayoutWorld, style::resolve_stylo_calc_value,
};

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    pub(super) fn quirks_percentage_height_for_children(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<f32> {
        if self.quirks_mode != QuirksMode::Quirks
            || !inputs.parent_writing_mode.is_horizontal()
            || self.is_viewport_taffy_node(node_id)
        {
            return None;
        }
        let parent_height = inputs.parent_size.height?;
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        let style = self.get_core_container_style(node_id);
        // A cell's in-flow block children keep the table-cell constraint.
        // Atomic inline and float layout carry the cell's percentage basis
        // into their own formatting contexts.
        let is_table_cell_block_child = layout_box.inline_context_owner.is_none()
            && !layout_box.style.is_floated()
            && layout_box.parent.is_some_and(|parent| {
                matches!(
                    self.boxes[parent].kind,
                    LayoutBoxKind::TableCell | LayoutBoxKind::AnonymousTableCell
                )
            });
        if !layout_box.style.uses_horizontal_writing_mode()
            || !style.size().height.is_auto()
            || style.position().is_out_of_flow()
            || layout_box.is_replaced()
            || is_table_cell_block_child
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
        if html_root && (id == self.root || viewport_body) {
            let inline_size = inputs.parent_size.width;
            let padding = style
                .padding()
                .resolve_or_zero(inline_size, resolve_stylo_calc_value);
            let border = style
                .border()
                .resolve_or_zero(inline_size, resolve_stylo_calc_value);
            let margin = style
                .margin()
                .resolve_or_zero(inline_size, resolve_stylo_calc_value);
            let edges = padding + border + margin + self.get_scrollbar_insets(node_id);
            Some((parent_height - edges.vertical_axis_sum()).max(0.0))
        } else {
            Some(parent_height)
        }
    }
}
