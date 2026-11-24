use moli_webapi_declare::WebApiFunctionTemplate;
use moli_webapi_declare::web_api_object_target;

use crate::{
    document_runtime::EventTargetHandle,
    native_bridge::{OwnerDispatchScope, PageScriptHost},
    util::{v8_string, v8str},
    web_api_interfaces,
};

use super::super::super::node::node_runtime_and_handle_from_object_or_detached;
use super::shared::{
    EventAttributeHandlerContext, compile_event_attribute_handler_for_owner_with_context,
};

// Keep the parser's reflected handler names and both interface bindings in
// one declaration. Each accessor validates its own native interface before
// the shared callback resolves the receiver's Window.
macro_rules! declare_body_window_event_handlers {
    ($($name:ident),+ $(,)?) => {
        const BODY_OR_FRAMESET_WINDOW_EVENT_HANDLER_PROPERTIES: &[&str] = &[
            $(stringify!($name)),+
        ];

        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::HTMLBodyElement, enumerable, signature)]
        pub(in crate::native_bridge::element) struct HtmlBodyWindowEventHandlersDeclaration {
            $(#[webapi(
                accessor_property,
                getter = body_window_event_handler_getter_function,
                setter = body_window_event_handler_setter_function,
                data = v8str(scope, stringify!($name))
            )]
            $name: (),)+
        }

        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::HTMLFrameSetElement, enumerable, signature)]
        pub(in crate::native_bridge::element) struct HtmlFrameSetWindowEventHandlersDeclaration {
            $(#[webapi(
                accessor_property,
                getter = body_window_event_handler_getter_function,
                setter = body_window_event_handler_setter_function,
                data = v8str(scope, stringify!($name))
            )]
            $name: (),)+
        }
    };
}

declare_body_window_event_handlers!(
    onblur,
    onerror,
    onfocus,
    onload,
    onresize,
    onscroll,
    onafterprint,
    onbeforeprint,
    onbeforeunload,
    ongamepadconnected,
    ongamepaddisconnected,
    onhashchange,
    onlanguagechange,
    onmessage,
    onmessageerror,
    onoffline,
    ononline,
    onpagehide,
    onpagereveal,
    onpageshow,
    onpageswap,
    onpopstate,
    onrejectionhandled,
    onstorage,
    onunhandledrejection,
    onunload,
);

pub(super) fn body_or_frameset_window_event_handler_properties()
-> impl Iterator<Item = &'static str> {
    BODY_OR_FRAMESET_WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .copied()
}

pub(crate) fn body_or_frameset_reflects_window_event_type(event_type: &str) -> bool {
    body_or_frameset_window_event_handler_properties()
        .any(|name| name.strip_prefix("on") == Some(event_type))
}

