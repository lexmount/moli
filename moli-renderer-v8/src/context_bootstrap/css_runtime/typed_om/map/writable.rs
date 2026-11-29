use super::*;
use moli_css_parse::{CssDeclaredNumericValue, CssDeclaredNumericValues, CssDeclaredUnitValue};
use moli_webapi::css_values::new_style_property_map;
use style::properties::{LonghandId, PropertyId};
use style::typed_om::{NumericValue, TypedValue};

const INLINE_MAP_SLOT: &str = "__moliInlineStylePropertyMap";
const RULE_MAP_SLOT: &str = "__moliRuleStylePropertyMap";

macro_rules! inline_map_binding {
    ($declaration:ident, $interface:ident) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable)]
        struct $declaration {
            #[webapi(accessor_property = "attributeStyleMap", getter = inline_map_getter)]
            attribute_style_map: (),
        }
    };
}
inline_map_binding!(HtmlInlineMapDeclaration, HTMLElement);
inline_map_binding!(SvgInlineMapDeclaration, SVGElement);
inline_map_binding!(MathInlineMapDeclaration, MathMLElement);

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleRule, enumerable)]
struct RuleMapDeclaration {
    #[webapi(accessor_property = "styleMap", getter = rule_map_getter)]
    style_map: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::StylePropertyMap, enumerable)]
struct MapPrototypeDeclaration {
    #[webapi(method, callback = set_callback, length = 1)]
    set: (),
    #[webapi(method, callback = append_callback, length = 1)]
    append: (),
    #[webapi(method, callback = delete_callback, length = 1)]
    delete: (),
    #[webapi(method, callback = clear_callback, length = 0)]
    clear: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "HTMLElement" => HtmlInlineMapDeclaration::initialize_prototype_template(scope, prototype),
        "SVGElement" => SvgInlineMapDeclaration::initialize_prototype_template(scope, prototype),
        "MathMLElement" => {
            MathInlineMapDeclaration::initialize_prototype_template(scope, prototype)
        }
        "CSSStyleRule" => RuleMapDeclaration::initialize_prototype_template(scope, prototype),
        "StylePropertyMap" => {
            MapPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

fn inline_map_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(map) = get_private_object(scope, args.this(), INLINE_MAP_SLOT) {
        rv.set(map.into());
        return;
    }
    let context = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(style) = native_bridge::element::style_for_element(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(cache_map(scope, args.this(), style, INLINE_MAP_SLOT).into());
}

fn rule_map_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(map) = get_private_object(scope, args.this(), RULE_MAP_SLOT) {
        rv.set(map.into());
        return;
    }
    let context = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = crate::context_bootstrap::css_stylesheet_runtime::css_style_rule_style_object(
        scope,
        args.this(),
    );
    rv.set(cache_map(scope, args.this(), style, RULE_MAP_SLOT).into());
}

fn cache_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Object> {
    let map = new_style_property_map(scope, style);
    if slot == INLINE_MAP_SLOT {
        set_private_value(scope, map, STYLE_PROPERTY_MAP_ELEMENT_SLOT, owner.into());
    }
    set_private_value(scope, owner, slot, map.into());
    map
}

enum StyleValueOrString<'s> {
    Value(v8::Local<'s, v8::Object>),
    String(String),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "StylePropertyMap")]
struct SetArgs<'s> {
    #[webidl(required, converter = "usv_string")]
    property: String,
    #[webidl(with = values_arg)]
    values: Vec<StyleValueOrString<'s>>,
}

fn values_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Vec<StyleValueOrString<'s>>, webidl::WebIdlError> {
    (index..args.length())
        .map(|index| {
            let value = args.get(index);
            if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
                && web_api_interfaces::CSSStyleValue::is_instance(scope, object)
            {
                return Ok(StyleValueOrString::Value(object));
            }
            // WebIDL's string arm applies to objects which do not implement the
            // interface, including author Proxies. Preserve conversion exceptions.
            webidl::convert::<webidl::UsvString>(
                scope,
                value,
                webidl::Context::argument("StylePropertyMap", (index + 1) as usize),
            )
            .map(|value| StyleValueOrString::String(value.0))
        })
        .collect()
}

