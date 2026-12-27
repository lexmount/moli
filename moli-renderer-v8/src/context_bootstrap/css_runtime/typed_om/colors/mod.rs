use super::*;
use crate::web_api_interfaces;
use indexed::ITEMS_SLOT;
use moli_webapi_declare::WebApiInstance;
use style::color::ColorSpace;
use style::moli_declaration_block::{ColorChannel, TypedColor};
use style::servo_arc::Arc;

mod arguments;
mod channels;
mod predefined;

use super::values::StyleValueFactory;
use arguments::{ComponentType, Operand, OperandType};
pub(super) use channels::{serialize, snapshot};
pub(in crate::context_bootstrap) use predefined::constructor;

impl Kind {
    fn component_types(self) -> [ComponentType; 4] {
        use ComponentType::{Angle, Number, Percent, Rgb};
        match self {
            Self::Rgb => [Rgb, Rgb, Rgb, Percent],
            Self::Hsl | Self::Hwb => [Angle, Percent, Percent, Percent],
            Self::Lab | Self::OkLab => [Percent, Number, Number, Percent],
            Self::Lch | Self::OkLch => [Percent, Percent, Angle, Percent],
        }
    }

    fn operand_type(self, index: usize) -> OperandType {
        match (self, index) {
            (Self::Hwb, 0) => OperandType::Numeric,
            (Self::Hwb, _) => OperandType::Numberish,
            _ => OperandType::Component,
        }
    }
}

macro_rules! color_interfaces {
    ($($spec:ident: $function:ident, $space:ident, $interface:ident, $object:ident, $prototype:ident,
       $name:literal, [$r:ident, $g:ident, $b:ident]);+ $(;)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(in crate::context_bootstrap) enum Kind { $($function,)+ }

        impl Kind {
            fn name(self) -> &'static str {
                match self { $(Self::$function => $name,)+ }
            }

            fn space(self) -> ColorSpace {
                match self { $(Self::$function => ColorSpace::$space,)+ }
            }

            // Web IDL has already resolved the receiver, including cross-realm wrappers.
            fn of(instance: WebApiInstance<'_>) -> Option<Self> {
                match instance.ty().name() {
                    $(stringify!($interface) => Some(Self::$function),)+
                    _ => None,
                }
            }

            fn input(self, channels: [ColorChannel; 4]) -> TypedColor {
                match self { $(Self::$function => TypedColor::$function(channels),)+ }
            }
        }

        class_templates!(CssColorFunction, $($spec: $function, $interface, $object, $prototype, 3);+);
        $(
            #[derive(WebApiObject)]
            #[webapi(interface = web_api_interfaces::$interface)]
            struct $object<'s> {
                #[webapi(slot = ITEMS_SLOT)]
                components: v8::Local<'s, v8::Array>,
            }

            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$interface, enumerable)]
            struct $prototype {
                #[webapi(accessor_property, resolved_getter = component_getter, resolved_setter = component_setter, data = v8::Integer::new(scope, 0))]
                $r: (),
                #[webapi(accessor_property, resolved_getter = component_getter, resolved_setter = component_setter, data = v8::Integer::new(scope, 1))]
                $g: (),
                #[webapi(accessor_property, resolved_getter = component_getter, resolved_setter = component_setter, data = v8::Integer::new(scope, 2))]
                $b: (),
                #[webapi(accessor_property, resolved_getter = component_getter, resolved_setter = component_setter, data = v8::Integer::new(scope, 3))]
                alpha: (),
            }

            impl $object<'_> {
                fn construct<'s>(
                    scope: &mut v8::PinScope<'s, '_>,
                    args: v8::FunctionCallbackArguments<'s>,
                    mut rv: v8::ReturnValue<'_, v8::Value>,
                ) {
                    let Some(values) = constructor_arguments(scope, &args, Kind::$function) else { return; };
                    $object::new(values)
                        .initialize(scope, args.this())
                        .expect("native CSS color should initialize");
                    rv.set(args.this().into());
                }
            }
        )+

        pub(super) fn bind<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            value: TypedColor,
        ) -> Option<v8::Local<'s, v8::Object>> {
            match &value {
                $(TypedColor::$function(channels) => {
                    if channels.iter().any(|v| matches!(v, ColorChannel::Math(_) | ColorChannel::Projected(..))) {
                        return crate::native_value::new_parsed_color(scope, &web_api_interfaces::$interface::DESCRIPTOR, value);
                    }
                    let components = channels::bind(scope, channels)?;
                    $object::new(v8::Array::new_with_elements(scope, &components)).bind(scope).ok()
                },)+
                TypedColor::Color(space, channels) => predefined::bind(scope, *space, channels),
            }
        }

        fn materialize<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            instance: WebApiInstance<'s>,
        ) -> Option<v8::Local<'s, v8::Array>> {
            let parsed = crate::native_value::parsed_color(scope, instance)?;
            let channels = match &*parsed {
                $(TypedColor::$function(channels) => channels,)+
                TypedColor::Color(..) => return None,
            };
            let object = instance.target();
            let realm = object.get_creation_context(scope)?;
            let scope = &mut v8::ContextScope::new(scope, realm);
            let values = channels::bind(scope, channels)?;
            let array = v8::Array::new_with_elements(scope, &values);
            set_private_value(scope, object, ITEMS_SLOT, array.into());
            Some(array)
        }
    };
}

