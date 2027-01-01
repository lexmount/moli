use super::*;
use crate::native_bridge::node::RelatedNode;
use crate::util::throw_type_error;
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Collection.item")]
struct CollectionItemArgs {
    #[webidl(required)]
    index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCollection.namedItem")]
struct CollectionNamedItemArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLAllCollection.namedItem")]
struct HtmlAllCollectionNamedItemArgs {
    #[webidl(required)]
    name: String,
}

/// Called only in the collection's creation context. On a cache miss no
/// descriptor or host borrow crosses a potentially reentrant wrapper build.
pub(super) fn collection_member_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(wrapper) = unsafe { &*runtime_ptr }.cached_collection_member(scope, handle) {
        return Some(wrapper.into());
    }
    wrapped_handle_value(scope, runtime_ptr, handle)
}

/// Both the indexed interceptor and item() enter the collection's own
/// context before using its native owner or returning a cached wrapper.
pub(super) fn live_member_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
    index: usize,
) -> std::result::Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(backend) = live_view_backend(scope, object) {
        let context = backend
            .get_creation_context(scope)
            .ok_or_else(|| "transferred view has no creation realm".to_owned())?;
        let scope = &mut v8::ContextScope::new(scope, context);
        return live_member_on_backend(scope, backend, index);
    }
    live_member_on_backend(scope, object, index)
}

// Use the exact holder paired with the descriptor. Distinct page-local
// handles can have the same numeric value across a transfer.
fn live_member_on_backend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
    index: usize,
) -> std::result::Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some((runtime_ptr, child)) = PageScriptHost::primary_child_member(scope, object, index) {
        return Ok(match child {
            RelatedNode::Null => None,
            RelatedNode::Wrapper(wrapper) => Some(wrapper.into()),
            RelatedNode::Handle(handle) => wrapped_handle_value(scope, runtime_ptr, handle),
        });
    }
    let (runtime_ptr, descriptor) = live_collection_descriptor_from_object(scope, object)?;
    let item = descriptor.item(scope, object, unsafe { &*runtime_ptr }, index);
    Ok(item.and_then(|id| collection_member_value(scope, runtime_ptr, id)))
}

pub(in crate::native_bridge::collections) fn collection_value_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = object.get_creation_context(scope)?;
    if scope.get_current_context() == context {
        return collection_value_in_realm(scope, object, index);
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    collection_value_in_realm(scope, object, index)
}

fn collection_value_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(member) = static_member_in_realm(scope, object, index) {
        return member;
    }
    if let Ok(member) = live_member_in_realm(scope, object, index) {
        return member;
    }

    // item() addresses the original dense sequence. Check the native
    // length first so no inherited property on either prototype is read.
    // Generic Array methods still use the observable receiver and length.
    let value = if let Some(snapshot) = inspector_members::original_members(scope, object) {
        if index >= snapshot.length() as usize {
            return None;
        }
        snapshot.get_index(scope, index as u32)
    } else {
        // A detached native snapshot can store handles instead of eager
        // members. Its public length and prototype may both be replaced.
        if let Some(length) = get_private_value(scope, object, STATIC_COLLECTION_LENGTH_SLOT)
            .and_then(|value| v8::Local::<v8::Uint32>::try_from(value).ok())
            && index >= length.value() as usize
        {
            return None;
        }
        object.get_index(scope, index as u32)
    }?;
    (!value.is_null_or_undefined()).then_some(value)
}

/// A recognized out-of-bounds index is final, even when the prototype
/// has a property with that index. Only an unrecognized holder falls back.
#[inline]
pub(super) fn primary_query_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    let (host, item) = PageScriptHost::primary_query_member(scope, holder, index)?;
    Some(snapshot_member_value(scope, host, item))
}

/// A recognized static list can have a missing index. Do not fall
/// through to a user-defined property for NodeList.prototype.item.
pub(super) fn static_member_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    let (runtime, member) = static_node_list_item(scope, object, index)?;
    Some(snapshot_member_value(scope, runtime, member))
}

