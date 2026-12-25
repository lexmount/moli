use super::*;
use crate::css_style::CssPropertyInput;
use style::properties::SpecifiedUnit;
use style::typed_om::{NumericValue, TypedValue};

use std::ops::ControlFlow;
use style::properties::{CSSWideKeyword, PropertyId};

const MAP_SLOT: &str = "__moliDeclaredStylePropertyMap";

macro_rules! inline_map_binding {
    ($declaration:ident, $interface:ident) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable)]
        struct $declaration {
            #[webapi(accessor_property = "attributeStyleMap", getter = map_getter)]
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
    #[webapi(accessor_property = "styleMap", getter = map_getter)]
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

fn map_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let owner = args.this();
    if let Some(map) = get_private_object(scope, owner, MAP_SLOT) {
        rv.set(map.into());
        return;
    }
    let Some(context) = owner.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let map = moli_webapi::css_values::new_declared_style_property_map(scope, owner);
    set_private_value(scope, owner, MAP_SLOT, map.into());
    rv.set(map.into());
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
    if let Some((MapSource::Declared(owner), property)) =
        map_style_and_property(scope, args.this(), &args)
    {
        owner.change(scope, Some(CssPropertyInput::cssom(&property, "", false)));
    }
}

fn clear_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(MapSource::Declared(owner)) = MapSource::from_map(scope, args.this()) {
        owner.change(scope, None);
    }
}

fn mutate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    append: bool,
) {
    let Some(MapSource::Declared(owner)) = MapSource::from_map(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Some(input) = webidl::parse_args::<SetArgs>(scope, args) else {
        return;
    };
    let Some(name) = canonical_map_property_name(&input.property) else {
        throw_type_error(scope, "Invalid CSS property");
        return;
    };
    if append && input.values.is_empty() {
        return;
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let Ok(id) = PropertyId::parse_enabled_for_all_content(&name) else {
        throw_type_error(scope, "Invalid CSS property");
        return;
    };
    let list = append || input.values.len() > 1;
    if input.values.is_empty()
        || (list && !id.longhand_id().is_some_and(|id| id.is_typed_om_list()))
    {
        throw_type_error(scope, "Invalid number of values for property");
        return;
    }

    // All conversions may run author code. Take the current declaration after
    // those conversions and validate the entire update before committing once.
    let mut update = Declaration::default();
    if append && owner.read(scope, |block| update.append_previous(block, &id)) != Some(true) {
        throw_type_error(scope, "Cannot append to an unresolved declaration");
        return;
    }
    let base = parse::base_url(scope);
    for value in input.values {
        // Native serialization can already have thrown (for example a
        // non-finite matrix). Preserve that exception and the current block.
        let Some(input) = serialize_input(scope, value, &mut update) else {
            return;
        };
        let Some(text) = coerce(scope, &name, input, base.as_ref(), list, &mut update) else {
            throw_type_error(scope, "Invalid CSS value for property");
            return;
        };
        update.parts.push(text);
    }
    let joined = update.parts.join(", ");
    if update.parts.len() > 1 && parse::parse_property(&name, &joined, base.as_ref()).is_none() {
        throw_type_error(scope, "Invalid CSS value list");
        return;
    }
    owner.change(
        scope,
        Some(CssPropertyInput {
            name: &name,
            value: &joined,
            priority: false,
            units: &update.units,
        }),
    );
}

#[derive(Default)]
struct Declaration {
    parts: Vec<String>,
    units: Vec<SpecifiedUnit>,
    item_count: usize,
}

impl Declaration {
    // Append from the specified list, preserving the original numeric inputs.
    // One argument may itself expand to multiple comma-separated items.
    fn append_previous(
        &mut self,
        block: &moli_css_parse::CssDeclarationBlock,
        id: &PropertyId,
    ) -> bool {
        use style::moli_declaration_block::CssomDeclaration;
        use style::properties::PropertyDeclaration;
        block.with_declarations(|block| {
            let Some(CssomDeclaration::Property(decl)) = block.cssom_declaration(id) else {
                return true;
            };
            if matches!(decl, PropertyDeclaration::WithVariables(_))
                || decl.get_css_wide_keyword().is_some()
            {
                return false;
            }
            let Some(longhand) = id.longhand_id() else {
                return false;
            };
            self.units
                .extend_from_slice(block.specified_units(longhand));
            let mut units = self.units.iter().peekable();
            let _ = decl.visit_specified_items(&mut |item| {
                self.parts
                    .push(match units.next_if(|unit| unit.index == self.item_count) {
                        Some(unit) if unit.is_calculation() => {
                            format!("calc({})", unit_text(unit.value, &unit.unit))
                        }
                        Some(unit) => unit_text(unit.value, &unit.unit),
                        None => item.css_text(),
                    });
                self.item_count += 1;
                ControlFlow::Continue(())
            });
            true
        })
    }
}

fn unit_text(value: f64, unit: &str) -> String {
    // Each numeric input reaches the property parser at full precision.
    let suffix = moli_webapi::css_values::unit_suffix(unit);
    format!("{value}{suffix}")
}

struct Input<'s> {
    text: String,
    object: Option<v8::Local<'s, v8::Object>>,
}

fn serialize_input<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: StyleValueOrString<'s>,
    update: &mut Declaration,
) -> Option<Input<'s>> {
    let object = match value {
        StyleValueOrString::String(text) => return Some(Input { text, object: None }),
        StyleValueOrString::Value(object) => object,
    };
    let text = if web_api_interfaces::CSSUnitValue::is_instance(scope, object) {
        let unit = values::css_unit_value_unit(scope, object)?;
        let value = values::css_unit_value_number(scope, object)?;
        if value.is_finite() {
            let text = unit_text(value, &unit);
            update
                .units
                .push(SpecifiedUnit::new(update.item_count, value, unit));
            text
        } else {
            format!("calc({})", values::serialize(scope, object)?)
        }
    } else {
        values::serialize(scope, object)?
    };
    Some(Input {
        text,
        object: Some(object),
    })
}

