use super::*;
use crate::native_bridge::element::StyleMapValue;
use crate::web_api_interfaces;

impl StyleMapValue {
    pub(super) fn bind<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        match self {
            Self::Simple(value) => value.bind(scope),
            Self::Unparsed(segments) => unparsed::from_native(scope, segments),
        }
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValuePrototypeDeclaration {
    #[webapi(method = "toString", callback = css_style_value_to_string_callback, length = 0)]
    to_string: (),
}

pub(super) fn install_typed_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "CSSStyleValue" {
        let prototype = template.prototype_template(scope);
        CssStyleValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    } else {
        moli_webapi::css_values::install_typed_value_template_bindings(
            scope,
            template,
            interface_name,
        );
    }
}

fn css_style_value_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if web_api_interfaces::CSSUnparsedValue::is_instance(scope, args.this()) {
        if let Some(text) = unparsed::serialize(scope, args.this())
            && let Some(text) = v8_string(scope, &text)
        {
            rv.set(text.into());
        }
        return;
    }
    moli_webapi::css_values::css_style_value_to_string_callback(scope, args, rv);
}
