use super::*;

mod accessors;
mod node_methods;

pub(in crate::native_bridge) use accessors::{
    clear_detached_iframe_cached_context, clear_detached_iframe_cached_context_for_handle,
    detached_form_owner_object, detached_label_control_object, detached_shadow_root_for_host,
    set_detached_text_replacement_value,
};
pub(in crate::native_bridge::document) use node_methods::install_detached_node_methods;
