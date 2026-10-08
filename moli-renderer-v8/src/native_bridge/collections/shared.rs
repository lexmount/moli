use super::*;
use crate::native_bridge::named_access::{
    LegacyNamedAccessKind, document_all_named_item_handles, html_element_name_attribute_is_exposed,
};
use indexmap::IndexSet;
use std::rc::Rc;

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
) -> std::result::Result<(*mut PageScriptHost, Rc<LiveCollectionDescriptor>), String> {
    let runtime_ptr = wrapper_runtime_ptr(scope, object)?;
    let collection_id = object_collection_id(scope, object)?;
    let descriptor = unsafe { &*runtime_ptr }
        .native_bridge()
        .live_collection_descriptor(collection_id)
        .cloned()
        .ok_or_else(|| format!("missing live collection descriptor `{collection_id}`"))?;
    let (owner, root) = unsafe { &*runtime_ptr }
        .native_bridge()
        .identity
        .resolve_node_ownership(scope, runtime_ptr, descriptor.root)
        .ok_or_else(|| "live collection root has no owning realm".to_owned())?;
    if owner == runtime_ptr && root == descriptor.root {
        return Ok((owner, descriptor));
    }
    let adopted = unsafe { &mut *owner }
        .native_bridge_mut()
        .identity
        .adopted_live_collection(&descriptor, root);
    Ok((owner, adopted))
}

pub(super) fn static_node_list_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
) -> usize {
    let length = builders::static_collection_length_from_internal_field(scope, holder)
        .expect("static NodeList holds its original length");
    v8::Local::<v8::Uint32>::try_from(length)
        .expect("NodeList length is a u32")
        .value() as usize
}

/// Copy one ID or clone the shared slice before any code can reenter JS.
pub(super) fn read_static_node_list<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    inline: impl FnOnce(&[DomHandle]) -> R,
    read: impl FnOnce(&std::sync::Arc<[DomHandle]>) -> R,
) -> Option<(*mut PageScriptHost, R)> {
    let payload = object.get_internal_field(scope, builders::STATIC_NODE_LIST_PAYLOAD_FIELD)?;
    let id = v8::Local::<v8::Uint32>::try_from(payload).ok()?.value();
    let runtime = wrapper_runtime_ptr(scope, object).ok()?;
    let result = match static_node_list_length(scope, object) {
        0 => inline(&[]),
        1 => inline(&[DomHandle::new(id as usize)]),
        _ => {
            let store = unsafe { &mut *runtime }
                .native_bridge_mut()
                .static_handle_collection_store();
            read(store.borrow().handles(id)?)
        }
    };
    Some((runtime, result))
}

pub(super) fn static_node_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<(*mut PageScriptHost, Option<DomHandle>)> {
    let item = |nodes: &[DomHandle]| nodes.get(index).copied();
    let (runtime, handle) = read_static_node_list(scope, object, item, |nodes| item(nodes))?;
    let Some(handle) = handle else {
        return Some((runtime, None));
    };
    let resolved = unsafe { &*runtime }
        .native_bridge()
        .identity
        .resolve_node_ownership(scope, runtime, handle);
    Some(match resolved {
        Some((owner, node)) => (owner, Some(node)),
        None => (runtime, None),
    })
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

pub(super) fn live_collection_has_named_properties(descriptor: &LiveCollectionDescriptor) -> bool {
    matches!(
        descriptor.collection_kind,
        CollectionKind::HtmlCollection
            | CollectionKind::HtmlAllCollection
            | CollectionKind::FormControlsCollection
            | CollectionKind::OptionsCollection
    )
}

pub(super) fn matching_items<'a>(
    host: &'a PageScriptHost,
    descriptor: &'a LiveCollectionDescriptor,
    key: &'a str,
) -> impl Iterator<Item = DomHandle> + 'a {
    descriptor.iter(host).filter(move |handle| {
        #[cfg(test)]
        NAMED_ITEM_INSPECTIONS.set(NAMED_ITEM_INSPECTIONS.get() + 1);
        host.dom_host()
            .node(*handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.matches_named_item_key(key))
    })
}

pub(super) fn named_item_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: &LiveCollectionDescriptor,
    key: String,
    interface: CollectionKind,
) -> Option<v8::Local<'s, v8::Value>> {
    // A borrowed HTMLCollection.namedItem always returns the first hit.
    let single = if interface == CollectionKind::HtmlAllCollection {
        let host = unsafe { &*runtime_ptr };
        let handles = document_all_named_item_handles(host.dom_host(), descriptor.root, &key);
        match handles.as_slice() {
            [] => return None,
            [only] => Some(*only),
            _ => None,
        }
    } else {
        let host = unsafe { &*runtime_ptr };
        let mut matches = matching_items(host, descriptor, &key);
        let first = matches.next()?;
        if interface == CollectionKind::FormControlsCollection && matches.next().is_some() {
            None
        } else {
            Some(first)
        }
    };
    if let Some(handle) = single {
        return wrapped_handle_value(scope, runtime_ptr, handle);
    }
    let (collection_kind, query_kind) = if interface == CollectionKind::HtmlAllCollection {
        (
            CollectionKind::HtmlCollection,
            LiveCollectionQueryKind::DocumentAllNamedItems,
        )
    } else {
        (
            CollectionKind::RadioNodeList,
            LiveCollectionQueryKind::FormControlsByName,
        )
    };
    let group = LiveCollectionDescriptor {
        collection_kind,
        query_kind,
        root: descriptor.root,
        query: Some(key),
        include_root: false,
        tag_name_html_document: None,
        resolution_cache: Default::default(),
    };
    Some(builders::new_live_collection_wrapper(scope, runtime_ptr, group).into())
}

pub(in crate::native_bridge::collections) fn named_item_property_names(
    host: &PageScriptHost,
    descriptor: &LiveCollectionDescriptor,
) -> Vec<String> {
    if !live_collection_has_named_properties(descriptor) {
        return Vec::new();
    }

    let mut names = IndexSet::new();
    for handle in descriptor.iter(host) {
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