fn body_window_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = handler_name_from_data(scope, args.data()) else {
        rv.set_null();
        return;
    };
    let Some(event_type) = handler_name.strip_prefix("on") else {
        rv.set_null();
        return;
    };
    let Some((runtime_ptr, handle)) = web_api_object_target(scope, args.this())
        .and_then(|object| node_runtime_and_handle_from_object_or_detached(scope, object).ok())
    else {
        rv.set_null();
        return;
    };
    let value = match super::body_or_frameset_window_owner(unsafe { &*runtime_ptr }, handle) {
        Some(OwnerDispatchScope::Top) => {
            resolve_window_event_handler_content_attribute(scope, runtime_ptr, event_type)
        }
        Some(OwnerDispatchScope::Child(child_handle)) => unsafe { &mut *runtime_ptr }
            .child_window_event_handler_property_value(scope, child_handle, &handler_name),
        Some(OwnerDispatchScope::LightweightPopup(popup_id)) => unsafe { &mut *runtime_ptr }
            .lightweight_popup_event_handler_property_value(scope, popup_id, &handler_name),
        None => None,
    };
    match value {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

fn body_window_event_handler_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = handler_name_from_data(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let Some(event_type) = handler_name.strip_prefix("on") else {
        rv.set_undefined();
        return;
    };
    let Some((runtime_ptr, handle)) = web_api_object_target(scope, args.this())
        .and_then(|object| node_runtime_and_handle_from_object_or_detached(scope, object).ok())
    else {
        rv.set_undefined();
        return;
    };
    let handler = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    match super::body_or_frameset_window_owner(unsafe { &*runtime_ptr }, handle) {
        Some(OwnerDispatchScope::Top) => unsafe { &mut *runtime_ptr }
            .set_registered_event_handler_property(
                scope,
                EventTargetHandle::Window,
                event_type,
                handler,
            ),
        Some(OwnerDispatchScope::Child(child_handle)) => {
            unsafe { &mut *runtime_ptr }.set_child_window_event_handler_property(
                scope,
                child_handle,
                &handler_name,
                handler,
            );
        }
        Some(OwnerDispatchScope::LightweightPopup(popup_id)) => unsafe { &mut *runtime_ptr }
            .set_lightweight_popup_event_handler_property(scope, popup_id, &handler_name, handler),
        None => {}
    }
    rv.set_undefined();
}

pub(crate) fn resolve_window_event_handler_content_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let runtime = unsafe { &mut *runtime_ptr };
    let target = EventTargetHandle::Window;
    runtime.ensure_inline_handlers(target);
    if let Some(value) = runtime.registered_event_handler_property_value(scope, target, event_type)
    {
        return Some(value);
    }
    super::compile_inline_handler(scope, runtime_ptr, target, event_type).map(Into::into)
}

pub(crate) fn compile_body_window_event_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    window_owner: OwnerDispatchScope,
    handler: &crate::host::UncompiledEventHandler,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let runtime = unsafe { &*runtime_ptr };
    let base_url = match window_owner {
        OwnerDispatchScope::Top => runtime.document_base_url_for_handle(runtime.document_handle()),
        OwnerDispatchScope::Child(handle) => runtime.child_browsing_context_base_url(handle)?,
        OwnerDispatchScope::LightweightPopup(popup_id) => {
            runtime.lightweight_popup_request_base_url(scope, popup_id)?
        }
    };
    compile_window_event_attribute_handler(
        scope,
        runtime_ptr,
        window_owner,
        &base_url,
        handler,
        event_type,
    )
}

pub(crate) fn compile_window_event_attribute_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    window_owner: OwnerDispatchScope,
    base_url: &url::Url,
    handler: &crate::host::UncompiledEventHandler,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let handler_name = format!("on{event_type}");
    let argument_names: &[&str] = if event_type == "error" {
        &["event", "source", "lineno", "colno", "error"]
    } else {
        &["event"]
    };
    let arguments = argument_names
        .iter()
        .filter_map(|name| v8_string(scope, name))
        .collect::<Vec<_>>();
    if arguments.len() != argument_names.len() {
        return None;
    }
    let runtime = unsafe { &*runtime_ptr };
    // Lightweight popups share a V8 context with their opener. A body handler
    // has only its Window in scope, even if the source element was adopted.
    let extensions = match window_owner {
        OwnerDispatchScope::LightweightPopup(popup_id) => {
            vec![runtime.lightweight_popup_window(scope, popup_id)?]
        }
        OwnerDispatchScope::Top | OwnerDispatchScope::Child(_) => Vec::new(),
    };
    let handler = compile_event_attribute_handler_for_owner_with_context(
        scope,
        runtime_ptr,
        EventAttributeHandlerContext {
            owner: window_owner,
            element: None,
            base_url,
        },
        handler,
        &arguments,
        &extensions,
    )?;
    if let Some(name) = v8_string(scope, &handler_name) {
        handler.set_name(name);
    }
    Some(handler)
}

fn handler_name_from_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<String> {
    v8::Local::<v8::String>::try_from(data)
        .ok()
        .map(|name| name.to_rust_string_lossy(scope))
}
