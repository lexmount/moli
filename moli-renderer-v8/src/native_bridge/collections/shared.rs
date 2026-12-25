use super::*;
use crate::native_bridge::named_access::{
    LegacyNamedAccessKind, document_all_named_item_handles, html_element_name_attribute_is_exposed,
};
use indexmap::IndexSet;

pub(in crate::native_bridge::collections) fn callback_arg_live_collection_kind(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    index: i32,
) -> Option<LiveCollectionQueryKind> {
    match callback_arg_string(scope, args, index).as_deref() {
        Some("childNodes") => Some(LiveCollectionQueryKind::ChildNodes),
        Some("children") => Some(LiveCollectionQueryKind::Children),
        Some("formControls") => Some(LiveCollectionQueryKind::FormControls),
        Some("options") => Some(LiveCollectionQueryKind::Options),
        Some("selectedOptions") => Some(LiveCollectionQueryKind::SelectedOptions),
        Some("tagName") => Some(LiveCollectionQueryKind::TagName),
        Some("tagNameNs") => Some(LiveCollectionQueryKind::TagNameNs),
        Some("className") => Some(LiveCollectionQueryKind::ClassName),
        Some("name") => Some(LiveCollectionQueryKind::Name),
        Some("forms") => Some(LiveCollectionQueryKind::Forms),
        Some("images") => Some(LiveCollectionQueryKind::Images),
        Some("scripts") => Some(LiveCollectionQueryKind::Scripts),
        Some("links") => Some(LiveCollectionQueryKind::Links),
        Some("anchors") => Some(LiveCollectionQueryKind::Anchors),
        Some("embeds") => Some(LiveCollectionQueryKind::Embeds),
        Some("applets") => Some(LiveCollectionQueryKind::Applets),
        _ => None,
    }
}

pub(in crate::native_bridge::collections) fn live_collection_descriptor_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> std::result::Result<(*mut PageScriptHost, LiveCollectionDescriptor), String> {
    let runtime_ptr = runtime_ptr_from_object(scope, object)?;
    let collection_id = object_collection_id(scope, object)?;
    let mut descriptor = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .live_collection_descriptor(collection_id)
        .cloned()
        .ok_or_else(|| format!("missing live collection descriptor `{collection_id}`"))?;
    let (owner, root) = unsafe { &*runtime_ptr }
        .native_bridge()
        .identity
        .resolve_node_ownership(scope, runtime_ptr, descriptor.root)
        .ok_or_else(|| "live collection root has no owning realm".to_owned())?;
    descriptor.root = root;
    Ok((owner, descriptor))
}

pub(in crate::native_bridge::collections) fn static_handle_collection_id_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> std::result::Result<(*mut PageScriptHost, u32), String> {
    let runtime_ptr = runtime_ptr_from_object(scope, object)?;
    let value = object
        .get_internal_field(scope, STATIC_HANDLE_COLLECTION_ID_INTERNAL_FIELD)
        .ok_or_else(|| "static handle collection missing id field".to_owned())?;
    let value = v8::Local::<v8::Value>::try_from(value)
        .map_err(|_| "static handle collection id field had invalid type".to_owned())?;
    let number = value
        .number_value(scope)
        .ok_or_else(|| "static handle collection id was not numeric".to_owned())?;
    if !number.is_finite() || number < 0.0 || number.fract() != 0.0 {
        return Err("static handle collection id was invalid".to_owned());
    }
    let collection_id = number as u32;
    Ok((runtime_ptr, collection_id))
}

pub(in crate::native_bridge::collections) fn static_handle_collection_len(
    runtime_ptr: *mut PageScriptHost,
    collection_id: u32,
) -> Option<usize> {
    unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .static_handle_collection_len(collection_id)
}

pub(in crate::native_bridge::collections) fn static_handle_collection_handle_at(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    collection_id: u32,
    index: usize,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let handle = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .static_handle_collection_handle_at(collection_id, index)?;
    unsafe { &*runtime_ptr }
        .native_bridge()
        .identity
        .resolve_node_ownership(scope, runtime_ptr, handle)
}

pub(in crate::native_bridge::collections) fn object_collection_id(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> std::result::Result<u32, String> {
    let value = object
        .get_internal_field(scope, builders::LIVE_COLLECTION_ID_INTERNAL_FIELD)
        .ok_or_else(|| "live collection missing descriptor field".to_owned())?;
    v8::Local::<v8::Uint32>::try_from(value)
        .map(|id| id.value())
        .map_err(|_| "live collection descriptor field had invalid type".to_owned())
}

pub(super) fn matches_named_item(host: &PageScriptHost, handle: DomHandle, key: &str) -> bool {
    host.dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.matches_named_item_key(key))
}

pub(super) fn has_named_properties(kind: CollectionKind) -> bool {
    is_html_collection_kind(kind) || kind == CollectionKind::HtmlAllCollection
}

pub(in crate::native_bridge::collections) fn named_item_matches(
    host: &PageScriptHost,
    descriptor: &LiveCollectionDescriptor,
    key: &str,
) -> Vec<DomHandle> {
    if !has_named_properties(descriptor.collection_kind) {
        return Vec::new();
    }

    if descriptor.collection_kind == CollectionKind::HtmlAllCollection {
        return document_all_named_item_handles(host.dom_host(), descriptor.root, key);
    }
    descriptor
        .resolve(host)
        .iter()
        .copied()
        .filter(|handle| matches_named_item(host, *handle, key))
        .collect()
}

pub(in crate::native_bridge::collections) fn named_item_property_names(
    host: &PageScriptHost,
    descriptor: &LiveCollectionDescriptor,
) -> Vec<String> {
    if !has_named_properties(descriptor.collection_kind) {
        return Vec::new();
    }

    let mut names = IndexSet::new();
    for handle in descriptor.resolve(host).iter().copied() {
        let Some(element) = host.dom_host().node(handle).and_then(Node::as_element) else {
            continue;
        };
        let expose_name = element.namespace() == "http://www.w3.org/1999/xhtml"
            && (descriptor.collection_kind != CollectionKind::HtmlAllCollection
                || html_element_name_attribute_is_exposed(
                    element.local_name(),
                    LegacyNamedAccessKind::DocumentAll,
                ));
        for value in [
            element.id(),
            element.name_attribute().filter(|_| expose_name),
        ]
        .into_iter()
        .flatten()
        {
            if value.is_empty() || value == "length" || is_array_index_property_name(value) {
                continue;
            }
            names.insert(value.to_owned());
        }
    }
    names.into_iter().collect()
}

pub(in crate::native_bridge) fn array_index_property_name(value: &str) -> Option<u32> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return None;
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index = value.parse::<u64>().ok()?;
    if index >= u64::from(u32::MAX) {
        return None;
    }
    u32::try_from(index).ok()
}

pub(in crate::native_bridge::collections) fn is_array_index_property_name(value: &str) -> bool {
    array_index_property_name(value).is_some()
}
