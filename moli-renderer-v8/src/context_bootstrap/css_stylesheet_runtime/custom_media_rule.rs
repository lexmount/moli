use style::stylesheets::CustomMediaCondition;

use super::*;
use crate::web_api_interfaces;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSCustomMediaRule, enumerable, signature)]
pub(super) struct CssCustomMediaRulePrototypeDeclaration {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = query_getter)]
    query: (),
}

fn name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(name) = with_css_rule_native_binding(scope, args.this(), |binding| {
        Some(binding.custom_media_rule()?.name.0.to_string())
    })
    .flatten()
    {
        rv.set(v8_dynamic_string_value(scope, &name));
    }
}

fn query_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let rule = args.this();
    if let Some(list) = get_private_value(scope, rule, CSS_CUSTOM_MEDIA_RULE_QUERY_SLOT) {
        rv.set(list);
        return;
    }
    let Some(binding) = css_rule_native_binding(scope, rule) else {
        return;
    };
    let Some(native) = binding.custom_media_rule() else {
        return;
    };
    match &native.condition {
        CustomMediaCondition::True => rv.set_bool(true),
        CustomMediaCondition::False => rv.set_bool(false),
        CustomMediaCondition::MediaList(_) => {
            let list = build_media_list_object(scope, rule);
            set_private_value(scope, rule, CSS_CUSTOM_MEDIA_RULE_QUERY_SLOT, list.into());
            rv.set(list.into());
        }
    }
}
