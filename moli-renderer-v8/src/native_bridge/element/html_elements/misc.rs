use super::super::{
    attribute_property_getter_from_object_or_detached, set_dom_string_attribute_property_on_object,
};

macro_rules! body_attr_reflection {
    (
        $getter:ident,
        $setter:ident,
        $attr_name:expr,
        $idl_name:expr,
        $set_attribute:ident $(,)?
    ) => {
        pub(in crate::native_bridge::element) fn $getter<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            rv: v8::ReturnValue<'s, v8::Value>,
        ) {
            attribute_property_getter_from_object_or_detached(scope, args.this(), $attr_name, rv);
        }

        pub(in crate::native_bridge::element) fn $setter<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'s, v8::Value>,
        ) {
            $set_attribute(
                scope,
                args.this(),
                $attr_name,
                args.get(0),
                "HTMLBodyElement",
                $idl_name,
            );
            rv.set_undefined();
        }
    };
}

body_attr_reflection!(
    body_background_getter_function,
    body_background_setter_function,
    "background",
    "background",
    set_dom_string_attribute_property_on_object
);
