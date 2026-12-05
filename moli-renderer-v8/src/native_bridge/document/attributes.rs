use super::*;

pub(crate) use attr_object::install_attr_prototype;
pub(in crate::native_bridge) use attr_object::{AttrReference, attr_wrapper_in_world};

mod attr_object;
mod attribute_node;
mod named_node_map;

pub(crate) use attr_object::new_attr_object;
pub(super) use attr_object::{attr_state_object, live_attr_cache_object};
pub(in crate::native_bridge::document) use attr_object::{
    cached_attr_state_in_worlds, namespace_attr_cache_key, set_attr_cache_entry,
};
pub(in crate::native_bridge) use attr_object::{
    clear_live_attr_cache_entry, clear_live_attr_cache_entry_ns,
};
pub(crate) use attr_object::{detach_cached_attr_for_removal, live_get_attribute_node_object};
pub(in crate::native_bridge) use attr_object::{
    is_attr_node_value, live_get_attribute_node_ns_object,
};
pub(in crate::native_bridge::document) use attribute_node::create_namespaced_document_attribute;
pub(in crate::native_bridge::document) use attribute_node::native_attr_object_from_snapshot;
pub(super) use attribute_node::{
    detached_create_attribute_method_callback, detached_create_attribute_ns_method_callback,
    detached_native_remove_attribute_node, detached_native_set_attribute_node,
    new_document_attr_object,
};
pub(in crate::native_bridge) use attribute_node::{
    detached_get_attribute_node_method_callback, detached_get_attribute_node_ns_method_callback,
};
pub(in crate::native_bridge) use named_node_map::build_named_node_map_wrapper_template;
pub(crate) use named_node_map::install_named_node_map_template_bindings;
pub(crate) use named_node_map::live_named_node_map_wrapper;

pub(in crate::native_bridge) use attribute_node::{remove_attribute_node, set_attribute_node};
