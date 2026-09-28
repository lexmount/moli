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
    if property.eq_ignore_ascii_case("font")
        && let Some(keyword) = moli_css_parse::parse_system_font_shorthand(&args.css_text)
    {
        return Some(smallvec::smallvec![
            values::bind(
                scope,
                StyleMapValue::Opaque(style::moli_declaration_block::OpaqueValue::text(keyword)),
                "font",
            )?
            .into(),
        ]);
    }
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
    // Stylo supplies scalar precision. Math needs the original operands
    // of the matching list item, including nested functions with commas.
    let mut input = args
        .css_text
        .contains('(')
        .then(|| Parser::new(&args.css_text));
    let visited = parsed.visit_style_values(&mut |item| {
        let source = input.as_mut().and_then(next_function_source);
        let value = match (item, source) {
            (StyleMapValue::Typed(style::typed_om::TypedValue::Numeric(value)), Some(text)) => {
                math::from_declared(scope, text, value, &mut factory)
            }
            (StyleMapValue::Typed(style::typed_om::TypedValue::Unparsed(segments)), _) => {
                Some(unparsed::from_native(scope, segments, false))
            }
            (value, _) => factory.bind(scope, value, name),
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
            factory
                .bind(scope, parsed.shorthand_style_value()?, name)?
                .into(),
        );
    }
    Some(result)
}

fn next_function_source<'i>(input: &mut Parser<'i>) -> Option<&'i str> {
    input
        .parse_until_after(cssparser::Delimiter::Comma, |item| {
            let start = item.position();
            let function = matches!(item.next(), Ok(Token::Function(_)));
            while item.next_including_whitespace_and_comments().is_ok() {}
            Ok::<_, cssparser::ParseError<()>>(function.then(|| item.slice_from(start)))
        })
        .ok()
        .flatten()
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
    if let Some(object) = math::parse_numeric(scope, &args.css_text) {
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