fn components<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<v8::Local<'s, v8::Array>> {
    indexed::items(scope, instance.target()).or_else(|| materialize(scope, instance))
}

color_interfaces! {
    RGB: Rgb, Srgb, CSSRGB, RgbObject, RgbPrototype, "rgb", [r, g, b];
    HSL: Hsl, Hsl, CSSHSL, HslObject, HslPrototype, "hsl", [h, s, l];
    HWB: Hwb, Hwb, CSSHWB, HwbObject, HwbPrototype, "hwb", [h, w, b];
    LAB: Lab, Lab, CSSLab, LabObject, LabPrototype, "lab", [l, a, b];
    LCH: Lch, Lch, CSSLCH, LchObject, LchPrototype, "lch", [l, c, h];
    OKLAB: OkLab, Oklab, CSSOKLab, OkLabObject, OkLabPrototype, "oklab", [l, a, b];
    OKLCH: OkLch, Oklch, CSSOKLCH, OkLchObject, OkLchPrototype, "oklch", [l, c, h];
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    if name == "CSSColor" {
        predefined::install(scope, prototype);
    } else {
        install_class(scope, prototype, name);
    }
}

fn constructor_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    function: Kind,
) -> Option<v8::Local<'s, v8::Array>> {
    if !args.is_construct_call() {
        throw_type_error(scope, "CSS color constructors require new");
        return None;
    }
    if args.length() < 3 {
        throw_type_error(scope, "CSS color requires three components");
        return None;
    }
    let realm = scope.get_current_context();
    // Complete Web IDL conversions in argument order before checking dimensions.
    let mut convert = |index| {
        let value = args.get(index as i32);
        if index == 3 && value.is_undefined() {
            return Some(Operand::Number(1.0));
        }
        arguments::convert(
            scope,
            value,
            function.operand_type(index),
            webidl::Context::argument("CSS color", index + 1),
        )
    };
    let operands = [convert(0)?, convert(1)?, convert(2)?, convert(3)?];
    let scope = &mut v8::ContextScope::new(scope, realm);
    let mut components = StyleValueFactory::default();
    let mut values = [v8::undefined(scope).into(); 4];
    for ((value, operand), expected) in values
        .iter_mut()
        .zip(operands)
        .zip(function.component_types())
    {
        *value = components.rectify(scope, operand, expected)?.into();
    }
    Some(v8::Array::new_with_elements(scope, &values))
}

fn component_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let index = args
        .data()
        .uint32_value(scope)
        .expect("color channel index");
    if let Some(array) = components(scope, instance)
        && let Some(value) = array.get_index(scope, index)
    {
        rv.set(value);
    }
}

fn component_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let index = args
        .data()
        .uint32_value(scope)
        .expect("color channel index");
    let Some(kind) = Kind::of(instance) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let realm = scope.get_current_context();
    let Some(operand) = arguments::convert(
        scope,
        args.get(0),
        kind.operand_type(index as usize),
        webidl::Context::argument("CSS color component", 1),
    ) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(value) =
        StyleValueFactory::default().rectify(scope, operand, kind.component_types()[index as usize])
        && let Some(array) = components(scope, instance)
    {
        let _ = array.set_index(scope, index, value.into());
    }
}
