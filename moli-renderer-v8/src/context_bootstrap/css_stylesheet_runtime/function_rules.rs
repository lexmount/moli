use crate::detached_css_style::build_lightweight_css_function_descriptors;
use crate::live_stylesheet::StylesheetRuleWrapperBinding;
use moli_v8_util::{set_private_value, v8_string};
use moli_webapi::interfaces as web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use style::stylesheets::{
    CssRule, CssRuleType, Namespaces,
    function_rule::{FunctionParameter, FunctionRule, FunctionSignature},
};
use style_traits::ToCss;

use super::{
    CSS_AT_RULE_STYLE_OBJECT_SLOT, CSS_RULE_PARENT_RULE_SLOT, CssRuleInsertError,
    css_rule_current_stylo_rule_type_from_object, cssom_dom_string_property_value,
    get_private_object, replace_rule_style_css_text, with_css_rule_native_binding,
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSFunctionRule, enumerable)]
pub(super) struct CssFunctionRulePrototypeDeclaration {
    #[webapi(accessor_property, getter = css_function_rule_name)]
    name: (),
    #[webapi(accessor_property, getter = css_function_rule_return_type)]
    return_type: (),
    #[webapi(method = "getParameters", callback = css_function_rule_parameters, length = 0)]
    parameters: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSFunctionDeclarations, enumerable)]
pub(super) struct CssFunctionDeclarationsPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = css_function_declarations_style,
        setter = set_css_function_declarations_style
    )]
    style: (),
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct FunctionParameterObject {
    name: String,
    #[webapi(name = "type")]
    syntax: String,
    #[webapi(name = "defaultValue")]
    default_value: Option<String>,
}

fn function_signature<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<FunctionSignature> {
    with_css_rule_native_binding(
        scope,
        rule,
        StylesheetRuleWrapperBinding::function_signature,
    )?
}

pub(super) fn containing_function_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut current = Some(rule);
    while let Some(ancestor) = current {
        if css_rule_current_stylo_rule_type_from_object(scope, ancestor)
            == Some(CssRuleType::Function)
        {
            return Some(ancestor);
        }
        current = get_private_object(scope, ancestor, CSS_RULE_PARENT_RULE_SLOT);
    }
    None
}

pub(super) fn parse_detached_function_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    function: v8::Local<'s, v8::Object>,
    parent: &StylesheetRuleWrapperBinding,
    namespaces: &Namespaces,
    text: &str,
) -> Result<CssRule, CssRuleInsertError> {
    let signature = function_signature(scope, function).ok_or(CssRuleInsertError::InvalidState)?;
    parent.detached_parser_context(CssRuleType::Function, namespaces, |context| {
        FunctionRule::parse_conditional_rule(
            context,
            parent.shared_lock(),
            &signature.return_type,
            &mut style::values::Parser::new(text),
        )
        .map_err(|_| CssRuleInsertError::Syntax)
    })
}

fn css_function_rule_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(signature) = function_signature(scope, args.this()) else {
        return;
    };
    if let Some(name) = v8_string(scope, signature.name.0.as_ref()) {
        rv.set(name.into());
    }
}

fn css_function_rule_return_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(signature) = function_signature(scope, args.this()) else {
        return;
    };
    if let Some(syntax) = v8_string(scope, &signature.return_type.to_css_string()) {
        rv.set(syntax.into());
    }
}

fn css_function_rule_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(signature) = function_signature(scope, args.this()) else {
        return;
    };
    return_parameters(scope, &signature.parameters, rv);
}

pub(super) fn return_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parameters: &[FunctionParameter],
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let mut objects = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        let parameter = FunctionParameterObject {
            name: parameter.name.0.to_string(),
            syntax: parameter.syntax.to_css_string(),
            default_value: parameter
                .default_value
                .as_ref()
                .map(|value| value.css_text().to_owned()),
        };
        let Ok(object) = parameter.bind(scope) else {
            return;
        };
        objects.push(object.into());
    }
    rv.set(v8::Array::new_with_elements(scope, &objects).into());
}

fn css_function_declarations_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(function_descriptors_style_object(scope, args.this()).into());
}

fn set_css_function_declarations_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSFunctionDescriptors", "cssText")
    else {
        return;
    };
    replace_rule_style_css_text(scope, args.this(), &text);
}

fn function_descriptors_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSFunctionDeclarations has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_function_descriptors(scope);
    crate::detached_css_style::bind_style_declaration_to_rule(scope, style, rule);
    set_private_value(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT, style.into());
    style
}
