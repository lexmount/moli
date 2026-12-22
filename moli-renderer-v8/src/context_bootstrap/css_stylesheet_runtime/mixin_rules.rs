use crate::live_stylesheet::NativeStylesheetRule;
use moli_v8_util::v8_string;
use moli_webapi::interfaces as web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;
use style::{
    shared_lock::SharedRwLock,
    stylesheets::{CssRule, MixinPrelude, MixinRule},
};
use style_traits::ToCss;

use super::{function_rules::return_parameters, with_css_rule_native_binding};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSMixinRule, enumerable)]
pub(super) struct CssMixinRulePrototypeDeclaration {
    #[webapi(accessor_property, getter = mixin_name)]
    name: (),
    #[webapi(method = "getParameters", callback = mixin_parameters, length = 0)]
    parameters: (),
    #[webapi(accessor_property, getter = mixin_contents)]
    contents: (),
}

macro_rules! apply_rule {
    ($declaration:ident, $interface:ident) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable)]
        pub(super) struct $declaration {
            #[webapi(accessor_property, getter = mixin_name)]
            name: (),
            #[webapi(method = "getArguments", callback = apply_arguments, length = 0)]
            arguments: (),
        }
    };
}

apply_rule!(
    CssApplyStatementRulePrototypeDeclaration,
    CSSApplyStatementRule
);
apply_rule!(CssApplyBlockRulePrototypeDeclaration, CSSApplyBlockRule);

fn read_mixin<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&MixinRule, &SharedRwLock) -> Option<T>,
) -> Option<T> {
    with_css_rule_native_binding(scope, receiver, |binding| {
        let NativeStylesheetRule::Css(CssRule::Mixin(rule)) = binding.native_rule() else {
            return None;
        };
        read(rule, binding.shared_lock())
    })?
}

fn mixin_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = read_mixin(scope, args.this(), |rule, _| match &rule.prelude {
        MixinPrelude::Definition(name, _) | MixinPrelude::Apply(name, _) => {
            Some(name.to_css_string())
        }
        MixinPrelude::Contents => None,
    });
    if let Some(name) = name.and_then(|name| v8_string(scope, &name)) {
        rv.set(name.into());
    }
}

fn mixin_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parameters) = read_mixin(scope, args.this(), |rule, _| match &rule.prelude {
        MixinPrelude::Definition(_, parameters) => Some(parameters.clone()),
        _ => None,
    }) else {
        return;
    };
    return_parameters(scope, &parameters, rv);
}

fn mixin_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(contents) = read_mixin(scope, args.this(), |rule, lock| {
        Some(rule.has_contents(&lock.read()))
    }) {
        rv.set_bool(contents);
    }
}

fn apply_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(arguments) = read_mixin(scope, args.this(), |rule, _| match &rule.prelude {
        MixinPrelude::Apply(_, arguments) => Some(arguments.clone()),
        _ => None,
    }) else {
        return;
    };
    let mut values = Vec::with_capacity(arguments.len());
    for argument in arguments {
        let text = argument.as_ref().map_or("", |value| value.css_text());
        let Some(value) = v8_string(scope, text) else {
            return;
        };
        values.push(value.into());
    }
    rv.set(v8::Array::new_with_elements(scope, &values).into());
}
