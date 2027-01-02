use super::*;
use crate::util::{get_private_value, set_private_value};

const NAMED_NODE_MAP_CACHE_SLOT: &str = "__moliNamedNodeMapCache";

fn live_named_node_map_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let element = crate::native_bridge::node::node_backing_object(element)?;
    get_private_value(scope, element, NAMED_NODE_MAP_CACHE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn set_live_named_node_map_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    wrapper: v8::Local<'s, v8::Object>,
) {
    if let Some(backing) = crate::native_bridge::node::node_backing_object(element) {
        set_private_value(scope, backing, NAMED_NODE_MAP_CACHE_SLOT, wrapper.into());
    }
}

pub(crate) fn live_named_node_map_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let element = crate::native_bridge::document::canonical_detached_node_object(scope, element)
        .expect("validated attributes receiver must have a backing");
    if let Some(wrapper) = live_named_node_map_cache(scope, element) {
        return wrapper;
    }
    // The first access can be a borrowed getter. Allocate the cached map
    // in the element's realm, including after a cross-document adoption.
    let context = element
        .get_creation_context(scope)
        .expect("element wrapper must have a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let wrapper = web_api_interfaces::NamedNodeMap::DESCRIPTOR
        .new_instance(scope)
        .expect("failed to instantiate NamedNodeMap wrapper");
    // Named and indexed getters resolve attributes from the owner on demand.
    assert!(
        wrapper.set_internal_field(
            OWNER.offset(wrapper).expect("NamedNodeMap owner field"),
            element.into()
        ),
        "NamedNodeMap wrapper must expose its owner element field"
    );
    set_live_named_node_map_cache(scope, element, wrapper);
    wrapper
}
