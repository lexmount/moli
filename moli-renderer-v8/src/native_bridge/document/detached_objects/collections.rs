use crate::native_bridge::collections::{
    STATIC_COLLECTION_LENGTH_SLOT, initialize_collection_identity, store_collection_snapshot,
};
use crate::native_bridge::document::DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT;
use crate::native_bridge::identity::CollectionKind;
use crate::util::{
    context_host_ptr_from_global_bridge, get_private_value, serialize_v8_iter_array,
    set_private_value,
};
use crate::web_api_interfaces;
use moli_webapi_declare::{ObjectLiteralDeclaration, WebApiObject};

use super::*;

/// Declares the detached `NodeList` wrapper surface.
///
/// All fixed members come from the shared `NodeList` prototype. The wrapper
/// only carries its indexed values and private collection brand/length state.
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::NodeList, require_prototype)]
struct DetachedNodeListDeclaration {}

/// Declares the detached `HTMLCollection` wrapper surface.
///
/// Fixed `length`, `item`, `namedItem`, and iterator members come from the
/// reusable interface template. Only indexed/named snapshot entries remain
/// own properties.
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::HTMLCollection, require_prototype)]
struct DetachedHtmlCollectionDeclaration {}

fn detached_native_node_list_handles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private_value(scope, object, DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
}

fn detached_native_node_list_handle_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handles: v8::Local<'s, v8::Array>,
    index: u32,
) -> Option<DomHandle> {
    // Missing indices fall through to the public NodeList prototype.
    // Never consult inherited properties of the private backing array.
    if index >= handles.length() {
        return None;
    }
    let value = handles.get_index(scope, index)?;
    let big = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (raw, lossless) = big.u64_value();
    lossless.then(|| DomHandle::new(raw as usize))
}

fn detached_native_node_list_item_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<DomHandle> {
    let handles = detached_native_node_list_handles(scope, object)?;
    detached_native_node_list_handle_at(scope, handles, index)
}

fn detached_native_node_list_len<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    detached_native_node_list_handles(scope, object).map(|handles| handles.length())
}

pub(in crate::native_bridge::document) fn define_collection_value_property(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    key: v8::Local<'_, v8::Value>,
    value: v8::Local<'_, v8::Value>,
    attributes: v8::PropertyAttribute,
) {
    if let Ok(name) = v8::Local::<v8::Name>::try_from(key) {
        let _ = object.define_own_property(scope, name, value, attributes);
        return;
    }
    let Some(index) = key.integer_value(scope).filter(|index| *index >= 0) else {
        return;
    };
    let Some(index_key) = v8_string(scope, &index.to_string()) else {
        return;
    };
    let _ = object.define_own_property(scope, index_key.into(), value, attributes);
}

fn detached_native_node_list_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return v8::Intercepted::kNo;
    };
    let Some(node) = detached_native_node_list_item_handle(scope, args.holder(), index)
        .and_then(|handle| detached_native_object_for_handle(scope, runtime_ptr, handle))
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(node.into());
    v8::Intercepted::kYes
}

fn detached_native_node_list_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let Some(length) = detached_native_node_list_len(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index >= length {
        return v8::Intercepted::kNo;
    }
    rv.set_int32(v8::PropertyAttribute::DONT_ENUM.as_u32() as i32);
    v8::Intercepted::kYes
}

fn detached_native_node_list_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let Some(length) = detached_native_node_list_len(scope, args.holder()) else {
        rv.set(v8::Array::new(scope, 0));
        return;
    };
    let keys = (0..length)
        .map(|index| v8::Integer::new_from_unsigned(scope, index).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}

fn detached_collection_named_lookup<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[v8::Local<'s, v8::Object>],
) -> v8::Local<'s, v8::Object> {
    let lookup = ObjectLiteralDeclaration::bind(scope);
    for value in values {
        for attribute_name in ["id", "name"] {
            let Some(key_text) = detached_collection_attribute_value(scope, *value, attribute_name)
            else {
                continue;
            };
            if key_text.is_empty() {
                continue;
            }
            let Some(key) = v8_string(scope, &key_text) else {
                continue;
            };
            if lookup
                .as_object()
                .get(scope, key.into())
                .is_some_and(|existing| !existing.is_null_or_undefined())
            {
                continue;
            }
            lookup.set_value_property(scope, key.into(), (*value).into());
        }
    }
    lookup.into_object()
}

