use super::super::{BridgeHandle, PageScriptHost, ReflectorId, bridge_handle_from_object};
use super::NativeDomBridge;
use crate::{
    document_runtime::DomHandle,
    dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT,
    util::{get_private_object, serialize_v8_array},
};

/// Returns the canonical JavaScript identity exposed for a native node.
///
/// `NativeDomBridge::wrap_handle` owns the current-realm implementation object.
/// Web API results must additionally honor an existing foreign/detached pairing,
/// so callers use this function instead of choosing an identity policy.
pub(crate) fn set_wrapped_handle_or_null(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    handle: Option<DomHandle>,
) {
    let Some(handle) = handle else {
        rv.set_null();
        return;
    };
    match wrapped_handle_value(scope, runtime_ptr, handle) {
        Some(node) => rv.set(node),
        None => rv.set_null(),
    }
}

pub(crate) fn set_wrapped_handle_or_null_for_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'_, v8::Object>,
    handle: Option<DomHandle>,
) {
    let Some(handle) = handle else {
        rv.set_null();
        return;
    };
    match wrapped_handle_value_for_receiver(scope, runtime_ptr, receiver, handle) {
        Some(node) => rv.set(node),
        None => rv.set_null(),
    }
}

pub(crate) fn wrapped_handle_value_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'_, v8::Object>,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Value>> {
    let receiver = v8::Local::new(scope, receiver);
    let receiver =
        if receiver.is_proxy() && crate::web_api_interfaces::Node::is_instance(scope, receiver) {
            crate::native_bridge::document::canonical_detached_node_object(scope, receiver)?
        } else {
            receiver
        };
    let mut context = receiver.get_creation_context(scope)?;
    // For an adopted facade, resolve relatives in the same native world
    // as its children. The generic cross-Page bridge uses the main world.
    if crate::dom_parser::ForeignNodeKey::exists(scope)
        && crate::util::context_host_ptr_from_context_slot(context) != Some(runtime_ptr)
        && crate::web_api_interfaces::Node::is_instance(scope, receiver)
    {
        context =
            crate::native_bridge::node::node_collection_context(scope, runtime_ptr, receiver)?
                .owner;
    }
    if context == scope.get_current_context() {
        return wrapped_handle_value(scope, runtime_ptr, handle);
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    wrapped_handle_value(scope, runtime_ptr, handle)
}

pub(crate) fn wrapped_handle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Value>> {
    let live = {
        let runtime = unsafe { &mut *runtime_ptr };
        runtime
            .native_bridge_mut()
            .wrap_handle(scope, runtime_ptr, handle)?
    };
    // Both a direct foreign alias and the owner document's association
    // are installed through the same key. Until it exists there is no
    // detached owner to resolve and no second ID or wrapper lookup.
    if !crate::dom_parser::ForeignNodeKey::exists(scope) {
        return Some(live.into());
    }
    if let Some(foreign) = get_private_object(scope, live, DOM_PARSER_FOREIGN_NODE_SLOT) {
        return Some(foreign.into());
    }
    let detached_owner = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(handle)
        .and_then(|owner_document| {
            crate::native_bridge::document::paired_detached_native_object_for_handle(
                scope,
                runtime_ptr,
                owner_document,
            )
        });
    if detached_owner.is_some() {
        return crate::native_bridge::document::detached_native_object_for_handle(
            scope,
            runtime_ptr,
            handle,
        )
        .map(Into::into);
    }
    Some(live.into())
}

pub(crate) fn set_wrapped_handle_array(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    handles: &[DomHandle],
) {
    let mut values = Vec::with_capacity(handles.len());
    for handle in handles.iter().copied() {
        let Some(node) = wrapped_handle_value(scope, runtime_ptr, handle) else {
            rv.set_null();
            return;
        };
        values.push(node);
    }
    let array =
        serialize_v8_array(scope, values.as_slice()).unwrap_or_else(|| v8::Array::new(scope, 0));
    rv.set(array.into());
}

pub(crate) fn runtime_ptr_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> std::result::Result<*mut PageScriptHost, String> {
    // Internal command bridges are not platform objects.
    host_at(scope, object, 0)
}

pub(crate) fn wrapper_runtime_ptr(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> std::result::Result<*mut PageScriptHost, String> {
    host_at(scope, object, crate::native_bridge::WRAPPER_HOST_FIELD)
}

fn host_at(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    field: usize,
) -> std::result::Result<*mut PageScriptHost, String> {
    let value = object
        .get_internal_field(scope, field)
        .ok_or_else(|| "native bridge object missing runtime field".to_owned())?;
    let external = v8::Local::<v8::External>::try_from(value)
        .map_err(|_| "native bridge runtime field was not an External".to_owned())?;
    let runtime_ptr = external.value() as *mut PageScriptHost;
    if runtime_ptr.is_null() {
        return Err("native bridge runtime pointer was null".to_owned());
    }
    Ok(runtime_ptr)
}

pub(crate) fn callback_arg_dom_handle(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    index: i32,
) -> Option<DomHandle> {
    callback_value_dom_handle(scope, args.get(index))
}

pub(crate) fn callback_value_dom_handle(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<DomHandle> {
    if value.is_null_or_undefined() {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let (_, handle) = bridge_handle_from_object(scope, object).ok()?;
    match handle {
        BridgeHandle::Node(handle) => Some(handle),
        BridgeHandle::Window
        | BridgeHandle::ClassList(_, _)
        | BridgeHandle::Dataset(_)
        | BridgeHandle::Style(_)
        | BridgeHandle::ComputedStyle(_, _) => None,
    }
}

impl NativeDomBridge {
    pub(in crate::native_bridge) fn bridge_handle(
        &self,
        reflector_id: ReflectorId,
    ) -> Option<BridgeHandle> {
        self.identity.bridge_handle(reflector_id)
    }
}
