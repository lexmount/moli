use crate::webidl;
use moli_webapi::media_capabilities::promises::{
    set_rejected_promise, try_parse_promise_args, type_error_value,
};

#[derive(Default, webidl::WebIdlEnum)]
enum NavigationUi {
    #[default]
    Auto,
    Show,
    Hide,
}

#[derive(Default, webidl::WebIdlEnum)]
enum KeyboardLock {
    #[default]
    None,
    Browser,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "FullscreenOptions")]
struct FullscreenOptions {
    #[webidl(name = "keyboardLock", converter = "enum", default = KeyboardLock::None)]
    _keyboard_lock: KeyboardLock,
    #[webidl(name = "navigationUI", converter = "enum", default = NavigationUi::Auto)]
    _navigation_ui: NavigationUi,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.requestFullscreen")]
struct RequestFullscreenArgs {
    #[webidl(name = "options", dictionary)]
    _options: FullscreenOptions,
}

pub(crate) fn request_fullscreen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Err(error) = try_parse_promise_args::<RequestFullscreenArgs>(scope, &args) {
        set_rejected_promise(scope, &mut rv, error);
        return;
    }
    let Ok((host_ptr, element)) =
        super::node::node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        reject_fullscreen(scope, &mut rv, "The Document is not fully active.");
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(document) = host
        .dom_host()
        .owner_document_handle(element)
        .filter(|&document| host.document_is_fully_active(document))
    else {
        reject_fullscreen(scope, &mut rv, "The Document is not fully active.");
        return;
    };
    let connected = host.dom_host().is_connected(element);
    let policy_denied = connected
        && host
            .document_permissions_policy_for_document_handle(document)
            .is_some_and(|policy| !policy.fullscreen_enabled());
    let activated = host.document_has_transient_user_activation(document);
    let message = if !connected {
        "The element is not connected."
    } else if policy_denied {
        "Fullscreen is disallowed by permissions policy."
    } else if !activated {
        "Fullscreen requires transient user activation."
    } else {
        // The current platform reports fullscreenEnabled=false. A request
        // rejected during admission leaves transient activation available.
        "Fullscreen is not supported on this platform."
    };
    host.queue_fullscreen_error(document, element);
    if policy_denied {
        let url = host.document_url_for_handle(document);
        if let Some(context) =
            super::node::node_owner_document_relevant_context(scope, host_ptr, element)
        {
            let (source, line, column) =
                crate::content_security_policy::current_script_violation_location(scope)
                    .unwrap_or_default();
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::context_bootstrap::notify_reporting_observers(
                scope,
                "permissions-policy-violation",
                url.as_str(),
                serde_json::json!({
                    "featureId": "fullscreen",
                    "sourceFile": (!source.is_empty()).then_some(source),
                    "lineNumber": (line != 0).then_some(line),
                    "columnNumber": (column != 0).then_some(column),
                    "disposition": "enforce",
                    "allowAttribute": null,
                    "srcAttribute": null,
                }),
            );
        }
    }
    reject_fullscreen(scope, &mut rv, message);
}

pub(crate) fn exit_fullscreen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    reject_fullscreen(scope, &mut rv, "The Document has no fullscreen element.");
}

pub(crate) fn document_fullscreen_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_bool(false);
}

pub(crate) fn fullscreen_element_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_null();
}

pub(crate) fn fullscreen_element_setter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
}

fn reject_fullscreen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    message: &str,
) {
    let reason = type_error_value(scope, message);
    set_rejected_promise(scope, rv, reason);
}