// An isolated world can adopt a member before its primary wrapper exists.
// Resolve that pairing before materializing a wrapper from the original ID.
#[inline]
fn snapshot_member_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    member: RelatedNode<'s>,
) -> Option<v8::Local<'s, v8::Value>> {
    match member {
        RelatedNode::Null => None,
        RelatedNode::Wrapper(wrapper) => Some(wrapper.into()),
        RelatedNode::Handle(handle) => {
            PageScriptHost::adopted_snapshot_member(scope, runtime, handle)
                .map(Into::into)
                .or_else(|| collection_member_value(scope, runtime, handle))
        }
    }
}

fn collection_named_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: String,
    interface: CollectionKind,
) -> Option<v8::Local<'s, v8::Value>> {
    if key.is_empty() {
        return None;
    }
    let object = live_view_backend(scope, object).unwrap_or(object);
    let context = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, object) {
        return named_item_value(scope, runtime_ptr, &descriptor, key, interface);
    }

    let key = v8_string(scope, &key)?;
    if !object.has_own_property(scope, key.into()).unwrap_or(false) {
        return None;
    }
    match object.get(scope, key.into()) {
        Some(value) if value.is_null_or_undefined() => None,
        other => other,
    }
}

pub(in crate::native_bridge::collections) fn node_list_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    collection_item_callback_for(scope, instance, args, rv, is_node_list_kind);
}

pub(in crate::native_bridge::collections) fn html_collection_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    collection_item_callback_for(scope, instance, args, rv, is_html_collection_kind);
}

fn collection_item_callback_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    accepts: impl FnOnce(CollectionKind) -> bool,
) {
    let Some(kind) = collection_kind_from_interface(instance.ty().name()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if !accepts(kind) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let Some(parsed) = webidl::parse_args::<CollectionItemArgs>(scope, &args) else {
        return;
    };
    // Argument conversion may have synchronously adopted a node, changed
    // the realm or removed the entire subtree. Validate only afterwards.
    let target = instance.target();
    let index = parsed.index as usize;
    // Child views store a marker. Other live collections also carry a host.
    // Static snapshots have at least one additional field for the length.
    // Use the layout only to choose which resolver to try first. The
    // resolver still follows transfers and validates the binding in its
    // creation realm. An unrecognized holder keeps the ordinary fallback.
    let value = if matches!(target.internal_field_count(), 2 | 3)
        && target.get_creation_context(scope) == Some(scope.get_current_context())
        && let Ok(live) = live_member_in_realm(scope, target, index)
    {
        live
    } else if kind == CollectionKind::NodeList
        && let Some(item) = primary_query_value(scope, target, index)
    {
        item
    } else {
        collection_value_at(scope, target, index)
    };
    let Some(value) = value else {
        rv.set_null();
        return;
    };
    rv.set(value);
}

pub(super) fn collection_named_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CollectionNamedItemArgs>(scope, &args) else {
        return;
    };
    match collection_named_value(
        scope,
        instance.target(),
        parsed.name,
        CollectionKind::HtmlCollection,
    ) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLFormControlsCollection.namedItem")]
struct FormControlsNamedItemArgs {
    #[webidl(required)]
    name: String,
}

pub(super) fn form_controls_named_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<FormControlsNamedItemArgs>(scope, &args) else {
        return;
    };
    match collection_named_value(
        scope,
        instance.target(),
        parsed.name,
        CollectionKind::FormControlsCollection,
    ) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

// Both [[Call]] and item() use the same optional name-or-index argument.
pub(super) fn html_all_collection_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.get(0).is_undefined() {
        rv.set_null();
        return;
    }
    let Some(key) = callback_arg_string(scope, &args, 0) else {
        return;
    };
    let value = match array_index_property_name(&key) {
        Some(index) => collection_value_at(scope, args.this(), index as usize),
        None => collection_named_value(scope, args.this(), key, CollectionKind::HtmlAllCollection),
    };
    match value {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

pub(super) fn html_all_collection_named_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<HtmlAllCollectionNamedItemArgs>(scope, &args) else {
        return;
    };
    match collection_named_value(
        scope,
        args.this(),
        parsed.name,
        CollectionKind::HtmlAllCollection,
    ) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}
