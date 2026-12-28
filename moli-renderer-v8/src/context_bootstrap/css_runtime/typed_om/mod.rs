use crate::{
    native_bridge,
    util::{get_private_object, get_private_value, set_private_value, throw_type_error, v8_string},
    webidl, window_host,
};
use cssparser::{Parser, Token};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

mod indexed;
mod map;
// Keep the registry entry, constructor template, intrinsic binding and
// prototype dispatch together. Object slots and argument conversion remain
// specific to each Web IDL family.
macro_rules! class_templates {
    ($family:ident, $( $spec:ident: $kind:ident, $interface:ident, $declaration:ident, $prototype:ident, $length:expr );+ $(;)?) => {
        use crate::context_bootstrap::specs::{ConstructorKind, ConstructorSpec};
        $(
            pub(in crate::context_bootstrap) const $spec: ConstructorSpec = ConstructorSpec {
                interface: web_api_interfaces::$interface::DESCRIPTOR,
                kind: ConstructorKind::$family(Kind::$kind),
            };
        )+

        pub(in crate::context_bootstrap) fn constructor_template<'s>(
            scope: &mut v8::PinScope<'s, '_, ()>,
            kind: Kind,
        ) -> v8::Local<'s, v8::FunctionTemplate> {
            match kind {
                $(Kind::$kind => v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                    web_api_interfaces::$interface, $declaration::construct
                )).length($length).build(scope),)+
            }
        }

        fn install_class<'s>(
            scope: &mut v8::PinScope<'s, '_, ()>,
            prototype: v8::Local<'s, v8::ObjectTemplate>,
            name: &str,
        ) {
            match name {
                $(stringify!($interface) => $prototype::initialize_prototype_template(scope, prototype),)+
                _ => {}
            }
        }
    };
    (stored $family:ident, $( $spec:ident: $kind:ident, $interface:ident, $declaration:ident, $prototype:ident, $length:expr );+ $(;)?) => {
        class_templates!($family, $($spec: $kind, $interface, $declaration, $prototype, $length);+);

        fn kind<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> Option<Kind> {
            let value = get_private_value(scope, object, KIND_SLOT)?.uint32_value(scope)?;
            [$(Kind::$kind,)+].into_iter().find(|kind| *kind as u32 == value)
        }
    };
}

pub(in crate::context_bootstrap) mod colors;
pub(in crate::context_bootstrap) mod math;
mod parse;
pub(in crate::context_bootstrap) mod parser;
pub(in crate::context_bootstrap) mod transforms;
mod unparsed;
mod values;

pub(in crate::context_bootstrap) use transforms::css_transform_value_constructor_callback;

pub(in crate::context_bootstrap) use unparsed::{
    css_unparsed_value_constructor_callback, css_variable_reference_value_constructor_callback,
};

pub(in crate::context_bootstrap) use moli_webapi::css_values::{
    css_keyword_value_constructor_callback, css_unit_value_constructor_callback,
};

pub(in crate::context_bootstrap) fn install_css_typed_om_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
    profile: crate::context_bootstrap::exposed_interfaces::TemplateBuildProfile,
) {
    if profile == crate::context_bootstrap::exposed_interfaces::TemplateBuildProfile::Window {
        parse::install(scope, template, interface_name);
        parser::install(scope, template, interface_name);
    }
    unparsed::install_template_bindings(scope, template, interface_name);
    transforms::install(scope, template, interface_name);
    colors::install(scope, template, interface_name);
    math::install(scope, template, interface_name);
    map::install_computed_style_map_template_bindings(scope, template, interface_name);
    values::install_typed_value_template_bindings(scope, template, interface_name);
}
