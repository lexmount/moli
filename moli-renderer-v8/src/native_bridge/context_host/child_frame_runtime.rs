pub(crate) use window::cross_origin_location_replace_function;
mod document;
pub(in crate::native_bridge::context_host) mod document_slots;
mod isolated_world;
mod realm_state;
mod sync;
mod window;

pub(in crate::native_bridge::context_host) use window::ChildWindowProxyRecords;
#[cfg(feature = "molio")]
pub(crate) use window::caller_can_access_window;
#[cfg(feature = "devtools")]
pub(crate) use window::inspector_window_context_id;
pub(crate) use window::{
    cross_origin_lightweight_popup_id, install_child_window_proxy_access_check_handlers,
    install_synthetic_window_access_check_handlers, is_cross_origin_location_proxy,
    is_cross_origin_top_window_proxy, is_cross_origin_window_proxy,
    mark_popup_window_access_check_initialized, synthetic_window_context_can_access,
    throw_cross_origin_location_security_error, throw_cross_origin_type_error,
};
