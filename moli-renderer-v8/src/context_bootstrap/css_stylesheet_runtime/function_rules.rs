use crate::live_stylesheet::{
    FunctionDescriptorMutation, NativeStylesheetRule, StylesheetRuleWrapperBinding,
};
use moli_v8_util::{get_private_value, set_private_value, v8_string};
use moli_webapi::css_declarations::build_lightweight_css_function_descriptors;
use moli_webapi::interfaces as web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use style::stylesheets::{
    CssRule, CssRuleType, FunctionDeclarations, Namespaces,
    function_rule::{FunctionRule, FunctionSignature},
};
use style_traits::ToCss;

use super::{
    CSS_AT_RULE_STYLE_OBJECT_SLOT, CSS_RULE_PARENT_RULE_SLOT, CSS_RULE_PARENT_STYLE_SHEET_SLOT,
    CssRuleInsertError, css_rule_attached_native_path,
    css_rule_current_stylo_rule_type_from_object, css_rule_isolated_binding,
    css_rule_native_css_text, css_style_sheet_live_stylesheet, cssom_dom_string_property_value,
    get_private_object, sync_css_style_sheet_change, with_css_rule_native_binding,
};

const DESCRIPTOR_RULE_SLOT: &str = "__moliCssFunctionDescriptorRule";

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
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(signature) = function_signature(scope, args.this()) else {
        return;
    };
    let mut objects = Vec::with_capacity(signature.parameters.len());
    for parameter in &signature.parameters {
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
    let style = function_descriptors_style_object(scope, args.this());
    mutate_function_descriptors(
        scope,
        style,
        args.this(),
        FunctionDescriptorMutation::Replace(&text),
    );
}

fn function_descriptors_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let style = build_lightweight_css_function_descriptors(scope);
    set_private_value(scope, style, DESCRIPTOR_RULE_SLOT, rule.into());
    set_private_value(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT, style.into());
    refresh_function_descriptor_indices(scope, style, rule);
    style
}

pub(crate) fn function_descriptor_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, style, DESCRIPTOR_RULE_SLOT)?
        .try_into()
        .ok()
}

pub(crate) fn function_declaration_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> String {
    css_rule_native_css_text(scope, rule).unwrap_or_default()
}

pub(crate) fn function_declarations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<FunctionDeclarations> {
    with_css_rule_native_binding(
        scope,
        rule,
        StylesheetRuleWrapperBinding::function_declarations,
    )?
}

pub(crate) fn mutate_function_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    rule: v8::Local<'s, v8::Object>,
    mutation: FunctionDescriptorMutation<'_>,
) {
    if let Some(sheet) = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        && let Some(path) = css_rule_attached_native_path(scope, rule, sheet)
        && let Some(stylesheet) = css_style_sheet_live_stylesheet(scope, sheet)
    {
        if !stylesheet.mutate_function_declarations(&path, mutation) {
            return;
        }
        sync_css_style_sheet_change(scope, sheet);
    } else {
        let Some(binding) = css_rule_isolated_binding(scope, rule) else {
            return;
        };
        let NativeStylesheetRule::Css(CssRule::FunctionDeclarations(block)) = binding.native_rule()
        else {
            return;
        };
        let lock = binding.shared_lock();
        let mut declarations = block.read_with(&lock.read()).clone();
        if !binding.detached_parser_context(
            CssRuleType::Function,
            &Namespaces::default(),
            |context| mutation.apply(context, &mut declarations),
        ) {
            return;
        }
        *block.write_with(&mut lock.write()) = declarations;
    }
    refresh_function_descriptor_indices(scope, style, rule);
}

fn refresh_function_descriptor_indices<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    rule: v8::Local<'s, v8::Object>,
) {
    if let Some(declarations) = function_declarations(scope, rule) {
        let names = declarations
            .descriptors
            .iter()
            .map(|(name, _)| name.name())
            .collect::<Vec<_>>();
        crate::detached_css_style::sync_function_descriptor_indices(scope, style, &names);
    }
}
