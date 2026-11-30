use std::{convert::TryFrom, ffi::c_void};

use anyhow::anyhow;

use crate::dom::NodeId;
use anyhow::Result;
use moli_webapi_declare::WebApiObject;

use super::{
    document_runtime::DomHandle,
    native_bridge::PageScriptHost,
    util::{v8_string, v8str},
};
use crate::{context_bootstrap::CHILD_BROWSING_CONTEXT_HANDLE_SLOT, util::get_private_value};

#[derive(WebApiObject)]
#[webapi(plain)]
struct HostBindingsDeclaration<'scope> {
    external: v8::Local<'scope, v8::External>,

    #[webapi(
        method = "__moliHostResolveInternalNodeReference",
        callback = host_resolve_internal_node_reference_callback,
        data = self.external,
        readonly,
        dont_delete
    )]
    resolve_internal_node_reference: (),
    #[webapi(
        method = "__moliHostResolveInternalInspectorValueReference",
        callback = host_resolve_internal_inspector_value_reference_callback,
        data = self.external,
        readonly,
        dont_delete
    )]
    resolve_internal_inspector_value_reference: (),
    #[webapi(
        method = "__moliHostResolveBackendNodeIdForObject",
        callback = host_resolve_backend_node_id_for_object_callback,
        data = self.external
    )]
    resolve_backend_node_id_for_object: (),
    #[webapi(
        method = "__moliHostChildFrameOwnerBackendNodeIdForWindow",
        callback = host_child_frame_owner_backend_node_id_for_window_callback,
        data = self.external
    )]
    child_frame_owner_backend_node_id_for_window: (),
    #[webapi(
        method = "__moliHostLightweightPopupIdForObject",
        callback = host_lightweight_popup_id_for_object_callback,
        data = self.external
    )]
    lightweight_popup_id_for_object: (),
    #[webapi(
        method = "__moliHostBidiWindowRemoteValue",
        callback = host_bidi_window_remote_value_callback,
        data = self.external,
        readonly,
        dont_delete
    )]
    bidi_window_remote_value: (),
}

pub(super) fn install_host_bindings(
    scope: &mut v8::PinScope<'_, '_>,
    context_host: &mut PageScriptHost,
) -> Result<()> {
    let external = v8::External::new(scope, context_host as *mut PageScriptHost as *mut c_void);
    let global = scope.get_current_context().global(scope);
    HostBindingsDeclaration::new(external)
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize host bindings: {error}"))
}

fn context_host_ptr_from_callback_data(
    data: v8::Local<'_, v8::Value>,
) -> std::result::Result<*mut PageScriptHost, String> {
    let external = v8::Local::<v8::External>::try_from(data)
        .map_err(|_| "host callback missing external context data".to_owned())?;
    let host_ptr = external.value() as *mut PageScriptHost;
    if host_ptr.is_null() {
        return Err("host callback context pointer was null".to_owned());
    }

    Ok(host_ptr)
}

fn callback_value_internal_node_reference_token(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    const JS_MAX_SAFE_INTEGER_TOKEN: f64 = ((1_u64 << 53) - 1) as f64;

    let number = value.number_value(scope)?;
    if !number.is_finite()
        || number <= 0.0
        || number > JS_MAX_SAFE_INTEGER_TOKEN
        || number.fract() != 0.0
    {
        return None;
    }

    Some(number as u64)
}

fn set_wrapped_handle_or_null(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    host_ptr: *mut PageScriptHost,
    handle: Option<DomHandle>,
) {
    let Some(handle) = handle else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    match host
        .native_bridge_mut()
        .wrap_handle(scope, host_ptr, handle)
    {
        Some(node) => rv.set(node.into()),
        None => rv.set_null(),
    }
}

fn host_child_frame_owner_backend_node_id_for_window_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(owner_node_id) = child_frame_owner_node_id_from_window(scope, args.get(0)) else {
        rv.set_null();
        return;
    };
    let Ok(host_ptr) = context_host_ptr_from_callback_data(args.data()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(backend_node_id) = host.renderer_backend_node_id_for_live_handle(owner_node_id) else {
        rv.set_null();
        return;
    };
    rv.set(v8::Number::new(scope, backend_node_id as f64).into());
}

