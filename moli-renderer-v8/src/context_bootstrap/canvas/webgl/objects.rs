use super::*;
use moli_webapi::{interfaces as api, webgl_values};
use moli_webgl::INVALID_VALUE;
pub(super) const EXTENSION_CONTEXT: &str = "__moliGLExtensionContext";
const ID: &str = "__moliGLName";
const TYPE: &str = "__moliGLKind";
const OWNER: &str = "__moliGLOwner";
const DELETED: &str = "__moliGLDeleted";

pub(super) fn attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cfg: Config,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    for (name, value) in [
        ("alpha", cfg.alpha),
        ("antialias", cfg.antialias),
        ("depth", cfg.depth),
        ("stencil", cfg.stencil),
        ("premultipliedAlpha", cfg.premultiplied_alpha),
        ("preserveDrawingBuffer", cfg.preserve_drawing_buffer),
        (
            "failIfMajorPerformanceCaveat",
            cfg.fail_if_major_performance_caveat,
        ),
        ("desynchronized", false),
        ("xrCompatible", false),
    ] {
        obj.create_data_property(
            scope,
            v8str(scope, name).into(),
            v8::Boolean::new(scope, value).into(),
        );
    }
    obj.create_data_property(
        scope,
        v8str(scope, "powerPreference").into(),
        v8str(scope, "default").into(),
    );
    obj
}

fn map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, ctx, OBJECTS)?.try_cast().ok()
}

fn key<'s>(scope: &mut v8::PinScope<'s, '_>, kind: Kind, id: u32) -> v8::Local<'s, v8::Value> {
    v8::Number::new(scope, ((kind as u64) << 32 | u64::from(id)) as f64).into()
}

pub(super) fn current_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    ctx: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, obj, OWNER)
        .zip(map(scope, ctx))
        .is_some_and(|(owner, registry)| owner.strict_equals(registry.into()))
}

pub(super) fn handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    obj: v8::Local<'s, v8::Object>,
    kind: Kind,
    state: &State,
    op: Op,
) -> Option<u32> {
    if get_private_value(scope, obj, TYPE).and_then(|v| v.uint32_value(scope)) != Some(kind as u32)
    {
        throw_type_error(scope, "Incorrect WebGL object type");
        return None;
    }
    let id = get_private_value(scope, obj, ID)?.uint32_value(scope)?;
    if !current_owner(scope, obj, ctx) {
        if METHODS[op as usize].name.starts_with("is") {
            return None;
        }
        state.error(INVALID_OPERATION);
        return None;
    }
    let deleting = METHODS[op as usize].name.starts_with("delete");
    if get_private_value(scope, obj, DELETED).is_some() {
        let object_key = key(scope, kind, id);
        if deleting {
            return None;
        }
        // GLES defers destruction while a shader is attached. It remains
        // queryable until detached, but a reused name belongs to a new wrapper.
        if kind == Kind::Shader
            && matches!(
                op,
                Op::GetShaderParameter
                    | Op::GetShaderInfoLog
                    | Op::GetShaderSource
                    | Op::DetachShader
            )
            && !map(scope, ctx)?.has(scope, object_key)?
        {
            return Some(id);
        }
        if METHODS[op as usize].name.starts_with("is") {
            return Some(0);
        }
        state.error(if op == Op::GetUniformLocation {
            INVALID_VALUE
        } else {
            INVALID_OPERATION
        });
        return None;
    }
    if kind == Kind::UniformLocation {
        let program = get_private_object(scope, obj, PROGRAM)?;
        if !get_private_value(scope, program, GENERATION)?
            .strict_equals(get_private_value(scope, obj, GENERATION)?)
            || (op != Op::GetUniform
                && !get_private_value(scope, ctx, PROGRAM)
                    .is_some_and(|p| p.strict_equals(program.into())))
        {
            state.error(INVALID_OPERATION);
            return None;
        }
    }
    if deleting {
        let k = key(scope, kind, id);
        map(scope, ctx)?.delete(scope, k);
        set_private_value(scope, obj, DELETED, v8::Boolean::new(scope, true).into());
    }
    Some(id)
}