fn coerce<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    input: Input<'s>,
    base: Option<&url::Url>,
    list: bool,
    update: &mut Declaration,
) -> Option<String> {
    let Input { mut text, object } = input;
    let mut parsed = parse::parse_property(property, &text, base);
    // Range restrictions on a typed number apply at computed-value time.
    if parsed.is_none()
        && object.is_some_and(|obj| web_api_interfaces::CSSUnitValue::is_instance(scope, obj))
    {
        // Stylo canonicalizes absolute units within calc(). Keep the
        // corresponding double in that unit for the declared value.
        if let Some(unit) = update
            .units
            .last_mut()
            .filter(|unit| unit.index == update.item_count)
        {
            let (name, factor) = math::canonical(&unit.unit);
            if name != unit.unit {
                unit.value *= factor;
                unit.unit = name.to_owned();
            }
        }
        text = format!("calc({text})");
        parsed = parse::parse_property(property, &text, base);
    }
    let parsed = parsed?;
    if list
        && (parsed.has_unresolved_value() || CSSWideKeyword::parse(&mut Parser::new(&text)).is_ok())
    {
        return None;
    }
    let Some(object) = object else {
        // A list argument may end with a comment or an implicit closing
        // parenthesis. Resolve EOF recovery before joining separate arguments.
        if list {
            let _ = parsed.visit_specified_items(&mut |_| {
                update.item_count += 1;
                ControlFlow::Continue(())
            });
            return parsed.value();
        }
        return Some(text);
    };
    update.item_count += 1;
    if let Some(associated) = values::associated_property(scope, object) {
        return (associated == property).then_some(text);
    }
    if web_api_interfaces::CSSUnparsedValue::is_instance(scope, object) {
        return (!list && (property.starts_with("--") || parsed.has_unresolved_value()))
            .then_some(text);
    }
    if property.starts_with("--") {
        return None;
    }
    if web_api_interfaces::CSSKeywordValue::is_instance(scope, object)
        && CSSWideKeyword::parse(&mut Parser::new(&text)).is_ok()
    {
        return Some(text);
    }
    let mut item = None;
    let status = parsed.visit_specified_items(&mut |value| {
        if item.is_some() {
            return ControlFlow::Break(());
        }
        item = Some(value.reify());
        ControlFlow::Continue(())
    });
    if status.is_break() {
        return None;
    }
    let compatible = match item?? {
        TypedValue::Keyword(_) => web_api_interfaces::CSSKeywordValue::is_instance(scope, object),
        TypedValue::Numeric(NumericValue::Unit(unit))
            if web_api_interfaces::CSSUnitValue::is_instance(scope, object) =>
        {
            let input = values::css_unit_value_unit(scope, object)?;
            let result = values::native_unit_name(unit.unit);
            input == result || input == "percent" && result == "number"
        }
        TypedValue::Numeric(_) => web_api_interfaces::CSSNumericValue::is_instance(scope, object),
        TypedValue::Transform(_) => {
            web_api_interfaces::CSSTransformValue::is_instance(scope, object)
        }
        TypedValue::Image(_) => web_api_interfaces::CSSImageValue::is_instance(scope, object),
        TypedValue::Unparsed(_) => false,
    };
    compatible.then_some(text)
}