fn child_frame_owner_node_id_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<NodeId> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let handle_index = get_private_value(scope, object, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)?
        .number_value(scope)?;
    if !handle_index.is_finite() || handle_index < 0.0 || handle_index.fract() != 0.0 {
        return None;
    }
    Some(NodeId::new(handle_index as usize))
}

fn host_lightweight_popup_id_for_object_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(object) = args.get(0).to_object(scope) else {
        rv.set_null();
        return;
    };
    let popup_id =
        crate::native_bridge::lightweight_popup_id_from_window(scope, object).or_else(|| {
            let context = object.get_creation_context(scope)?;
            context.get_slot::<crate::util::MainDefaultWindowContext>()?;
            if object != context.global(scope) {
                return None;
            }
            let host = crate::util::context_host_ptr_from_context_slot(context)?;
            unsafe { &*host }
                .auxiliary_window()
                .map(|window| window.id())
        });
    let Some(popup_id) = popup_id else {
        rv.set_null();
        return;
    };
    if let Some(value) = v8_string(scope, &popup_id.to_string()) {
        rv.set(value.into());
    } else {
        rv.set_null();
    }
}

fn host_bidi_window_remote_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let global = scope.get_current_context().global(scope);
    if args.get(0).strict_equals(global.into()) {
        let result = v8::Object::new(scope);
        let _ = result.set(
            scope,
            v8str(scope, "__moliBidiRemoteValue").into(),
            v8::Boolean::new(scope, true).into(),
        );
        let Some(window_type) = v8_string(scope, "window") else {
            rv.set_null();
            return;
        };
        let _ = result.set(scope, v8str(scope, "type").into(), window_type.into());
        let _ = result.set(
            scope,
            v8str(scope, "targetWindow").into(),
            v8::Boolean::new(scope, true).into(),
        );
        rv.set(result.into());
        return;
    }

    let Some(owner_node_id) = child_frame_owner_node_id_from_window(scope, args.get(0)) else {
        rv.set_null();
        return;
    };
    let Ok(host_ptr) = context_host_ptr_from_callback_data(args.data()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(frame_id) = host.child_browsing_context_frame_id_by_owner_node_id(owner_node_id)
    else {
        rv.set_null();
        return;
    };

    let result = v8::Object::new(scope);
    let _ = result.set(
        scope,
        v8str(scope, "__moliBidiRemoteValue").into(),
        v8::Boolean::new(scope, true).into(),
    );
    let Some(window_type) = v8_string(scope, "window") else {
        rv.set_null();
        return;
    };
    let _ = result.set(scope, v8str(scope, "type").into(), window_type.into());
    let Some(context) = v8_string(scope, &frame_id) else {
        rv.set_null();
        return;
    };
    let _ = result.set(scope, v8str(scope, "context").into(), context.into());
    rv.set(result.into());
}

fn host_resolve_internal_node_reference_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(host_ptr) = context_host_ptr_from_callback_data(args.data()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let handle = callback_value_internal_node_reference_token(scope, args.get(0))
        .and_then(|token| host.take_internal_node_reference(token));
    set_wrapped_handle_or_null(scope, &mut rv, host_ptr, handle);
}

fn host_resolve_internal_inspector_value_reference_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(host_ptr) = context_host_ptr_from_callback_data(args.data()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let value = callback_value_internal_node_reference_token(scope, args.get(0))
        .and_then(|token| host.take_internal_inspector_value_reference(scope, token));
    rv.set(value.unwrap_or_else(|| v8::null(scope).into()));
}

fn host_resolve_backend_node_id_for_object_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(host_ptr) = context_host_ptr_from_callback_data(args.data()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(handle) = crate::native_bridge::callback_value_dom_handle(scope, args.get(0)) else {
        rv.set_null();
        return;
    };
    let Some(backend_node_id) = host.renderer_backend_node_id_for_live_handle(handle) else {
        rv.set_null();
        return;
    };
    rv.set(v8::Number::new(scope, backend_node_id as f64).into());
}