fn set_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    mutate(scope, &args, false);
}
fn append_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    mutate(scope, &args, true);
}
fn delete_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((style, property)) = map_style_and_property(scope, &args) else {
        return;
    };
    detached_css_style::set_css_declaration_property(scope, style, &property, "");
}
fn clear_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(style) = map_style_object(scope, args.this()) {
        detached_css_style::clear_css_declaration(scope, style);
    }
}

fn mutate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    append: bool,
) {
    let Some(arguments) = webidl::parse_args::<SetArgs>(scope, args) else {
        return;
    };
    let Some(property) = canonical_map_property_name(&arguments.property) else {
        throw_type_error(scope, "Invalid CSS property");
        return;
    };
    let Some(style) = map_style_object(scope, args.this()) else {
        return;
    };
    if append && arguments.values.is_empty() {
        return;
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let base_url = parse::base_url(scope);
    let result = coerce_values(
        scope,
        &property,
        arguments.values,
        base_url.as_ref(),
        append,
    )
    .and_then(|coerced| {
        if !append {
            return Ok(coerced);
        }
        let Some(previous) = style_property_text(scope, style, &property) else {
            return Ok(coerced);
        };
        let previous_easings =
            detached_css_style::css_declaration_typed_easing_values(scope, style, &property);
        let previous =
            moli_css_parse::parse_typed_style_value(&property, &previous, base_url.as_ref())
                .ok_or(CoercionError::Invalid)?;
        if is_unparsed(&previous) {
            return Err(CoercionError::Invalid);
        }
        let previous_count = typed_value_count(&previous);
        let previous_text = previous_easings.map_or(previous.css_text, |values| {
            values
                .iter()
                .map(moli_css_parse::TypedEasingValue::declaration_text)
                .collect::<Vec<_>>()
                .join(", ")
        });
        let joined = format!("{}, {}", previous_text, coerced.text);
        let parsed = moli_css_parse::parse_typed_style_value(&property, &joined, base_url.as_ref())
            .ok_or(CoercionError::Invalid)?;
        let mut typed_values =
            detached_css_style::css_declaration_typed_numeric_values(scope, style, &property)
                .filter(|values| values.len() == previous_count)
                .unwrap_or_else(|| vec![None; previous_count]);
        typed_values.extend(coerced.typed_values);
        if typed_values.len() != typed_value_count(&parsed) {
            typed_values.clear();
        }
        Ok(CoercedValues {
            text: joined,
            typed_values,
        })
    });
    match result {
        Ok(coerced) => detached_css_style::set_typed_css_declaration_property(
            scope,
            style,
            &property,
            &coerced.text,
            coerced
                .typed_values
                .iter()
                .any(Option::is_some)
                .then_some(coerced.typed_values),
        ),
        Err(CoercionError::Invalid) => throw_type_error(scope, "Invalid CSS value for property"),
        Err(CoercionError::UnparsedStorage) => webidl::throw_dom_exception(
            scope,
            "NotSupportedError",
            "Storing this unparsed declaration is not supported yet",
        ),
    }
}

enum CoercionError {
    Invalid,
    UnparsedStorage,
}

struct CoercedValues {
    text: String,
    typed_values: CssDeclaredNumericValues,
}

fn typed_value_count(parsed: &moli_css_parse::ParsedTypedStyleValue) -> usize {
    parsed
        .values
        .as_ref()
        .map_or(0, moli_css_parse::TypedStyleValueList::len)
}

fn is_unparsed(parsed: &moli_css_parse::ParsedTypedStyleValue) -> bool {
    parsed
        .values
        .as_ref()
        .and_then(moli_css_parse::TypedStyleValueList::native)
        .is_some_and(|list| {
            list.values
                .iter()
                .any(|v| matches!(v, TypedValue::Unparsed(_)))
        })
}

fn is_numeric(parsed: &moli_css_parse::ParsedTypedStyleValue) -> bool {
    parsed
        .values
        .as_ref()
        .and_then(moli_css_parse::TypedStyleValueList::native)
        .is_some_and(|list| matches!(list.values.as_slice(), [TypedValue::Numeric(_)]))
}

fn preserve_declared_syntax(parsed: &moli_css_parse::ParsedTypedStyleValue) -> bool {
    match parsed.values.as_ref() {
        Some(moli_css_parse::TypedStyleValueList::Easings(_)) => true,
        Some(moli_css_parse::TypedStyleValueList::Native(values)) => {
            !values.values.is_empty()
                && values
                    .values
                    .iter()
                    .all(|value| matches!(value, TypedValue::Keyword(_)))
        }
        _ => false,
    }
}

fn coerce_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    inputs: Vec<StyleValueOrString<'s>>,
    base_url: Option<&url::Url>,
    append: bool,
) -> Result<CoercedValues, CoercionError> {
    if inputs.is_empty() {
        return Err(CoercionError::Invalid);
    }
    let multiple = inputs.len() > 1;
    // The computed-style compatibility table covers only some shorthands.
    // Use the parser's property identity so typed numeric objects cannot slip
    // through an omitted shorthand by serializing into valid CSS text.
    let property_id = PropertyId::parse_enabled_for_all_content(property).ok();
    let shorthand = property_id.as_ref().is_some_and(PropertyId::is_shorthand);
    // paint-order's literal keywords can be matched by the grammar even
    // though Stylo's packed paint order is represented by an opaque value.
    let paint_order =
        property_id.as_ref().and_then(PropertyId::longhand_id) == Some(LonghandId::PaintOrder);
    let svg_stroke_length = property_id
        .as_ref()
        .is_some_and(moli_css_parse::is_svg_stroke_length);
    let mut texts = Vec::with_capacity(inputs.len());
    let mut typed_values = Vec::new();
    let mut preserve_unit_text = false;
    for input in inputs {
        let mut retained = None;
        let (text, object) = match input {
            StyleValueOrString::String(text) => (text, None),
            StyleValueOrString::Value(object) => {
                let text = if let Some(unit) = values::css_unit_value_unit(scope, object) {
                    let number = values::css_unit_value_number(scope, object)
                        .ok_or(CoercionError::Invalid)?;
                    let suffix = match unit.as_str() {
                        "number" => "",
                        "percent" => "%",
                        other => other,
                    };
                    // CSSStyleValue's stringifier rounds for display. A native
                    // declaration write must receive the actual double.
                    format!("{number}{suffix}")
                } else {
                    values::serialize(scope, object).ok_or(CoercionError::Invalid)?
                };
                (text, Some(object))
            }
        };
        let mut parsed = moli_css_parse::parse_typed_style_value(property, &text, base_url);
        if let Some(object) = object {
            if web_api_interfaces::CSSImageValue::is_instance(scope, object)
                && !parsed
                    .as_ref()
                    .and_then(|v| v.values.as_ref())
                    .is_some_and(moli_css_parse::TypedStyleValueList::is_single_image)
            {
                return Err(CoercionError::Invalid);
            }
            if values::associated_property(scope, object).is_some_and(|name| name != property) {
                return Err(CoercionError::Invalid);
            }
            if web_api_interfaces::CSSUnparsedValue::is_instance(scope, object) {
                if multiple || append {
                    return Err(CoercionError::Invalid);
                }
                if moli_css_parse::reify_unparsed_style_value(&text, None).is_none() {
                    return Err(CoercionError::Invalid);
                }
                // The pinned Stylo API cannot construct arbitrary WithVariables
                // declarations. Do not reparse a typed unparsed value as a unit,
                // drop an empty declaration, or silently accept an invalid write.
                if !parsed.as_ref().is_some_and(is_unparsed)
                    || parsed
                        .as_ref()
                        .is_some_and(|parsed| is_css_wide_keyword(&parsed.css_text))
                {
                    return Err(CoercionError::UnparsedStorage);
                }
            } else if property.starts_with("--")
                || (shorthand
                    && web_api_interfaces::CSSMathValue::is_instance(scope, object)
                    && !parsed.as_ref().is_some_and(is_numeric))
            {
                return Err(CoercionError::Invalid);
            } else if let Some(unit) = values::css_unit_value_unit(scope, object) {
                let suffix = match unit.as_str() {
                    "number" => "",
                    "percent" => "%",
                    other => other,
                };
                // A typed number 0 must not turn into a length through CSS's
                // unitless-zero compatibility grammar. Ask the parser for the
                // numeric type with a non-zero representative of the same unit.
                let probe = moli_css_parse::parse_typed_style_value(
                    property,
                    &format!("1{suffix}"),
                    base_url,
                )
                .and_then(|v| v.values)
                .ok_or(CoercionError::Invalid)?;
                let probe = probe.native().ok_or(CoercionError::Invalid)?;
                if probe.values.len() != 1
                    || !matches!(&probe.values[0], TypedValue::Numeric(NumericValue::Unit(value))
                        if values::native_unit_name(value.unit_str()) == unit
                            || unit == "percent" && value.unit_str() == "number")
                {
                    return Err(CoercionError::Invalid);
                }
                // calc() defers numeric range restrictions (negative lengths,
                // fractional integers) to computed-value time.
                if parsed.is_none() {
                    parsed = moli_css_parse::parse_typed_style_value(
                        property,
                        &format!("calc({text})"),
                        base_url,
                    );
                } else if !multiple {
                    retained = Some(CssDeclaredNumericValue::Unit(CssDeclaredUnitValue {
                        value: values::css_unit_value_number(scope, object)
                            .ok_or(CoercionError::Invalid)?,
                        unit,
                    }));
                    preserve_unit_text = true;
                }
            } else if web_api_interfaces::CSSMathValue::is_instance(scope, object)
                && parsed.as_ref().is_some_and(is_numeric)
            {
                retained = Some(
                    math::snapshot_declared_math(scope, object).ok_or(CoercionError::Invalid)?,
                );
            } else if web_api_interfaces::CSSKeywordValue::is_instance(scope, object)
                && !is_css_wide_keyword(&text)
                && !paint_order
                && !matches!(
                    parsed
                        .as_ref()
                        .and_then(|value| value.values.as_ref())
                        .and_then(moli_css_parse::TypedStyleValueList::native)
                        .map(|list| list.values.as_slice()),
                    Some([TypedValue::Keyword(_)])
                )
            {
                return Err(CoercionError::Invalid);
            }
        }
        let parsed = parsed.ok_or(CoercionError::Invalid)?;
        if (multiple || append) && is_unparsed(&parsed) {
            return Err(CoercionError::Invalid);
        }
        // A stroke's native declaration stores user units as a length. Keep
        // the specified number for string writes and for typed numbers whose
        // out-of-range value required the calculation fallback.
        if svg_stroke_length
            && retained.is_none()
            && let Some([TypedValue::Numeric(value)]) = parsed
                .values
                .as_ref()
                .and_then(moli_css_parse::TypedStyleValueList::native)
                .map(|list| list.values.as_slice())
            && value.numeric_type().matches_number()
        {
            retained = Some(
                values::snapshot_projected_numeric(scope, &text, value)
                    .ok_or(CoercionError::Invalid)?,
            );
        }
        let count = typed_value_count(&parsed);
        if count == 1 {
            typed_values.push(retained);
        } else {
            typed_values.extend(std::iter::repeat_n(None, count));
        }
        texts.push(if preserve_unit_text || preserve_declared_syntax(&parsed) {
            text
        } else {
            parsed.css_text
        });
    }
    let text = texts.join(", ");
    let parsed = moli_css_parse::parse_typed_style_value(property, &text, base_url)
        .ok_or(CoercionError::Invalid)?;
    if multiple || append {
        if shorthand || property.starts_with("--") {
            return Err(CoercionError::Invalid);
        }
        // Subdivision is owned by Stylo's typed projection; commas inside an
        // opaque single value do not make it an appendable list.
        let doubled = format!("{text}, {text}");
        let repeated = moli_css_parse::parse_typed_style_value(property, &doubled, base_url)
            .and_then(|v| v.values)
            .is_some_and(|v| v.len() >= 2);
        if !repeated {
            return Err(CoercionError::Invalid);
        }
    }
    if typed_values.len() != typed_value_count(&parsed) {
        typed_values.clear();
    }
    Ok(CoercedValues {
        text: if preserve_unit_text || preserve_declared_syntax(&parsed) {
            text
        } else {
            parsed.css_text
        },
        typed_values,
    })
}

fn is_css_wide_keyword(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}
