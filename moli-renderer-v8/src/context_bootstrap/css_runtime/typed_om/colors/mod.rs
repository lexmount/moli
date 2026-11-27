use super::*;
use crate::{context_bootstrap::exposed_interfaces::TemplateBuildProfile, web_api_interfaces};

mod arguments;
mod parsing;
mod predefined;

use arguments::{ComponentType, Operand, OperandType};

const COMPONENTS_SLOT: &str = "__moliCssColorComponents";
const FUNCTION_SLOT: &str = "__moliCssColorFunction";

#[derive(Clone, Copy)]
enum ColorFunction {
    Rgb,
    Hsl,
    Hwb,
    Lab,
    Lch,
    OkLab,
    OkLch,
}

impl ColorFunction {
    const ALL: [Self; 7] = [
        Self::Rgb,
        Self::Hsl,
        Self::Hwb,
        Self::Lab,
        Self::Lch,
        Self::OkLab,
        Self::OkLch,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Rgb => "rgb",
            Self::Hsl => "hsl",
            Self::Hwb => "hwb",
            Self::Lab => "lab",
            Self::Lch => "lch",
            Self::OkLab => "oklab",
            Self::OkLch => "oklch",
        }
    }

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
    ($($function:ident, $interface:ident, $object:ident, $prototype:ident,
       $constructor:ident, [$r:ident, $g:ident, $b:ident]);+ $(;)?) => {
        $(
            #[derive(WebApiObject)]
            #[webapi(interface = web_api_interfaces::$interface)]
            struct $object<'s> {
                #[webapi(slot = COMPONENTS_SLOT)]
                components: v8::Local<'s, v8::Array>,
                #[webapi(slot = FUNCTION_SLOT)]
                function: u32,
            }

            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$interface, enumerable)]
            struct $prototype {
                #[webapi(accessor_property, getter = first_getter, setter = first_setter)]
                $r: (),
                #[webapi(accessor_property, getter = second_getter, setter = second_setter)]
                $g: (),
                #[webapi(accessor_property, getter = third_getter, setter = third_setter)]
                $b: (),
                #[webapi(accessor_property, getter = alpha_getter, setter = alpha_setter)]
                alpha: (),
            }

            fn $constructor<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                args: v8::FunctionCallbackArguments<'s>,
                mut rv: v8::ReturnValue<'_, v8::Value>,
            ) {
                let function = ColorFunction::$function;
                let Some(components) = color_constructor_arguments(scope, &args, function) else {
                    return;
                };
                $object::new(components, function as u32)
                    .initialize(scope, args.this())
                    .expect("native CSS color should initialize");
                rv.set(args.this().into());
            }
        )+

        pub(in crate::context_bootstrap) fn build_css_color_constructor_template<'s>(
            scope: &mut v8::PinScope<'s, '_, ()>,
            name: &str,
        ) -> v8::Local<'s, v8::FunctionTemplate> {
            match name {
                $(stringify!($interface) => v8::FunctionTemplate::builder(
                    moli_webapi_declare::web_api_constructor!(
                        web_api_interfaces::$interface,
                        $constructor
                    ),
                ).length(3).build(scope),)+
                "CSSColor" => predefined::build_template(scope),
                _ => unreachable!("Unknown CSS color interface {name}"),
            }
        }

        pub(super) fn install<'s>(
            scope: &mut v8::PinScope<'s, '_, ()>,
            template: v8::Local<'s, v8::FunctionTemplate>,
            name: &str,
            profile: TemplateBuildProfile,
        ) {
            let prototype = template.prototype_template(scope);
            match name {
                $(stringify!($interface) =>
                    $prototype::initialize_prototype_template(scope, prototype),)+
                "CSSColor" => predefined::install(scope, prototype),
                "CSSColorValue" if profile == TemplateBuildProfile::Window => {
                    parsing::install(scope, template);
                }
                _ => {}
            }
        }

        fn bind_color<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            function: ColorFunction,
            components: [v8::Local<'s, v8::Value>; 4],
        ) -> Option<v8::Local<'s, v8::Object>> {
            let components = v8::Array::new_with_elements(scope, &components);
            match function {
                $(ColorFunction::$function =>
                    $object::new(components, function as u32).bind(scope).ok(),)+
            }
        }
    };
}

