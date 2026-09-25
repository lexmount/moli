use super::shared::*;
use crate::{
    native_bridge::PageScriptHost,
    util::{
        context_host_ptr_from_context_slot, context_host_ptr_from_global_bridge,
        context_host_ptr_from_window_object,
    },
};

mod child_context;
mod document;
mod helpers;
mod interceptors;
mod surface;
mod values;

use super::CHILD_BROWSING_CONTEXT_HANDLE_SLOT as WINDOW_CHILD_CONTEXT_HANDLE_SLOT;

const WINDOW_FRAME_ELEMENT_SLOT: &str = "__moliWindowFrameElement";

pub(crate) use child_context::window_length_getter;
pub(super) use child_context::{
    window_credentialless_getter, window_cross_origin_isolated_getter, window_frame_element_getter,
};
pub(super) use document::{WINDOW_DOCUMENT_SLOT, window_document_getter_template};
pub(crate) use document::{
    bind_current_child_window_document, retain_window_document_in_retired_realm,
};
pub(super) use helpers::{
    child_window_is_discarded, window_child_context_handle, window_current_dispatch_scope,
    window_current_document, window_document_handle, window_has_discarded_child_browsing_context,
};
pub(super) use helpers::{observable_window_scroll_axis, realtime_scroll_root};
pub(crate) use helpers::{window_host_ptr, window_scroll_position};
pub(super) use interceptors::{
    window_indexed_property_definer, window_indexed_property_deleter,
    window_indexed_property_descriptor, window_indexed_property_enumerator,
    window_indexed_property_getter, window_indexed_property_query, window_indexed_property_setter,
    window_named_properties_indexed_property_getter,
    window_named_properties_indexed_property_query, window_named_property_getter,
    window_named_property_query,
};
pub(super) use surface::{
    prepare_child_viewport_read, prepare_window_viewport_read, window_custom_elements_getter,
    window_device_pixel_ratio_getter, window_frames_getter, window_inner_height_getter,
    window_inner_surface_height, window_inner_surface_width, window_inner_width_getter,
    window_navigator_getter, window_opener_setter, window_outer_height_getter,
    window_outer_width_getter, window_performance_getter, window_screen_getter,
    window_scroll_x_getter, window_scroll_y_getter, window_self_getter,
    window_speech_synthesis_getter, window_viewport_getter, window_visual_viewport_getter,
    window_window_getter,
};
pub(crate) use surface::{
    window_closed_getter, window_opener_getter, window_parent_getter, window_parent_or_top,
    window_top_getter,
};
pub(crate) use values::{
    window_closed_value, window_frames_value, window_length_value, window_opener_value,
    window_parent_value, window_self_value, window_top_value,
};
