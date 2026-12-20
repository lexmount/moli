use super::*;
use crate::dom::forms::normalize_textarea_dom_string_value;
use crate::dom::native::DomStringValue;
pub(in crate::native_bridge) use crate::dom_presentation::normalize_textarea_api_value;
use crate::util::utf16_len;
use crate::util::v8_string_from_utf16_units;

pub(crate) fn text_control_value(runtime: &PageScriptHost, handle: DomHandle) -> String {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return String::new();
    };
    if element.is_html_input() {
        return element.input_value();
    }
    if element.is_html_textarea() {
        return crate::dom_presentation::textarea_value_from_dom(
            runtime.dom_host(),
            handle,
            element,
        );
    }
    String::new()
}

pub(super) fn text_control_value_dom_string(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> DomStringValue {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return DomStringValue::default();
    };
    if element.is_html_input() {
        return element.input_value_dom_string();
    }
    if element.is_html_textarea() && element.input_value_dirty() {
        return normalize_textarea_dom_string_value(&element.input_value_dom_string());
    }
    text_control_value(runtime, handle).into()
}

pub(super) fn clamp_text_control_offset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    offset: u32,
) -> u32 {
    let len = utf16_len(&text_control_value(runtime, handle)) as u32;
    offset.min(len)
}

pub(crate) fn is_text_control(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.is_html_textarea()
                || (element.is_html_input()
                    && (element.input_type().supports_text_length_validation()
                        || element.input_type() == InputType::Number))
        })
}

pub(super) fn supports_variable_length_selection(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.is_html_textarea()
                || (element.is_html_input()
                    && element.input_type().supports_variable_length_selection())
        })
}

pub(in crate::native_bridge) fn textarea_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = textarea_getter_receiver(scope, args.this(), "value") else {
        rv.set_null();
        return;
    };
    let value = text_control_value_dom_string(unsafe { &*runtime_ptr }, handle);
    let Some(value) = v8_string_from_utf16_units(scope, &value.utf16_units()) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn textarea_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = textarea_setter_receiver(scope, args.this(), "value") else {
        rv.set_undefined();
        return;
    };
    let Some(next_value) = form_dom_string_property_utf16_value(
        scope,
        args.get(0),
        "HTMLTextAreaElement",
        "value",
        true,
    ) else {
        return;
    };
    let next_value = normalize_textarea_dom_string_value(&next_value);
    let previous_value = text_control_value_dom_string(unsafe { &*runtime_ptr }, handle);
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_input_value(handle, next_value);
    let current_value = text_control_value_dom_string(runtime, handle);
    if current_value != previous_value {
        let end = current_value.utf16_units().len() as u32;
        let _ = runtime.set_selection_range(handle, end, end);
    }
    rv.set_undefined();
}
