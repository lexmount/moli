//! Extension objects for every name a profile advertises. Each object mirrors
//! Chrome's shape (constants and methods on an unnamed prototype, a
//! `Symbol.toStringTag`) but its methods do no GPU work.

use moli_v8_util::{get_private_value, set_private_value, v8_string, v8str};

use super::extension_shapes::EXTENSION_SHAPES;

const ENABLED_EXTENSIONS_SLOT: &str = "__moliWebGlEnabledExtensions";

/// What a stub extension method returns. Factories still hand out objects so
/// feature-detecting callers (three.js, regl) keep working without raster.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StubReturn {
    Undefined,
    False,
    Null,
    EmptyString,
    /// `WEBGL_compressed_texture_astc.getSupportedProfiles`: the spec requires "ldr".
    LdrProfiles,
    CreateObject,
    CreateVertexArray,
}

impl StubReturn {
    const ALL: [StubReturn; 7] = [
        StubReturn::Undefined,
        StubReturn::False,
        StubReturn::Null,
        StubReturn::EmptyString,
        StubReturn::LdrProfiles,
        StubReturn::CreateObject,
        StubReturn::CreateVertexArray,
    ];
}

pub(super) struct ExtensionShape {
    pub name: &'static str,
    pub tag: &'static str,
    pub constants: &'static [(&'static str, u32)],
    pub methods: &'static [(&'static str, i32, StubReturn)],
}

pub(super) fn extension_shape(name: &str) -> Option<&'static ExtensionShape> {
    EXTENSION_SHAPES.iter().find(|shape| shape.name == name)
}

#[cfg(test)]
/// These two keep their existing interface-backed objects (exposed globals in
/// this engine), so they need no generated shape.
pub(super) fn is_interface_backed(name: &str) -> bool {
    matches!(name, "WEBGL_debug_renderer_info" | "WEBGL_lose_context")
}

/// The extension object previously returned on this context, so repeated
/// `getExtension` calls are identical (Chrome behaviour) and parameters gated
/// on an extension can tell whether it has been enabled.
pub(super) fn enabled_extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let registry = get_private_value(scope, context, ENABLED_EXTENSIONS_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    let key = v8_string(scope, name)?;
    let value = registry.get(scope, key.into())?;
    v8::Local::<v8::Object>::try_from(value).ok()
}

pub(super) fn remember_enabled_extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    name: &str,
    extension: v8::Local<'s, v8::Object>,
) -> Option<()> {
    let registry = match get_private_value(scope, context, ENABLED_EXTENSIONS_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        Some(registry) => registry,
        None => {
            let null = v8::null(scope).into();
            let registry = v8::Object::with_prototype_and_properties(scope, null, &[], &[]);
            set_private_value(scope, context, ENABLED_EXTENSIONS_SLOT, registry.into());
            registry
        }
    };
    let key = v8_string(scope, name)?;
    registry
        .create_data_property(scope, key.into(), extension.into())
        .filter(|created| *created)
        .map(|_| ())
}

pub(super) fn build_stub_extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shape: &ExtensionShape,
) -> Option<v8::Local<'s, v8::Object>> {
    // Chrome's extension interfaces have no interface object, so the
    // prototype carries no own `constructor`.
    let prototype = v8::Object::new(scope);
    for (name, value) in shape.constants {
        let key = v8_string(scope, name)?;
        let value = v8::Number::new(scope, f64::from(*value));
        define(
            scope,
            prototype,
            key.into(),
            value.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        )?;
    }
    for (name, length, returns) in shape.methods {
        let kind = StubReturn::ALL.iter().position(|kind| kind == returns)?;
        let data = v8::Integer::new(scope, kind as i32);
        let function = v8::Function::builder(stub_extension_method_callback)
            .data(data.into())
            .length(*length)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)?;
        let key = v8_string(scope, name)?;
        function.set_name(key);
        define(
            scope,
            prototype,
            key.into(),
            function.into(),
            v8::PropertyAttribute::NONE,
        )?;
    }
    let tag = v8_string(scope, shape.tag)?;
    define(
        scope,
        prototype,
        v8::Symbol::get_to_string_tag(scope).into(),
        tag.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    )?;
    let object = v8::Object::new(scope);
    object
        .set_prototype(scope, prototype.into())
        .filter(|set| *set)?;
    Some(object)
}

fn define<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
    value: v8::Local<'s, v8::Value>,
    attributes: v8::PropertyAttribute,
) -> Option<()> {
    object
        .define_own_property(scope, key, value, attributes)
        .filter(|defined| *defined)
        .map(|_| ())
}

fn stub_extension_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let kind = args
        .data()
        .int32_value(scope)
        .and_then(|index| StubReturn::ALL.get(usize::try_from(index).ok()?).copied())
        .expect("WebGL extension stub method data is a StubReturn index");
    match kind {
        StubReturn::Undefined => rv.set_undefined(),
        StubReturn::False => rv.set_bool(false),
        StubReturn::Null => rv.set_null(),
        StubReturn::EmptyString => rv.set(v8::String::empty(scope).into()),
        StubReturn::LdrProfiles => {
            let ldr = v8str(scope, "ldr").into();
            rv.set(v8::Array::new_with_elements(scope, &[ldr]).into());
        }
        StubReturn::CreateObject => rv.set(v8::Object::new(scope).into()),
        StubReturn::CreateVertexArray => match super::new_vertex_array_handle(scope) {
            Some(handle) => rv.set(handle.into()),
            None => rv.set_null(),
        },
    }
}
