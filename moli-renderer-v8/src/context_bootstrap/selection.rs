use super::*;

mod composed;
mod dispatch;
mod editing;
mod editing_caret;
mod focus;
mod text;
mod values;

pub(super) const SELECTION_WRAPPER_INTERNAL_FIELD_COUNT: usize = 2;

pub(super) use composed::selection_composed_boundary_order;
pub(super) use dispatch::{boundary_order, selection_dispatch_change};
pub(crate) use editing::{
    DeletionScope, EditingAlignment, EditingAlignmentState, EditingInlineProperty,
    EditingInlineStyle, EditingInlineStyleOverrides, EditingInlineStyleState,
    EditingInlineValueState, EditingListKind, EditingListState, FormatBlockState, TextInsertion,
    align_editable_selection, delete_editable_selection, editable_selection_alignment_state,
    editable_selection_format_block_state, editable_selection_inline_style_state,
    editable_selection_inline_value_state, editable_selection_list_state,
    format_block_host_allows_children, format_editable_selection, indent_editable_selection,
    link_editable_selection, remove_editable_selection_formatting,
    replace_editable_selection_fragment, replace_editable_selection_horizontal_rule,
    replace_editable_selection_line_break, replace_editable_selection_paragraph,
    replace_editable_selection_text, replace_editable_selection_with_image,
    restore_editing_selection, set_editable_selection_inline_value,
    toggle_editable_selection_inline_style, toggle_editable_selection_list,
    unlink_editable_selection,
};
pub(super) use editing::{beforeinput_target_range, editing_character_target, editing_line_target};
#[cfg(feature = "devtools")]
pub(crate) use editing::{empty_editing_caret, keyboard_editing_caret};
pub(crate) use focus::focus_element_selection;
pub(super) use text::{first_text_descendant, last_text_descendant, text_length};
pub(crate) use values::clear_detached_shadow_caret;
pub(super) use values::{
    SelectionRangeUpdateState, new_selection_runtime_object, selection_anchor_node,
    selection_anchor_offset, selection_bind_owner_document, selection_clear,
    selection_composed_end_node, selection_composed_end_offset, selection_composed_start_node,
    selection_composed_start_offset, selection_direction, selection_endpoints,
    selection_focus_node, selection_focus_offset, selection_has_range,
    selection_is_collapsed_internal, selection_owner_document, selection_range,
    selection_range_belongs_to_document, selection_range_update_states, selection_set_collapsed,
    selection_store, selection_store_with_composed_boundaries, selection_sync_associated_range,
    selection_text_control_text, selection_type,
};
