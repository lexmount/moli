use super::*;
use crate::util::{throw_type_error, v8str};

fn token_list_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    kind: DomTokenListKind,
) {
    let Some(receiver) = moli_webapi_declare::web_api_object_target(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    let Some(context) = receiver.get_creation_context(scope) else {
        rv.set_undefined();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        rv.set_undefined();
        return;
    };
    if !node_is_element(unsafe { &*runtime_ptr }, handle) {
        rv.set_undefined();
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let token_list =
        runtime
            .native_bridge_mut()
            .wrap_dom_token_list(scope, runtime_ptr, handle, kind);
    match token_list {
        Some(token_list) => rv.set(token_list.into()),
        None => rv.set_null(),
    }
}

fn set_token_list_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    owner: &'static str,
    property: &'static str,
    attribute: &'static str,
) {
    let Some(receiver) = moli_webapi_declare::web_api_object_target(scope, receiver) else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return;
    };
    let Some(units) =
        super::super::reflection::property_dom_string_utf16_value(scope, value, owner, property)
    else {
        return;
    };
    super::super::reflection::set_reflected_attribute_utf16(
        scope,
        runtime_ptr,
        handle,
        attribute,
        units,
    );
}

pub(in crate::native_bridge) fn blocking_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::Blocking);
}

pub(in crate::native_bridge) fn blocking_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(target) = args.this().get(scope, v8str(scope, "blocking").into()) else {
        return;
    };
    let Ok(target) = v8::Local::<v8::Object>::try_from(target) else {
        throw_type_error(scope, "The blocking getter did not return an object.");
        return;
    };
    // [PutForwards=value] passes the original value to the property setter.
    let _ = target.set(scope, v8str(scope, "value").into(), args.get(0));
}

pub(in crate::native_bridge) fn html_rel_list_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::Rel);
}

pub(in crate::native_bridge) fn html_rel_list_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    super::super::forward_token_list_value(scope, args.this(), "relList", args.get(0));
}

pub(in crate::native_bridge) fn svg_rel_list_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_token_list_for_receiver(
        scope,
        args.this(),
        args.get(0),
        "SVGAElement",
        "relList",
        "rel",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn output_html_for_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::HtmlFor);
}

pub(in crate::native_bridge) fn output_html_for_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    super::super::forward_token_list_value(scope, args.this(), "htmlFor", args.get(0));
}

pub(in crate::native_bridge) fn iframe_sandbox_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::Sandbox);
}

pub(in crate::native_bridge) fn iframe_sandbox_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_token_list_for_receiver(
        scope,
        args.this(),
        args.get(0),
        "HTMLIFrameElement",
        "sandbox",
        "sandbox",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn link_sizes_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::Sizes);
}

pub(in crate::native_bridge) fn link_sizes_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    super::super::forward_token_list_value(scope, args.this(), "sizes", args.get(0));
}

pub(in crate::native_bridge) fn media_controls_list_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    token_list_getter(scope, args, rv, DomTokenListKind::Controls);
}

pub(in crate::native_bridge) fn media_controls_list_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    super::super::forward_token_list_value(scope, args.this(), "controlsList", args.get(0));
}
