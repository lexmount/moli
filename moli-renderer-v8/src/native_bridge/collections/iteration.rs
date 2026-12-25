use super::*;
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
#[webidl(prefix = "HTMLFormControlsCollection.namedItem")]
struct FormControlsNamedItemArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLAllCollection.namedItem")]
struct HtmlAllCollectionNamedItemArgs {
    #[webidl(required)]
    name: String,
}

pub(in crate::native_bridge::collections) fn collection_value_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, object) {
        let handle = descriptor
            .resolve(unsafe { &*runtime_ptr })
            .get(index)
            .copied()?;
        return Some(
            wrapped_handle_value(scope, runtime_ptr, handle).unwrap_or_else(|| {
                panic!(
                    "failed to materialize live collection handle `{handle:?}` at index `{index}`"
                )
            }),
        );
    }
    if let Ok((runtime_ptr, collection_id)) = static_handle_collection_id_from_object(scope, object)
    {
        let (runtime_ptr, handle) =
            static_handle_collection_handle_at(scope, runtime_ptr, collection_id, index)?;
        return Some(wrapped_handle_value(scope, runtime_ptr, handle).unwrap_or_else(|| {
            panic!(
                "failed to materialize handle-backed static collection handle `{handle:?}` at index `{index}`"
            )
        }));
    }

    match object.get_index(scope, index as u32) {
        Some(value) if value.is_null_or_undefined() => None,
        other => other,
    }
}

fn collection_named_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &str,
    interface: CollectionKind,
) -> Option<v8::Local<'s, v8::Value>> {
    if key.is_empty() {
        return None;
    }
    if let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, object) {
        // HTMLCollection.prototype.namedItem returns only the first hit, even
        // when borrowed by a collection that shadows it with its own getter.
        if interface == CollectionKind::HtmlCollection {
            let runtime = unsafe { &*runtime_ptr };
            let first = descriptor
                .resolve(runtime)
                .iter()
                .copied()
                .find(|handle| matches_named_item(runtime, *handle, key))?;
            return wrapped_handle_value_for_receiver(scope, runtime_ptr, object, first);
        }
        return live_collection_named_value(scope, object, runtime_ptr, &descriptor, key);
    }

    let context = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let key = v8_string(scope, key)?;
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
    collection_item_callback_for(scope, instance.target(), args, rv, is_node_list_kind);
}

pub(in crate::native_bridge::collections) fn html_collection_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    collection_item_callback_for(scope, instance.target(), args, rv, is_html_collection_kind);
}

fn collection_item_callback_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    accepts: impl FnOnce(CollectionKind) -> bool,
) {
    let Some(kind) = collection_kind_from_object(scope, object) else {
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
    let Some(value) = collection_value_at(scope, object, parsed.index as usize) else {
        rv.set_null();
        return;
    };
    rv.set(value);
}

pub(in crate::native_bridge::collections) fn collection_named_item_callback<'s>(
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
        &parsed.name,
        CollectionKind::HtmlCollection,
    ) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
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
        &parsed.name,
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
        None => collection_named_value(scope, args.this(), &key, CollectionKind::HtmlAllCollection),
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
        &parsed.name,
        CollectionKind::HtmlAllCollection,
    ) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}
