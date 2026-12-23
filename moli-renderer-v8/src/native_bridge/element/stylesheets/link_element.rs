use super::super::reflection::{
    boolean_attribute_property_getter_from_object_or_detached,
    set_boolean_attribute_property_on_object_or_detached,
};

pub(in crate::native_bridge) fn link_disabled_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(scope, args.this(), "disabled", rv);
}

pub(in crate::native_bridge) fn link_disabled_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(
        scope,
        args.this(),
        "disabled",
        args.get(0),
    );
    rv.set_undefined();
}
