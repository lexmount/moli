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
) -> std::result::Result<
    (
        *mut PageScriptHost,
        std::sync::Arc<LiveCollectionDescriptor>,
    ),
    String,
> {
    let object = live_view_backend(scope, object).unwrap_or(object);
    let field = object
        .get_internal_field(scope, builders::LIVE_COLLECTION_ID_INTERNAL_FIELD)
        .ok_or_else(|| "live collection missing descriptor field".to_owned())?;
    let Ok(id) = v8::Local::<v8::Uint32>::try_from(field) else {
        // A primary list is created only in its host's own context. That
        // slot cannot be rebound. It also handles retained detached realms
        // and rejects a destroyed host, even for a borrowed getter.
        let runtime_ptr = object
            .get_creation_context(scope)
            .and_then(crate::util::context_host_ptr_from_context_slot)
            .ok_or_else(|| "child list has no live creation context".to_owned())?;
        // Creating the descriptor can publish a pending owner. Resolve
        // the creation context first, even for a borrowed operation.
        let descriptor = LiveCollectionDescriptor::from_child_view(scope, object, field)
            .ok_or_else(|| "live collection has no matching native binding".to_owned())?;
        return Ok((runtime_ptr, descriptor));
    };
    let runtime_ptr = runtime_ptr_from_object(scope, object)?;
    let collection_id = id.value();
    let descriptor = unsafe { &*runtime_ptr }
        .native_bridge()
        .live_collection_descriptor(collection_id)
        .cloned()
        .ok_or_else(|| format!("missing live collection descriptor `{collection_id}`"))?;
    Ok((runtime_ptr, descriptor))
}

pub(in crate::native_bridge) fn static_node_list_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
) -> usize {
    let length = builders::static_collection_length_from_internal_field(scope, holder)
        .expect("static NodeList holds its original length");
    v8::Local::<v8::Uint32>::try_from(length)
        .expect("NodeList length is a u32")
        .value() as usize
}

/// Called only by the inspector. Expand a traced query into IDs here
/// rather than registering an off-heap array for every query.
pub(super) fn read_static_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, std::sync::Arc<[DomHandle]>)> {
    let payload = object.get_internal_field(scope, builders::STATIC_NODE_LIST_PAYLOAD_FIELD)?;
    let runtime = runtime_ptr_from_object(scope, object).ok()?;
    let handles = if let Ok(id) = v8::Local::<v8::Uint32>::try_from(payload) {
        match static_node_list_length(scope, object) {
            0 => std::sync::Arc::from([]),
            1 => std::sync::Arc::from([DomHandle::new(id.value() as usize)]),
            _ => {
                let store = unsafe { &*runtime }
                    .native_bridge()
                    .static_handle_collection_store();
                store.borrow().handles(id.value())?.clone()
            }
        }
    } else {
        PageScriptHost::query_snapshot_ids(scope, object)?
    };
    Some((runtime, handles))
}

/// Copy a single ID or Local before wrapper creation can reenter script.
pub(super) fn static_node_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<(
    *mut PageScriptHost,
    crate::native_bridge::node::RelatedNode<'s>,
)> {
    use crate::native_bridge::node::RelatedNode;
    if let Some(item) = PageScriptHost::query_snapshot_item(scope, object, index) {
        return Some(item);
    }
    let payload = object.get_internal_field(scope, builders::STATIC_NODE_LIST_PAYLOAD_FIELD)?;
    let runtime = runtime_ptr_from_object(scope, object).ok()?;
    let Ok(id) = v8::Local::<v8::Uint32>::try_from(payload) else {
        // Never look through the backing array's prototype. These dense
        // entries already belong to the holder's original wrapper world.
        let members = v8::Local::<v8::Array>::try_from(payload).ok()?;
        let item = if index < members.length() as usize {
            let member = members.get_index(scope, index as u32)?;
            RelatedNode::Wrapper(v8::Local::<v8::Object>::try_from(member).ok()?)
        } else {
            RelatedNode::Null
        };
        return Some((runtime, item));
    };
    let id = id.value();
    let item = match static_node_list_length(scope, object) {
        len if index >= len => RelatedNode::Null,
        1 => RelatedNode::Handle(DomHandle::new(id as usize)),
        _ => {
            let store = unsafe { &*runtime }
                .native_bridge()
                .static_handle_collection_store();
            RelatedNode::Handle(*store.borrow().handles(id)?.get(index)?)
        }
    };
    Some((runtime, item))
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
    handles: &'a [DomHandle],
    key: &'a str,
) -> impl Iterator<Item = DomHandle> + 'a {
    handles.iter().copied().filter(move |handle| {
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
        let handles = descriptor.resolve(host);
        let mut matches = matching_items(host, &handles, &key);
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
