use super::indexed::ITEMS_SLOT;
use super::*;
use crate::native_bridge::observable_array;
use moli_webapi::css_values::{css_keyword_value, css_value_getter};
use style_traits::ToCss;

const SPACE_SLOT: &str = "__moliCssColorSpace";
const ALPHA_SLOT: &str = "__moliCssColorAlpha";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSColor)]
struct ColorObject<'s> {
    #[webapi(slot = SPACE_SLOT)]
    space: v8::Local<'s, v8::Object>,
    #[webapi(slot = ITEMS_SLOT)]
    channels: v8::Local<'s, v8::Array>,
    #[webapi(slot = ALPHA_SLOT)]
    alpha: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSColor, enumerable, signature)]
struct ColorPrototype {
    #[webapi(name = "colorSpace", accessor_property, resolved_getter = css_value_getter, resolved_setter = space_setter, data = crate::util::v8str(scope, SPACE_SLOT))]
    color_space: (),
    #[webapi(accessor_property, resolved_getter = channels_getter, resolved_setter = channels_setter)]
    channels: (),
    #[webapi(accessor_property, resolved_getter = css_value_getter, resolved_setter = alpha_setter, data = crate::util::v8str(scope, ALPHA_SLOT))]
    alpha: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    ColorPrototype::initialize_prototype_template(scope, prototype);
}

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    space: style::color::ColorSpace,
    channels: &[ColorChannel; 4],
) -> Option<v8::Local<'s, v8::Object>> {
    let [x, y, z, alpha] = channels::bind(scope, channels)?;
    let space = values::keyword_value(scope, space.to_css_string());
    let channels = v8::Array::new_with_elements(scope, &[x.into(), y.into(), z.into()]);
    ColorObject::new(space, channels, alpha).bind(scope).ok()
}

pub(in crate::context_bootstrap) fn constructor<'s>(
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
    let mut values = StyleValueFactory::default();
    let components = components
        .into_iter()
        .map(|operand| values.channel(scope, operand))
        .collect::<Option<Vec<_>>>()?;
    let alpha = values.rectify(scope, alpha, ComponentType::Percent)?;
    let channels = v8::Array::new_with_elements(scope, &components);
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

fn space_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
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
        set_private_value(scope, instance.target(), SPACE_SLOT, space.into());
    }
}

fn alpha_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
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
        if let Some(alpha) =
            StyleValueFactory::default().rectify(scope, alpha, ComponentType::Percent)
        {
            set_private_value(scope, instance.target(), ALPHA_SLOT, alpha.into());
        }
    }
}

struct Channel;

impl observable_array::Element for Channel {
    const HANDLER_SLOT: &'static str = "__moliCssColorChannelArrayHandler";

    fn convert<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        _array: v8::Local<'s, v8::Array>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let realm = scope.get_current_context();
        let operand = arguments::convert(
            scope,
            value,
            OperandType::Component,
            webidl::Context::member("CSSColor", "channels"),
        )?;
        let scope = &mut v8::ContextScope::new(scope, realm);
        StyleValueFactory::default().channel(scope, operand)
    }
}

impl<'s> StyleValueFactory<'s> {
    fn channel(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        operand: Operand<'s>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.rectify(scope, operand, ComponentType::Percent)
            .map(Into::into)
    }
}

fn channels_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let color = instance.target();
    if let Some(proxy) =
        observable_array::proxy(scope, color, Channel, |scope| indexed::items(scope, color))
    {
        rv.set(proxy);
    }
}

fn channels_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let realm = scope.get_current_context();
    let Some(operands) = convert_channels(
        scope,
        args.get(0),
        webidl::Context::member("CSSColor", "channels"),
    ) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    // Web IDL converts the entire sequence before clearing the list, then
    // runs the color-specific setter for each item in order.
    if let Some(array) = indexed::items(scope, instance.target()) {
        let mut values = StyleValueFactory::default();
        observable_array::replace(scope, array, operands, |scope, item| {
            values.channel(scope, item)
        });
    }
}

pub(super) fn space_and_alpha<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
) -> Option<(String, v8::Local<'s, v8::Object>)> {
    let space = get_private_object(scope, color, SPACE_SLOT)?;
    Some((
        css_keyword_value(scope, space)?,
        get_private_object(scope, color, ALPHA_SLOT)?,
    ))
}
