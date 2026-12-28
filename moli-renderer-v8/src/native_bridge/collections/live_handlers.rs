use super::*;
use moli_webapi_declare::DataPropertyDescriptorDeclaration;

pub(in crate::native_bridge::collections) fn live_collection_indexed_getter(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let holder = live_view_backend(scope, args.holder()).unwrap_or_else(|| args.holder());
    let value = if !holder.is_proxy()
        && holder.get_creation_context(scope) == Some(scope.get_current_context())
    {
        live_member_in_realm(scope, holder, index as usize)
            .ok()
            .flatten()
    } else {
        let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, holder)
        else {
            return v8::Intercepted::kNo;
        };
        let Some(handle) = descriptor.item(scope, holder, unsafe { &*runtime_ptr }, index as usize)
        else {
            return v8::Intercepted::kNo;
        };
        wrapped_handle_value_for_receiver(scope, runtime_ptr, holder, handle)
    };
    let Some(node) = value else {
        return v8::Intercepted::kNo;
    };
    rv.set(node);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_setter(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    value: v8::Local<'_, v8::Value>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    let Ok((_runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        return v8::Intercepted::kNo;
    };
    if descriptor.collection_kind == CollectionKind::OptionsCollection {
        return options_collection_indexed_setter(scope, index, value, args, rv);
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_query(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let holder = live_view_backend(scope, args.holder()).unwrap_or_else(|| args.holder());
    let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, holder)
    else {
        return v8::Intercepted::kNo;
    };
    if descriptor
        .item(scope, holder, unsafe { &*runtime_ptr }, index as usize)
        .is_none()
    {
        return v8::Intercepted::kNo;
    }
    // V8 also queries this interceptor when the collection is a prototype.
    // Allow the receiver to create its own index. The setter and descriptor
    // callbacks enforce the collection's own indexed property semantics.
    rv.set_int32(v8::PropertyAttribute::NONE.as_u32() as i32);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_deleter(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    let holder = live_view_backend(scope, args.holder()).unwrap_or_else(|| args.holder());
    let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, holder)
    else {
        return v8::Intercepted::kNo;
    };
    if descriptor
        .item(scope, holder, unsafe { &*runtime_ptr }, index as usize)
        .is_none()
    {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_descriptor(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let holder = live_view_backend(scope, args.holder()).unwrap_or_else(|| args.holder());
    let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, holder)
    else {
        return v8::Intercepted::kNo;
    };
    let Some(handle) = descriptor.item(scope, holder, unsafe { &*runtime_ptr }, index as usize)
    else {
        return v8::Intercepted::kNo;
    };
    let Some(value) = wrapped_handle_value_for_receiver(scope, runtime_ptr, holder, handle) else {
        return v8::Intercepted::kNo;
    };
    let Ok(descriptor) = DataPropertyDescriptorDeclaration::new(
        value,
        descriptor.collection_kind == CollectionKind::OptionsCollection,
        true,
    )
    .bind(scope) else {
        return v8::Intercepted::kNo;
    };
    rv.set(descriptor.into());
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_definer(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    descriptor: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    let Ok((runtime_ptr, collection)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        return v8::Intercepted::kNo;
    };
    if collection.collection_kind != CollectionKind::OptionsCollection {
        rv.set_bool(false);
        return v8::Intercepted::kYes;
    }
    if descriptor.has_get() || descriptor.has_set() {
        rv.set_bool(false);
        return v8::Intercepted::kYes;
    }
    let value = if descriptor.has_value() {
        descriptor.value()
    } else {
        v8::undefined(scope).into()
    };
    if set_select_indexed_option(scope, runtime_ptr, collection.root, index, value) {
        v8::Intercepted::kYes
    } else {
        v8::Intercepted::kNo
    }
}

pub(in crate::native_bridge::collections) fn live_collection_indexed_enumerator(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let Ok((runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        rv.set(v8::Array::new(scope, 0));
        return;
    };
    let keys = (0..descriptor.resolve(unsafe { &*runtime_ptr }).len())
        .map(|index| v8::Integer::new_from_unsigned(scope, index as u32).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}

pub(in crate::native_bridge::collections) fn live_collection_named_enumerator(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let Ok((runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        rv.set(v8::Array::new(scope, 0));
        return;
    };
    let keys = named_item_property_names(unsafe { &*runtime_ptr }, &descriptor)
        .into_iter()
        .filter_map(|key| v8_string(scope, &key).map(Into::into))
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}

pub(in crate::native_bridge::collections) fn live_collection_named_getter(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Ok((runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        return v8::Intercepted::kNo;
    };
    if !live_collection_has_named_properties(&descriptor) {
        return v8::Intercepted::kNo;
    }
    let Ok(key) = v8::Local::<v8::String>::try_from(key) else {
        return v8::Intercepted::kNo;
    };
    let key = key.to_rust_string_lossy(scope);
    if is_array_index_property_name(&key) || key == "length" {
        return v8::Intercepted::kNo;
    };
    let Some(value) =
        live_collection_named_value(scope, args.holder(), runtime_ptr, &descriptor, key)
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(value);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_named_query(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    if !live_collection_has_named_property(scope, key, args.holder()) {
        return v8::Intercepted::kNo;
    }
    // Direct writes to a supported name are rejected by the setter interceptor.
    // Reporting READ_ONLY here would also make V8 reject writes whose receiver is
    // an ordinary object inheriting from this collection, instead of creating the
    // receiver's own property as WebIDL requires.
    rv.set_int32(v8::PropertyAttribute::DONT_ENUM.as_u32() as i32);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_named_setter(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    _value: v8::Local<'_, v8::Value>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    if !live_collection_has_named_property(scope, key, args.holder()) {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_named_deleter(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    if !live_collection_has_named_property(scope, key, args.holder()) {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_named_descriptor(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Ok((runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, args.holder())
    else {
        return v8::Intercepted::kNo;
    };
    if !live_collection_has_named_properties(&descriptor) {
        return v8::Intercepted::kNo;
    }
    let Ok(key) = v8::Local::<v8::String>::try_from(key) else {
        return v8::Intercepted::kNo;
    };
    let key = key.to_rust_string_lossy(scope);
    if is_array_index_property_name(&key) || key == "length" {
        return v8::Intercepted::kNo;
    }
    let Some(value) =
        live_collection_named_value(scope, args.holder(), runtime_ptr, &descriptor, key)
    else {
        return v8::Intercepted::kNo;
    };
    let Ok(descriptor) = DataPropertyDescriptorDeclaration::new(value, false, false).bind(scope)
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(descriptor.into());
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn live_collection_named_definer(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    _descriptor: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    if !live_collection_has_named_property(scope, key, args.holder()) {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

fn live_collection_has_named_property(
    scope: &mut v8::PinScope<'_, '_>,
    key: v8::Local<'_, v8::Name>,
    holder: v8::Local<'_, v8::Object>,
) -> bool {
    let Ok((runtime_ptr, descriptor)) = live_collection_descriptor_from_object(scope, holder)
    else {
        return false;
    };
    if !live_collection_has_named_properties(&descriptor) {
        return false;
    }
    let Ok(key) = v8::Local::<v8::String>::try_from(key) else {
        return false;
    };
    let key = key.to_rust_string_lossy(scope);
    if is_array_index_property_name(&key) || key == "length" {
        return false;
    }
    let host = unsafe { &*runtime_ptr };
    if descriptor.collection_kind == CollectionKind::HtmlAllCollection {
        return !crate::native_bridge::named_access::document_all_named_item_handles(
            host.dom_host(),
            descriptor.root,
            &key,
        )
        .is_empty();
    }
    matching_items(host, &descriptor.resolve(host), &key)
        .next()
        .is_some()
}

fn live_collection_named_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'_, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: &LiveCollectionDescriptor,
    key: String,
) -> Option<v8::Local<'s, v8::Value>> {
    let receiver = live_view_backend(scope, receiver).unwrap_or(receiver);
    let context = receiver.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    named_item_value(
        scope,
        runtime_ptr,
        descriptor,
        key,
        descriptor.collection_kind,
    )
}

fn indexed_node_list_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = holder.get_creation_context(scope)?;
    if context == scope.get_current_context() {
        return static_member_in_realm(scope, holder, index as usize)?;
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    static_member_in_realm(scope, holder, index as usize)?
}

pub(in crate::native_bridge::collections) fn static_handle_collection_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let holder = args.holder();
    let Some(node) = primary_query_value(scope, holder, index as usize)
        .unwrap_or_else(|| indexed_node_list_value(scope, holder, index))
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(node);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn static_handle_collection_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let length = static_node_list_length(scope, args.holder());
    if length <= index as usize {
        return v8::Intercepted::kNo;
    }
    // As for live collections, READ_ONLY here would block inherited writes.
    rv.set_int32(v8::PropertyAttribute::NONE.as_u32() as i32);
    v8::Intercepted::kYes
}

// V8 enters this callback only after checking the original iterator,
// length getter and map. The result must be a dense JSArray or a pending
// exception, even for a retired document.
#[unsafe(no_mangle)]
unsafe extern "C" fn moli_static_list_to_array(
    info: &v8::PropertyCallbackInfo<v8::Value>,
    holder: v8::SealedLocal<v8::Object>,
) {
    // SAFETY: The callback runs in the active isolate. The holder is a
    // local handle supplied by V8 for the duration of this call.
    v8::callback_scope!(unsafe scope, info);
    let holder = unsafe { scope.unseal(holder) };
    let length = static_node_list_length(scope, holder);
    let mut entries = Vec::with_capacity(length);
    PageScriptHost::append_primary_query_values(scope, holder, length, &mut entries);
    for index in entries.len() as u32..length as u32 {
        let Some(item) = indexed_node_list_value(scope, holder, index)
            .or_else(|| holder.get_index(scope, index))
        else {
            return;
        };
        entries.push(item);
    }
    let array = v8::Array::new_with_elements(scope, &entries);
    v8::ReturnValue::from_property_callback_info(info).set(array.into());
}

// The indexed interceptor sees the observable length and converted
// fromIndex. Both conversions may have changed the tree or moved the list.
// Resolve the holder only now and never retain a borrow across JS lookups.
#[unsafe(no_mangle)]
unsafe extern "C" fn moli_child_list_index_of(
    info: &v8::PropertyCallbackInfo<()>,
    holder: v8::SealedLocal<v8::Object>,
    needle: v8::SealedLocal<v8::Value>,
    start: u32,
    end: u32,
    actual_length: &mut u32,
) -> u32 {
    // SAFETY: The child-list interceptor supplies live local handles for
    // this call on the active isolate. Neither escapes the callback scope.
    v8::callback_scope!(unsafe scope, info);
    let (holder, needle) = unsafe { (scope.unseal(holder), scope.unseal(needle)) };
    *actual_length = end;
    if start >= end {
        return u32::MAX;
    }
    if live_view_backend(scope, holder).is_none()
        && let Ok(object) = v8::Local::<v8::Object>::try_from(needle)
        && let Some((result, covered)) =
            PageScriptHost::primary_child_index_of(scope, holder, object, start..end)
    {
        // V8 visits any inherited numeric tail. Never rewind past start
        // when fromIndex lies beyond a shortened native list.
        *actual_length = covered;
        return result;
    }
    // A foreign alias, a non-canonical target or a retired document may
    // have different observable identities. V8 has no "decline" result for
    // this interceptor. Preserve HasProperty followed by Get in each step,
    // including mutation and exceptions in an inherited accessor.
    for index in start..end {
        v8::scope!(let iteration, scope);
        match holder.has_index(iteration, index) {
            Some(false) => continue,
            Some(true) => {}
            None => return u32::MAX,
        }
        let Some(item) = holder.get_index(iteration, index) else {
            return u32::MAX;
        };
        if item.strict_equals(needle) {
            return index;
        }
    }
    u32::MAX
}

// V8 has already applied ToLength and ToIntegerOrInfinity to the observable
// properties. Search only the intersection with the actual NodeList. Report
// the end of our range so V8 can still inspect an inherited numeric tail.
#[unsafe(no_mangle)]
unsafe extern "C" fn moli_static_list_index_of(
    info: &v8::PropertyCallbackInfo<()>,
    holder: v8::SealedLocal<v8::Object>,
    needle: v8::SealedLocal<v8::Value>,
    start: u32,
    end: u32,
    actual_length: &mut u32,
) -> u32 {
    // SAFETY: Only the static template's V8 indexOf callback calls here.
    // Its holder and search value are both live handles in this isolate.
    v8::callback_scope!(unsafe scope, info);
    // SAFETY: Both handles come from this call and are consumed before
    // the callback scope exits. No local escapes back into C++.
    let (holder, needle) = unsafe { (scope.unseal(holder), scope.unseal(needle)) };
    let length = static_node_list_length(scope, holder) as u32;
    *actual_length = length.max(start);
    let stop = end.min(length);
    if start >= stop || !needle.is_object() {
        return u32::MAX;
    }
    let range = start..stop;
    if let Ok(object) = v8::Local::<v8::Object>::try_from(needle)
        && let Some(hit) =
            PageScriptHost::static_query_index_of(scope, holder, object, range.clone())
    {
        return hit;
    }
    // A non-canonical wrapper, retained document or numeric snapshot can
    // only be compared reliably using the holder's own realm and getter.
    for index in range {
        v8::scope!(let iteration, scope);
        if indexed_node_list_value(iteration, holder, index)
            .is_some_and(|item| item.strict_equals(needle))
        {
            return index;
        }
    }
    u32::MAX
}

pub(in crate::native_bridge::collections) fn static_handle_collection_indexed_deleter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    let length = static_node_list_length(scope, args.holder());
    if length <= index as usize {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn static_handle_collection_indexed_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Some(value) = indexed_node_list_value(scope, args.holder(), index) else {
        return v8::Intercepted::kNo;
    };
    let Ok(descriptor) = DataPropertyDescriptorDeclaration::new(value, false, true).bind(scope)
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(descriptor.into());
    v8::Intercepted::kYes
}

pub(in crate::native_bridge::collections) fn static_handle_collection_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let length = static_node_list_length(scope, args.holder());
    let keys = (0..length)
        .map(|index| v8::Integer::new_from_unsigned(scope, index as u32).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}
