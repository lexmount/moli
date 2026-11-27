use super::*;
use moli_webapi::css_values::css_keyword_value;

mod channels;

const SPACE_SLOT: &str = "__moliCssColorSpace";
const CHANNELS_SLOT: &str = "__moliCssColorChannels";
const ALPHA_SLOT: &str = "__moliCssColorAlpha";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSColor)]
struct ColorObject<'s> {
    #[webapi(slot = SPACE_SLOT)]
    space: v8::Local<'s, v8::Object>,
    #[webapi(slot = CHANNELS_SLOT)]
    channels: v8::Local<'s, v8::Object>,
    #[webapi(slot = ALPHA_SLOT)]
    alpha: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSColor, enumerable)]
struct ColorPrototype {
    #[webapi(name = "colorSpace", accessor_property, getter = space_getter, setter = space_setter)]
    color_space: (),
    #[webapi(accessor_property, getter = channels_getter, setter = channels_setter)]
    channels: (),
    #[webapi(accessor_property, getter = alpha_getter, setter = alpha_setter)]
    alpha: (),
}

pub(super) fn build_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        web_api_interfaces::CSSColor,
        constructor
    ))
    .length(2)
    .build(scope)
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    ColorPrototype::initialize_prototype_template(scope, prototype);
}

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    space: v8::Local<'s, v8::Object>,
    components: &[v8::Local<'s, v8::Value>],
    alpha: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let channels = channels::new(scope, components)?;
    ColorObject::new(space, channels, alpha).bind(scope).ok()
}

fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(declaration) = constructor_arguments(scope, &args) {
        declaration
            .initialize(scope, args.this())
            .expect("CSSColor should initialize");
        rv.set(args.this().into());
    }
}

fn constructor_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<ColorObject<'s>> {
    if !args.is_construct_call() {
        throw_type_error(scope, "CSSColor constructor requires new");
        return None;
    }
    if args.length() < 2 {
        throw_type_error(scope, "CSSColor requires a color space and channels");
        return None;
    }
    let realm = scope.get_current_context();
    let space = arguments::convert(
        scope,
        args.get(0),
        OperandType::Keywordish,
        webidl::Context::argument("CSSColor", 1),
    )?;
    let components =
        convert_channels(scope, args.get(1), webidl::Context::argument("CSSColor", 2))?;
    let alpha = if args.get(2).is_undefined() {
        Operand::Number(1.0)
    } else {
        arguments::convert(
            scope,
            args.get(2),
            OperandType::Numberish,
            webidl::Context::argument("CSSColor", 3),
        )?
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let space = arguments::keyword(scope, space);
    let components = components
        .into_iter()
        .map(|operand| arguments::rectify(scope, operand, ComponentType::Percent).map(Into::into))
        .collect::<Option<Vec<_>>>()?;
    let alpha = arguments::rectify(scope, alpha, ComponentType::Percent)?;
    let channels = channels::new(scope, &components)?;
    Some(ColorObject::new(space, channels, alpha))
}

fn convert_channels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Value>,
    context: webidl::Context,
) -> Option<Vec<Operand<'s>>> {
    match webidl::convert::<webidl::Sequence<Operand<'s>>>(scope, input, context) {
        Ok(sequence) => Some(sequence.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

macro_rules! getter {
    ($name:ident, $slot:ident) => {
        fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(value) = get_private_object(scope, args.this(), $slot) {
                rv.set(value.into());
            }
        }
    };
}

getter!(space_getter, SPACE_SLOT);
getter!(channels_getter, CHANNELS_SLOT);
getter!(alpha_getter, ALPHA_SLOT);

fn space_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let realm = scope.get_current_context();
    if let Some(space) = arguments::convert(
        scope,
        args.get(0),
        OperandType::Keywordish,
        webidl::Context::member("CSSColor", "colorSpace"),
    ) {
        let scope = &mut v8::ContextScope::new(scope, realm);
        let space = arguments::keyword(scope, space);
        set_private_value(scope, args.this(), SPACE_SLOT, space.into());
    }
}

fn alpha_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let realm = scope.get_current_context();
    if let Some(alpha) = arguments::convert(
        scope,
        args.get(0),
        OperandType::Numberish,
        webidl::Context::member("CSSColor", "alpha"),
    ) {
        let scope = &mut v8::ContextScope::new(scope, realm);
        if let Some(alpha) = arguments::rectify(scope, alpha, ComponentType::Percent) {
            set_private_value(scope, args.this(), ALPHA_SLOT, alpha.into());
        }
    }
}

fn channels_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let realm = scope.get_current_context();
    let Some(components) = convert_channels(
        scope,
        args.get(0),
        webidl::Context::member("CSSColor", "channels"),
    ) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(object) = get_private_object(scope, args.this(), CHANNELS_SLOT)
        && let Some(target) = channels::target(scope, object)
    {
        channels::replace(scope, target, components);
    }
}

pub(super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let space = get_private_object(scope, color, SPACE_SLOT)?;
    let space = css_keyword_value(scope, space)?;
    let channels = get_private_object(scope, color, CHANNELS_SLOT)?;
    let channels = channels::target(scope, channels)?;
    let alpha = get_private_object(scope, color, ALPHA_SLOT)?;
    let mut result = String::from("color(");
    cssparser::serialize_identifier(&space, &mut result).ok()?;
    for index in 0..channels.length() {
        result.push(' ');
        result.push_str(&serialize_component(scope, channels, index)?);
    }
    result.push_str(" / ");
    result.push_str(&values::serialize(scope, alpha)?);
    result.push(')');
    Some(result)
}
