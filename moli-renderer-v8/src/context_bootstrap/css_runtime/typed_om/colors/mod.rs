use super::*;
use crate::web_api_interfaces;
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
    ($($spec:ident: $function:ident, $space:ident, $interface:ident, $prototype:ident,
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
                Self::from_name(instance.ty().name())
            }

            fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($interface) => Some(Self::$function),)+
                    _ => None,
                }
            }

            fn input(self, channels: [ColorChannel; 4]) -> TypedColor {
                match self { $(Self::$function => TypedColor::$function(channels),)+ }
            }
        }

        class_templates!(CssColorFunction, $($spec: $function, $interface, $prototype, $prototype, 3);+);
        $(
            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$interface, enumerable, signature)]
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

            impl $prototype {
                fn construct<'s>(
                    scope: &mut v8::PinScope<'s, '_>,
                    args: v8::FunctionCallbackArguments<'s>,
                    mut rv: v8::ReturnValue<'_, v8::Value>,
                ) {
                    let Some(values) = constructor_arguments(scope, &args, Kind::$function) else { return; };
                    store_components(args.this(), values);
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
                    if channels.iter().any(deferred) {
                        return crate::native_value::new_parsed_color(scope, &web_api_interfaces::$interface::DESCRIPTOR, value);
                    }
                    let components = channels::bind(scope, channels)?;
                    let object = web_api_interfaces::$interface::DESCRIPTOR.new_instance(scope).ok()?;
                    store_components(object, components);
                    Some(object)
                },)+
                TypedColor::Color(space, channels) => predefined::bind(scope, *space, channels),
            }
        }

        fn parsed_channels(parsed: &TypedColor) -> Option<&[ColorChannel; 4]> {
            match parsed {
                $(TypedColor::$function(channels) => Some(channels),)+
                TypedColor::Color(..) => None,
            }
        }
    };
}

fn deferred(value: &ColorChannel) -> bool {
    matches!(value, ColorChannel::Math(_) | ColorChannel::Projected(..))
}

// Field zero holds the Web IDL interface ID. Each fixed-arity color has
// four more fields. Empty components still belong to the native source.
const FIRST_COMPONENT_FIELD: usize = 1;

fn set_field(color: v8::Local<'_, v8::Object>, index: usize, value: v8::Local<'_, v8::Object>) {
    assert!(color.set_internal_field(FIRST_COMPONENT_FIELD + index, value.into()));
}

fn store_components(color: v8::Local<'_, v8::Object>, values: [v8::Local<'_, v8::Object>; 4]) {
    for (index, value) in values.into_iter().enumerate() {
        set_field(color, index, value);
    }
}

fn field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    color
        .get_internal_field(scope, FIRST_COMPONENT_FIELD + index)?
        .try_into()
        .ok()
}

fn component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    index: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let color = instance.target();
    if let Some(value) = field(scope, color, index) {
        return Some(value);
    }
    install_component(scope, instance, index, None)
}

fn install_component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    index: usize,
    replacement: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let color = instance.target();
    crate::native_value::materialize_parsed_color(scope, instance, |scope, parsed| {
        let channels = parsed_channels(parsed)?;
        let realm = color.get_creation_context(scope)?;
        let scope = &mut v8::ContextScope::new(scope, realm);
        let mut factory = StyleValueFactory::default();
        let value = match replacement {
            Some(value) => value,
            None => channels::bind_one(scope, &mut factory, &channels[index])?,
        };

        // Never build an unrelated expression. Once the last expensive channel
        // is exposed or replaced, finish the cheap literals in the same batch
        // so the wrapper need not keep an entire native expression graph alive.
        let complete = deferred(&channels[index])
            && !channels
                .iter()
                .enumerate()
                .any(|(i, ch)| i != index && deferred(ch) && field(scope, color, i).is_none());
        if complete {
            for (i, channel) in channels.iter().enumerate() {
                if i != index && field(scope, color, i).is_none() {
                    let literal = channels::bind_one(scope, &mut factory, channel)?;
                    set_field(color, i, literal);
                }
            }
        }
        set_field(color, index, value);
        Some((value, complete))
    })
}

color_interfaces! {
    RGB: Rgb, Srgb, CSSRGB, RgbPrototype, "rgb", [r, g, b];
    HSL: Hsl, Hsl, CSSHSL, HslPrototype, "hsl", [h, s, l];
    HWB: Hwb, Hwb, CSSHWB, HwbPrototype, "hwb", [h, w, b];
    LAB: Lab, Lab, CSSLab, LabPrototype, "lab", [l, a, b];
    LCH: Lch, Lch, CSSLCH, LchPrototype, "lch", [l, c, h];
    OKLAB: OkLab, Oklab, CSSOKLab, OkLabPrototype, "oklab", [l, a, b];
    OKLCH: OkLch, Oklch, CSSOKLCH, OkLchPrototype, "oklch", [l, c, h];
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    if name == "CSSColor" {
        predefined::install(scope, prototype);
    } else if Kind::from_name(name).is_some() {
        assert!(
            template
                .instance_template(scope)
                .set_internal_field_count(FIRST_COMPONENT_FIELD + 4)
        );
        install_class(scope, prototype, name);
    }
}

fn constructor_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    function: Kind,
) -> Option<[v8::Local<'s, v8::Object>; 4]> {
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
    let (x, y, z, alpha) = (convert(0)?, convert(1)?, convert(2)?, convert(3)?);
    let scope = &mut v8::ContextScope::new(scope, realm);
    let mut factory = StyleValueFactory::default();
    let [first, second, third, last] = function.component_types();
    Some([
        factory.rectify(scope, x, first)?,
        factory.rectify(scope, y, second)?,
        factory.rectify(scope, z, third)?,
        factory.rectify(scope, alpha, last)?,
    ])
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
    if let Some(value) = component(scope, instance, index as usize) {
        rv.set(value.into());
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
    {
        let index = index as usize;
        let color = instance.target();
        if field(scope, color, index).is_some() {
            set_field(color, index, value);
        } else {
            install_component(scope, instance, index, Some(value));
        }
    }
}