fn object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    kind: Kind,
    id: u32,
    op: Op,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Value>> {
    if id == 0 && kind != Kind::UniformLocation {
        return Some(v8::null(scope).into());
    }
    let registry = map(scope, ctx)?;
    let k = key(scope, kind, id);
    if kind != Kind::UniformLocation
        && !METHODS[op as usize].name.starts_with("create")
        && op != Op::FenceSync
    {
        let existing = registry.get(scope, k)?;
        return Some(if existing.is_undefined() {
            v8::null(scope).into()
        } else {
            existing
        });
    }
    let obj = wrapper(scope, kind, id)?;
    set_private_value(scope, obj, OWNER, registry.into());
    if kind == Kind::UniformLocation {
        let program = args.get(0).try_cast::<v8::Object>().ok()?;
        let generation = get_private_value(scope, program, GENERATION)?;
        set_private_value(scope, obj, PROGRAM, program.into());
        set_private_value(scope, obj, GENERATION, generation);
    } else {
        registry.set(scope, k, obj.into())?;
    }
    Some(obj.into())
}

pub(super) fn wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: Kind,
    id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let interface = match kind {
        Kind::Texture => api::WebGLTexture::DESCRIPTOR,
        Kind::Buffer => api::WebGLBuffer::DESCRIPTOR,
        Kind::Program => api::WebGLProgram::DESCRIPTOR,
        Kind::Shader => api::WebGLShader::DESCRIPTOR,
        Kind::Framebuffer => api::WebGLFramebuffer::DESCRIPTOR,
        Kind::Renderbuffer => api::WebGLRenderbuffer::DESCRIPTOR,
        Kind::VertexArrayObject => api::WebGLVertexArrayObject::DESCRIPTOR,
        Kind::UniformLocation => api::WebGLUniformLocation::DESCRIPTOR,
        Kind::Sampler => api::WebGLSampler::DESCRIPTOR,
        Kind::Query => api::WebGLQuery::DESCRIPTOR,
        Kind::Sync => api::WebGLSync::DESCRIPTOR,
        Kind::TransformFeedback => api::WebGLTransformFeedback::DESCRIPTOR,
    };
    let obj = interface.new_instance(scope).ok()?;
    set_private_value(
        scope,
        obj,
        ID,
        v8::Integer::new_from_unsigned(scope, id).into(),
    );
    set_private_value(
        scope,
        obj,
        TYPE,
        v8::Integer::new(scope, kind as i32).into(),
    );
    Some(obj)
}

fn extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key = format!("__moliWebGLExt_{name}");
    let owner = if name == "WEBGL_lose_context" {
        ctx
    } else {
        map(scope, ctx)?.into()
    };
    if let Some(ext) = get_private_value(scope, owner, &key) {
        return Some(ext);
    }
    let ext = match name {
        "WEBGL_debug_renderer_info" => {
            moli_webapi::webgl::build_webgl_debug_renderer_info_object(scope)?
        }
        "WEBGL_lose_context" => {
            // Workers support the extension without exposing its constructor.
            let ext = moli_webapi::webgl::build_webgl_lose_context_object(scope)
                .unwrap_or_else(|| v8::Object::new(scope));
            let lose = v8::Function::builder(loss::lose_context)
                .data(ctx.into())
                .build(scope)?;
            let restore = v8::Function::builder(loss::restore_context)
                .data(ctx.into())
                .build(scope)?;
            ext.create_data_property(scope, v8str(scope, "loseContext").into(), lose.into());
            ext.create_data_property(scope, v8str(scope, "restoreContext").into(), restore.into());
            ext
        }
        _ => {
            let ext = v8::Object::new(scope);
            let constants: &[(&str, u32)] = match name {
                "EXT_texture_filter_anisotropic" => &[
                    ("TEXTURE_MAX_ANISOTROPY_EXT", 0x84fe),
                    ("MAX_TEXTURE_MAX_ANISOTROPY_EXT", 0x84ff),
                ],
                "OES_vertex_array_object" => {
                    set_private_value(scope, ext, EXTENSION_CONTEXT, ctx.into());
                    set_private_value(scope, ext, OWNER, owner.into());
                    for op in [
                        Op::CreateVertexArray,
                        Op::BindVertexArray,
                        Op::IsVertexArray,
                        Op::DeleteVertexArray,
                    ] {
                        let method = &METHODS[op as usize];
                        let function = v8::Function::builder(invoke)
                            .data(v8::Integer::new(scope, op as i32).into())
                            .length(method.params.len() as i32)
                            .constructor_behavior(v8::ConstructorBehavior::Throw)
                            .build(scope)?;
                        let name = v8_string(scope, &format!("{}OES", method.name))?;
                        ext.create_data_property(scope, name.into(), function.into());
                    }
                    &[("VERTEX_ARRAY_BINDING_OES", 0x85b5)]
                }
                "OES_texture_half_float" => &[("HALF_FLOAT_OES", 0x8d61)],
                "OES_standard_derivatives" => &[("FRAGMENT_SHADER_DERIVATIVE_HINT_OES", 0x8b8b)],
                "EXT_color_buffer_half_float" => &[
                    ("RGBA16F_EXT", 0x881a),
                    ("RGB16F_EXT", 0x881b),
                    ("FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT", 0x8211),
                    ("UNSIGNED_NORMALIZED_EXT", 0x8c17),
                ],
                _ => &[],
            };
            for &(n, v) in constants {
                ext.create_data_property(
                    scope,
                    v8str(scope, n).into(),
                    v8::Integer::new_from_unsigned(scope, v).into(),
                );
            }
            ext
        }
    };
    set_private_value(scope, owner, &key, ext.into());
    Some(ext.into())
}

