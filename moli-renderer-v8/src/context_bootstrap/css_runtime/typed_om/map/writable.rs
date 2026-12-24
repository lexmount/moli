use super::*;
use crate::css_style::CssPropertyInput;
use style::moli_declaration_block::TypedInput;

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
    if !name.starts_with("--")
        && let source::Owner::Rule(rule) = owner
        && crate::context_bootstrap::css_stylesheet_runtime::css_rule_current_stylo_rule_type_from_object(scope, rule)
            == Some(style::stylesheets::CssRuleType::Private)
    {
        throw_type_error(scope, "A private rule only accepts custom properties");
        return;
    }
    if append && input.values.is_empty() {
        if !style::properties::PropertyId::parse_enabled_for_all_content(&name)
            .ok()
            .and_then(|id| id.longhand_id())
            .is_some_and(style::properties::LonghandId::accepts_typed_list)
        {
            throw_type_error(scope, "Cannot append to a non-list property");
        }
        return;
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    // Web IDL has converted all user strings. Snapshot the native objects
    // before borrowing the live block, including for reentrant append calls.
    let Some(values) = input
        .values
        .into_iter()
        .map(|value| native_input(scope, &name, value))
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    owner.change(
        scope,
        Some(CssPropertyInput::Typed {
            name: &name,
            values: &values,
            append,
        }),
    );
}

fn native_input<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    input: StyleValueOrString<'s>,
) -> Option<TypedInput> {
    let object = match input {
        StyleValueOrString::String(text) => return Some(TypedInput::Text(text)),
        StyleValueOrString::Value(object) => object,
    };
    if let Some(associated) = values::associated_property(scope, object) {
        if associated != name {
            throw_type_error(scope, "CSSStyleValue belongs to another property");
            return None;
        }
        return Some(TypedInput::Text(
            match values::declaration_text(scope, object) {
                Some(text) => text,
                None => moli_webapi::css_values::serialize_style_value(scope, object)?,
            },
        ));
    }
    if web_api_interfaces::CSSUnitValue::is_instance(scope, object) {
        let value = values::css_unit_value_number(scope, object)?;
        if !value.is_finite() {
            return Some(TypedInput::Math(math::snapshot(scope, object)?));
        }
        let unit = values::css_unit_value_unit(scope, object)?;
        return Some(TypedInput::Unit { value, unit });
    }
    if web_api_interfaces::CSSKeywordValue::is_instance(scope, object) {
        return moli_webapi::css_values::css_keyword_value(scope, object).map(TypedInput::Keyword);
    }
    // Read internal slots only. Preserve any exception raised by a malformed
    // or cyclic value before the owner is mutated.
    Some(
        if web_api_interfaces::CSSUnparsedValue::is_instance(scope, object) {
            TypedInput::Unparsed(unparsed::serialize(scope, object)?)
        } else if !name.starts_with("--")
            && web_api_interfaces::CSSColorValue::is_instance(scope, object)
        {
            TypedInput::Text(values::serialize(scope, object)?)
        } else if web_api_interfaces::CSSMathValue::is_instance(scope, object) {
            TypedInput::Math(math::snapshot(scope, object)?)
        } else if web_api_interfaces::CSSTransformValue::is_instance(scope, object) {
            TypedInput::Transform(transforms::snapshot(scope, object)?)
        } else if web_api_interfaces::CSSImageValue::is_instance(scope, object) {
            TypedInput::Image(values::IMAGE.get(scope, object)?)
        } else {
            throw_type_error(scope, "Invalid CSSStyleValue");
            return None;
        },
    )
}
