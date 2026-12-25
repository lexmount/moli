use super::*;
use crate::{native_bridge::element::StyleMapValue, web_api_interfaces};
use std::ops::ControlFlow;
use style::{
    context::QuirksMode,
    moli_declaration_block::with_detached_style_context,
    parser::Parse,
    typed_om::{NumericValue, ToTyped, TypedValue, numeric_declaration::NumericDeclaration},
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValueConstructorDeclaration {
    #[webapi(static_method, callback = parse_callback, length = 2)]
    parse: (),
    #[webapi(static_method = "parseAll", callback = parse_all_callback, length = 2)]
    parse_all: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSStyleValue.parse")]
struct ParseArgs {
    #[webidl(required, converter = "usv_string")]
    property: String,
    #[webidl(required, converter = "usv_string")]
    css_text: String,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSNumericValue, enumerable)]
struct NumericConstructor {
    #[webapi(static_method = "parse", callback = numeric_parse_callback, length = 1)]
    parse: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSNumericValue.parse")]
struct NumericParseArgs {
    #[webidl(required, converter = "usv_string")]
    css_text: String,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    match name {
        "CSSStyleValue" => {
            CssStyleValueConstructorDeclaration::initialize_template(scope, template)
        }
        "CSSNumericValue" => NumericConstructor::initialize_template(scope, template),
        _ => {}
    }
}

fn parse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(values) = parse_values(scope, &args, true)
        && let Some(value) = values.first()
    {
        rv.set(*value);
    }
}

fn parse_all_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(values) = parse_values(scope, &args, false) {
        rv.set(v8::Array::new_with_elements(scope, &values).into());
    }
}

fn parse_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    first_only: bool,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    let args = webidl::parse_args::<ParseArgs>(scope, args)?;
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let property = &args.property;
    let parsed = parse_property(property, &args.css_text, base_url(scope).as_ref());
    let Some(parsed) = parsed else {
        throw_type_error(scope, "Invalid CSS property or value");
        return None;
    };

    let name = map::canonical_map_property_name(property).unwrap_or_else(|| property.to_owned());
    let mut source = moli_css_parse::CssNumericLiterals::new(&args.css_text);
    let mut result = Vec::new();
    let visited = parsed.visit_specified_items(&mut |item| {
        let value = match item.reify() {
            Some(TypedValue::Numeric(NumericValue::Unit(unit))) => {
                Some(bind_unit(scope, unit, &mut source, result.len()))
            }
            Some(value) => StyleMapValue::Typed(value).bind(scope, &name),
            None => StyleMapValue::Opaque(item.css_text()).bind(scope, &name),
        };
        let Some(value) = value else {
            return ControlFlow::Break(());
        };
        result.push(value.into());
        if first_only {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    if visited.is_break() && (!first_only || result.is_empty()) {
        return None;
    }
    // Shorthands with no independent Typed OM representation stay whole.
    if result.is_empty() {
        result.push(
            StyleMapValue::Opaque(parsed.value()?)
                .bind(scope, &name)?
                .into(),
        );
    }
    Some(result)
}

fn bind_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    unit: style::typed_om::UnitValue,
    source: &mut moli_css_parse::CssNumericLiterals<'_>,
    index: usize,
) -> v8::Local<'s, v8::Object> {
    let name = values::native_unit_name(unit.unit);
    let number = source
        .value_for(index, &name)
        .unwrap_or(f64::from(unit.value));
    values::unit_value(scope, number, name)
}

fn numeric_parse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(args) = webidl::parse_args::<NumericParseArgs>(scope, &args) else {
        return;
    };
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let numeric = with_detached_style_context(|context| {
        Parser::new(&args.css_text)
            .parse_entirely(|p| NumericDeclaration::parse(context, p))
            .ok()?
            .to_numeric_value()
    });
    let Some(value) = numeric else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS numeric expression");
        return;
    };
    let mut source = Parser::new(&args.css_text);
    let object = match value {
        NumericValue::Unit(unit) => Some(bind_unit(
            scope,
            unit,
            &mut moli_css_parse::CssNumericLiterals::new(&args.css_text),
            0,
        )),
        _ if matches!(source.next(), Ok(Token::Function(name)) if name.eq_ignore_ascii_case("calc")) => {
            math::from_calculation(scope, &value)
        }
        _ => math::from_native(scope, &value),
    };
    if let Some(object) = object {
        rv.set(object.into());
    }
}

pub(super) fn base_url(scope: &mut v8::PinScope<'_, '_>) -> Option<url::Url> {
    let host = unsafe { &*crate::util::context_host_ptr_from_global_bridge(scope)? };
    let binding = host.current_runtime_window_execution_context_binding(scope)?;
    let loader = host.document_resource_loader_for_dispatch_scope(binding.dispatch_scope())?;
    Some(
        host.subresource_request_environment(&loader, binding.dispatch_scope())?
            .base_url,
    )
}

pub(super) fn parse_property(
    property: &str,
    css_text: &str,
    base: Option<&url::Url>,
) -> Option<moli_css_parse::ParsedCssomProperty> {
    if Parser::new(css_text).next().is_err() {
        None
    } else if let Some(url) = base {
        moli_css_parse::parse_cssom_property(
            property,
            css_text,
            false,
            &url.clone().into(),
            QuirksMode::NoQuirks,
        )
    } else {
        moli_css_parse::parse_cssom_property_without_document(property, css_text, false)
    }
}
