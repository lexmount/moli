use super::escape::css_escape_callback;
use super::lazy_state::install_css_lazy_state;
use super::registered_properties::css_register_property_callback;
use super::supports::css_supports_callback;
use super::*;
use crate::document_runtime::DomHandle;
use moli_webapi_declare::WebApiObject;

#[derive(Default, WebApiObject)]
#[webapi(plain, own_to_string_tag = "CSS", readonly_to_string_tag)]
struct CssNamespaceObjectDeclaration {
    #[webapi(
        method,
        enumerable,
        name = "escape",
        callback = css_escape_callback,
        length = 1
    )]
    _escape: (),
    #[webapi(method, enumerable, name = "parseStylesheet", callback = parser::parse_stylesheet, returns_promise, length = 1)]
    _parse_stylesheet: (),
    #[webapi(method, enumerable, name = "parseRuleList", callback = parser::parse_rule_list, returns_promise, length = 1)]
    _parse_rule_list: (),
    #[webapi(method, enumerable, name = "parseRule", callback = parser::parse_rule, returns_promise, length = 1)]
    _parse_rule: (),
    #[webapi(method, enumerable, name = "parseDeclarationList", callback = parser::parse_declaration_list, returns_promise, length = 1)]
    _parse_declaration_list: (),
    #[webapi(method, enumerable, name = "parseDeclaration", callback = parser::parse_declaration, length = 1)]
    _parse_declaration: (),
    #[webapi(method, enumerable, name = "parseValue", callback = parser::parse_value, length = 1)]
    _parse_value: (),
    #[webapi(method, enumerable, name = "parseValueList", callback = parser::parse_value_list, length = 1)]
    _parse_value_list: (),
    #[webapi(method, enumerable, name = "parseCommaValueList", callback = parser::parse_comma_value_list, length = 1)]
    _parse_comma_value_list: (),
    #[webapi(
        method,
        enumerable,
        name = "registerProperty",
        callback = css_register_property_callback,
        length = 1
    )]
    _register_property: (),
    #[webapi(
        method,
        enumerable,
        name = "supports",
        callback = css_supports_callback,
        length = 1
    )]
    _supports: (),
}

pub(in crate::context_bootstrap) fn install_css_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    install_css_runtime_state_for_document(scope, global, None)
}

pub(crate) fn install_css_runtime_state_for_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    owner_document: Option<DomHandle>,
) -> Result<()> {
    moli_webapi_declare::capture_web_api_reflect_methods(scope)
        .ok_or_else(|| anyhow!("failed to capture adoptedStyleSheets Reflect methods"))?;
    install_css_lazy_state(scope, global, owner_document)
}

pub(super) fn build_css_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let namespace = CssNamespaceObjectDeclaration::default()
        .bind(scope)
        .expect("CSS namespace declaration should bind");
    moli_webapi::css_values::install_numeric_factories(scope, namespace);
    namespace
}