pub(super) fn result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: Op,
    value: Value,
) -> Option<v8::Local<'s, v8::Value>> {
    Some(match value {
        Value::Null | Value::Void => v8::null(scope).into(),
        Value::Bool(v) => v8::Boolean::new(scope, v).into(),
        Value::Number(v) => v8::Number::new(scope, v).into(),
        Value::Text(s) if op == Op::GetExtension => extension(scope, ctx, &s)?,
        Value::Text(s) => v8_string(scope, &s)?.into(),
        Value::Object(kind, id) => object(scope, ctx, kind, id, op, args)?,
        Value::Objects(kind, ids) => {
            let arr = v8::Array::new(scope, ids.len() as i32);
            for (n, id) in ids.into_iter().enumerate() {
                let v = object(scope, ctx, kind, id, op, args)?;
                arr.set_index(scope, n as u32, v);
            }
            arr.into()
        }
        Value::Strings(names) => {
            let arr = v8::Array::new(scope, names.len() as i32);
            for (n, value) in names.into_iter().enumerate() {
                let s = v8_string(scope, &value)?;
                arr.set_index(scope, n as u32, s.into());
            }
            arr.into()
        }
        Value::Bools(v) => {
            let arr = v8::Array::new(scope, v.len() as i32);
            for (n, value) in v.into_iter().enumerate() {
                arr.set_index(scope, n as u32, v8::Boolean::new(scope, value).into());
            }
            arr.into()
        }
        Value::Ints(v) => moli_webapi::webgl::webgl_int32_array(scope, &v),
        Value::Uints(v) => moli_webapi::webgl::webgl_uint32_array(scope, &v),
        Value::Floats(v) => moli_webapi::webgl::webgl_float32_array(scope, &v),
        Value::Precision([min, max, precision]) => {
            let obj = api::WebGLShaderPrecisionFormat::DESCRIPTOR
                .new_instance(scope)
                .ok()?;
            for (slot, value) in [
                (webgl_values::RANGE_MIN, min),
                (webgl_values::RANGE_MAX, max),
                (webgl_values::PRECISION, precision),
            ] {
                set_private_value(scope, obj, slot, v8::Integer::new(scope, value).into());
            }
            obj.into()
        }
        Value::Active(name, size, ty) => {
            let obj = api::WebGLActiveInfo::DESCRIPTOR.new_instance(scope).ok()?;
            let s = v8_string(scope, &name)?;
            set_private_value(scope, obj, webgl_values::ACTIVE_NAME, s.into());
            set_private_value(
                scope,
                obj,
                webgl_values::ACTIVE_TYPE,
                v8::Integer::new_from_unsigned(scope, ty).into(),
            );
            set_private_value(
                scope,
                obj,
                webgl_values::ACTIVE_SIZE,
                v8::Integer::new(scope, size).into(),
            );
            obj.into()
        }
        Value::Bytes(_) | Value::Created(_) => return None,
    })
}