fn detached_collection_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<String> {
    if let Some(has_attribute) = read_detached_native_has_attribute(scope, element, name) {
        if has_attribute {
            return read_detached_native_attribute(scope, element, name);
        }
        return None;
    }
    object_string_property(scope, element, name)
}

fn install_detached_collection_members<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    values: &[v8::Local<'s, v8::Object>],
    named: Option<v8::Local<'s, v8::Object>>,
) -> Option<()> {
    let items: Vec<_> = values.iter().map(|&value| value.into()).collect();
    store_collection_snapshot(scope, target, &items);
    for (index, value) in values.iter().enumerate() {
        define_collection_value_property(
            scope,
            target,
            v8::Integer::new_from_unsigned(scope, index as u32).into(),
            (*value).into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    let Some(named) = named else {
        return Some(());
    };
    let names = named.get_property_names(scope, Default::default())?;
    for index in 0..names.length() {
        let Some(key) = names.get_index(scope, index) else {
            continue;
        };
        let Some(value) = named.get(scope, key) else {
            continue;
        };
        define_collection_value_property(
            scope,
            target,
            key,
            value,
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    Some(())
}

pub(in crate::native_bridge::document) fn build_detached_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[v8::Local<'s, v8::Object>],
) -> Option<v8::Local<'s, v8::Object>> {
    // Detached eager lists store actual own indexed properties, separate
    // from the traced selector template's immutable indexed interceptor.
    let wrapper = moli_webapi_declare::web_api_object(scope);
    DetachedNodeListDeclaration::new()
        .bind_into(scope, wrapper)
        .ok()?;
    install_detached_collection_state(scope, wrapper, CollectionKind::NodeList, values.len());
    install_detached_collection_members(scope, wrapper, values, None)?;
    Some(wrapper)
}

pub(in crate::native_bridge::document) fn build_detached_native_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handles: &[DomHandle],
) -> Option<v8::Local<'s, v8::Object>> {
    let object_template = moli_webapi_declare::web_api_object_template(scope, 1);
    object_template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(detached_native_node_list_indexed_getter)
            .query(detached_native_node_list_indexed_query)
            .enumerator(detached_native_node_list_indexed_enumerator),
    );
    let wrapper = object_template.new_instance(scope)?;
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(scope.get_current_context())
    {
        // The indexed interceptor stores numeric IDs. Let this fresh wrapper
        // own their snapshot, just like the ordinary static NodeList. A list
        // may outlive any of the original subtrees after an adoption.
        let host = unsafe { &mut *host };
        let main = host.is_page_default_context(scope.get_current_context());
        if !handles.is_empty()
            && !host
                .native_bridge()
                .identity
                .bind_static_list(scope, wrapper, handles, main)
        {
            host.native_bridge_mut()
                .identity
                .retain_snapshot_nodes(scope, handles);
        }
    }
    let length = handles.len();
    let handle_values = handles
        .iter()
        .copied()
        .map(|handle| v8::BigInt::new_from_u64(scope, handle.index() as u64))
        .collect::<Vec<_>>();
    let handles_array =
        serialize_v8_iter_array(scope, handle_values).unwrap_or_else(|| v8::Array::new(scope, 0));
    set_private_value(
        scope,
        wrapper,
        DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT,
        handles_array.into(),
    );
    DetachedNodeListDeclaration::new()
        .bind_into(scope, wrapper)
        .ok()?;
    install_detached_collection_state(scope, wrapper, CollectionKind::NodeList, length);
    Some(wrapper)
}

fn install_detached_collection_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    kind: CollectionKind,
    length: usize,
) {
    initialize_collection_identity(scope, wrapper, kind);
    set_private_value(
        scope,
        wrapper,
        STATIC_COLLECTION_LENGTH_SLOT,
        v8::Number::new(scope, length as f64).into(),
    );
}

pub(in crate::native_bridge::document) fn build_detached_html_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[v8::Local<'s, v8::Object>],
) -> Option<v8::Local<'s, v8::Object>> {
    let named = detached_collection_named_lookup(scope, values);
    let wrapper = DetachedHtmlCollectionDeclaration::new().bind(scope).ok()?;
    install_detached_collection_state(scope, wrapper, CollectionKind::HtmlCollection, values.len());
    install_detached_collection_members(scope, wrapper, values, Some(named))?;
    Some(wrapper)
}
