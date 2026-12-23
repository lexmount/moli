use super::super::*;
use crate::native_bridge::element::set_dom_string_attribute_property_on_object;

pub(in crate::native_bridge) fn input_default_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    attribute_property_getter_from_object_or_detached(scope, args.this(), "value", rv);
}

pub(in crate::native_bridge) fn input_default_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_dom_string_attribute_property_on_object(
        scope,
        args.this(),
        "value",
        args.get(0),
        "HTMLInputElement",
        "defaultValue",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn input_default_checked_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(scope, args.this(), "checked", rv);
}

pub(in crate::native_bridge) fn input_default_checked_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    crate::native_bridge::element::reflection::set_boolean_attribute_property_on_object_or_detached(
        scope,
        args.this(),
        "checked",
        args.get(0),
    );
    rv.set_undefined();
}