color_interfaces! {
    Rgb, CSSRGB, RgbObject, RgbPrototype, rgb_constructor, [r, g, b];
    Hsl, CSSHSL, HslObject, HslPrototype, hsl_constructor, [h, s, l];
    Hwb, CSSHWB, HwbObject, HwbPrototype, hwb_constructor, [h, w, b];
    Lab, CSSLab, LabObject, LabPrototype, lab_constructor, [l, a, b];
    Lch, CSSLCH, LchObject, LchPrototype, lch_constructor, [l, c, h];
    OkLab, CSSOKLab, OkLabObject, OkLabPrototype, oklab_constructor, [l, a, b];
    OkLch, CSSOKLCH, OkLchObject, OkLchPrototype, oklch_constructor, [l, c, h];
}

fn color_constructor_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    function: ColorFunction,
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
    let mut operands = Vec::with_capacity(4);
    // All WebIDL conversions precede validation of component dimensions.
    for index in 0..4 {
        let value = args.get(index as i32);
        let operand = if index == 3 && value.is_undefined() {
            Operand::Number(1.0)
        } else {
            arguments::convert(
                scope,
                value,
                function.operand_type(index),
                webidl::Context::argument("CSS color", index + 1),
            )?
        };
        operands.push(operand);
    }
    let scope = &mut v8::ContextScope::new(scope, realm);
    let components = operands
        .into_iter()
        .zip(function.component_types())
        .map(|(operand, component)| arguments::rectify(scope, operand, component).map(Into::into))
        .collect::<Option<Vec<_>>>()?;
    Some(v8::Array::new_with_elements(scope, &components))
}

fn color_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
) -> Option<ColorFunction> {
    let index = get_private_value(scope, color, FUNCTION_SLOT)?.uint32_value(scope)?;
    ColorFunction::ALL.get(index as usize).copied()
}

fn color_components<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private_object(scope, color, COMPONENTS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
}

macro_rules! component_accessors {
    ($getter:ident, $setter:ident, $index:literal) => {
        fn $getter<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(components) = color_components(scope, args.this())
                && let Some(value) = components.get_index(scope, $index)
            {
                rv.set(value);
            }
        }

        fn $setter<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            let Some(function) = color_function(scope, args.this()) else {
                return;
            };
            let realm = scope.get_current_context();
            let Some(operand) = arguments::convert(
                scope,
                args.get(0),
                function.operand_type($index),
                webidl::Context::argument("CSS color component", 1),
            ) else {
                return;
            };
            let scope = &mut v8::ContextScope::new(scope, realm);
            if let Some(value) =
                arguments::rectify(scope, operand, function.component_types()[$index])
                && let Some(components) = color_components(scope, args.this())
            {
                let _ = components.set_index(scope, $index, value.into());
            }
        }
    };
}

component_accessors!(first_getter, first_setter, 0);
component_accessors!(second_getter, second_setter, 1);
component_accessors!(third_getter, third_setter, 2);
component_accessors!(alpha_getter, alpha_setter, 3);

pub(super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if web_api_interfaces::CSSColor::is_instance(scope, color) {
        return predefined::serialize(scope, color);
    }
    let function = color_function(scope, color)?;
    let components = color_components(scope, color)?;
    let [first, second, third, alpha] =
        [0, 1, 2, 3].map(|i| serialize_component(scope, components, i));
    Some(format!(
        "{}({} {} {} / {})",
        function.name(),
        first?,
        second?,
        third?,
        alpha?
    ))
}

fn serialize_component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    components: v8::Local<'s, v8::Array>,
    index: u32,
) -> Option<String> {
    let value = v8::Local::<v8::Object>::try_from(components.get_index(scope, index)?).ok()?;
    values::serialize(scope, value)
}
