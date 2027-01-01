use super::*;
use crate::{native_bridge::element::StyleMapValue, web_api_interfaces};
use std::ops::ControlFlow;
use style::moli_declaration_block::{ParsedColor, with_detached_style_context};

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

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSColorValue, enumerable)]
struct ColorConstructor {
    #[webapi(static_method, callback = parse_color, length = 1)]
    parse: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSColorValue.parse")]
struct ColorParseArgs {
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
        "CSSColorValue" => ColorConstructor::initialize_template(scope, template),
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
) -> Option<values::StyleValueHandles<'s>> {
    let args = webidl::parse_args::<ParseArgs>(scope, args)?;
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let property = &args.property;
    let url = base_url(scope).map(Into::into);
    let parsed = moli_css_parse::parse_typed_property(property, &args.css_text, url.as_ref());
    let Some(parsed) = parsed else {
        throw_type_error(scope, "Invalid CSS property or value");
        return None;
    };

    let name = parsed
        .property()
        .non_custom_id()
        .map(moli_css_parse::style_map_property_name)
        .unwrap_or(property);
    let mut result = values::StyleValueHandles::new();
    let mut factory = values::StyleValueFactory::default();
    let visited = parsed.visit_style_values(&mut |item| {
        let value = factory.bind(scope, item, name);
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
            factory
                .bind(scope, parsed.shorthand_style_value()?, name)?
                .into(),
        );
    }
    Some(result)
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
        StyleMapValue::parse_numeric(&args.css_text, context)
    });
    let Some(value) = numeric else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS numeric expression");
        return;
    };
    if let Some(object) = values::bind(scope, value, "") {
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

fn parse_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(ColorParseArgs { css_text }) = webidl::parse_args::<ColorParseArgs>(scope, &args)
    else {
        return;
    };
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let Some(color) = with_detached_style_context(|context| ParsedColor::parse(&css_text, context))
    else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS color");
        return;
    };
    let object = match color {
        ParsedColor::Components(color) => colors::bind(scope, color),
        ParsedColor::Value(value) => values::bind(scope, value, "color"),
    };
    if let Some(object) = object {
        rv.set(object.into());
    }
}
