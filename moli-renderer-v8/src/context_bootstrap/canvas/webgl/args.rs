use super::*;
use crate::{native_bridge::CanvasImageSize, web_api_interfaces, webidl};
use moli_webgl::{INVALID_VALUE, MAX_TRANSFER, Method, Source};
use webidl::AllowSharedBufferSource as Buffer;

type Output<'s> = Option<(Buffer<'s>, usize)>;

fn view_size(value: v8::Local<'_, v8::Value>) -> usize {
    if value.is_float64_array() || value.is_big_int64_array() || value.is_big_uint64_array() {
        8
    } else if value.is_float32_array() || value.is_int32_array() || value.is_uint32_array() {
        4
    } else if value.is_int16_array() || value.is_uint16_array() {
        2
    } else {
        1
    }
}

fn array_len<'s>(scope: &mut v8::PinScope<'s, '_>, o: v8::Local<'s, v8::Object>) -> Option<u32> {
    o.get(scope, v8str(scope, "length").into())?
        .uint32_value(scope)
}

pub(super) fn convert<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    ctx: v8::Local<'s, v8::Object>,
    state: &State,
    m: &Method,
) -> Option<(Call, Output<'s>)> {
    use Op::*;
    use Param::*;
    let mut c = Call::new(m.op);
    let mut output = None;
    let webgl2 = state.cfg.get().version == 2;
    let mut skip_uniform = false;
    let extended = args.length() >= 9;
    if matches!(m.op, TexImage2D | TexSubImage2D)
        && !extended
        && (args.length() != m.params.len() as i32
            || !moli_webapi::webgl::is_tex_image_source(scope, args.get(args.length() - 1)))
    {
        throw_type_error(scope, "No matching texture upload overload");
        return None;
    }
    let params = match m.op {
        TexImage2D if extended => &[Uint, Int, Int, Int, Int, Int, Uint, Uint, Bytes][..],
        TexSubImage2D if extended => &[Uint, Int, Int, Int, Int, Int, Uint, Uint, Bytes][..],
        _ => m.params,
    };
    let invalid = |code| {
        state.error(code);
        None
    };
    for (n, &ty) in params.iter().enumerate() {
        let idx = n as i32;
        let v = args.get(idx);
        c.args[n] = match ty {
            Uint => v.uint32_value(scope)?.into(),
            Int => v.int32_value(scope)?.into(),
            Bool => f64::from(v.boolean_value(scope)),
            Float => {
                let value = v.number_value(scope)?;
                if m.op == ClearColor && value.is_nan() {
                    f64::from(n == 3)
                } else {
                    value
                }
            }
            Offset => {
                let offset = v.number_value(scope)?.trunc();
                if matches!(m.op, VertexAttribPointer | VertexAttribIPointer)
                    && !(0.0..=i32::MAX as f64).contains(&offset)
                {
                    return invalid(INVALID_VALUE);
                }
                offset
            }
            Text => {
                let text = v.to_string(scope)?;
                if matches!(
                    m.op,
                    GetUniformLocation | GetAttribLocation | BindAttribLocation
                ) && text.length() > if webgl2 { 1024 } else { 256 }
                {
                    return invalid(INVALID_VALUE);
                }
                if text.length() > 1024 * 1024 {
                    return invalid(INVALID_VALUE);
                }
                c.strings.push(text.to_rust_string_lossy(scope));
                continue;
            }
            Handle(kind) | Nullable(kind) => {
                if v.is_null_or_undefined() && matches!(ty, Nullable(_)) {
                    // Null locations ignore the upload after Web IDL has
                    // converted the remaining arguments, including getters.
                    skip_uniform |= kind == Kind::UniformLocation;
                    continue;
                }
                let obj = match v.try_cast::<v8::Object>() {
                    Ok(o) => o,
                    Err(_) => {
                        throw_type_error(scope, "Expected a WebGL resource");
                        return None;
                    }
                };
                if m.op == GetUniform
                    && kind == Kind::UniformLocation
                    && get_private_object(scope, obj, PROGRAM)
                        .is_some_and(|p| !p.strict_equals(args.get(0)))
                {
                    return invalid(INVALID_OPERATION);
                }
                objects::handle(scope, ctx, obj, kind, state, m.op)?.into()
            }
            Names => {
                let obj = v.to_object(scope)?;
                let len = array_len(scope, obj)?;
                if len > 65536 {
                    return invalid(INVALID_VALUE);
                }
                let mut total = 0usize;
                for index in 0..len {
                    let text = obj.get_index(scope, index)?.to_string(scope)?;
                    total += text.length();
                    if total > 1024 * 1024 {
                        return invalid(INVALID_VALUE);
                    }
                    c.strings.push(text.to_rust_string_lossy(scope));
                }
                continue;
            }
            // A differently typed view takes the Web IDL sequence overload.
            // Convert its elements instead of reinterpreting their bits.
            Floats | Ints | Uints
                if !match ty {
                    Floats => v.is_float32_array(),
                    Ints => v.is_int32_array(),
                    _ => v.is_uint32_array(),
                } =>
            {
                let Ok(obj) = v.try_cast::<v8::Object>() else {
                    throw_type_error(scope, "Expected a WebGL sequence");
                    return None;
                };
                let len = array_len(scope, obj)?;
                if len as usize > MAX_TRANSFER / 4 {
                    return invalid(INVALID_VALUE);
                }
                for index in 0..len {
                    let item = obj.get_index(scope, index)?;
                    let bytes = match ty {
                        Floats => (item.number_value(scope)? as f32).to_ne_bytes(),
                        Ints => item.int32_value(scope)?.to_ne_bytes(),
                        _ => item.uint32_value(scope)?.to_ne_bytes(),
                    };
                    c.bytes.extend(bytes);
                }
                c.source = Source::Data;
                if !select_range(scope, args, m, n, &mut c.bytes, 4, state) {
                    return None;
                }
                continue;
            }
            Bytes | Floats | Ints | Uints => {
                let texture = matches!(
                    m.op,
                    TexImage2D | TexSubImage2D | TexImage3D | TexSubImage3D
                );
                if texture && extended && !v.is_array_buffer_view() {
                    let extra = webgl2 && args.length() > idx + 1;
                    if extra || (!webgl2 && !v.is_null_or_undefined()) {
                        throw_type_error(scope, "Expected an ArrayBufferView for texture upload");
                        return None;
                    }
                    if !v.is_null_or_undefined()
                        && !moli_webapi::webgl::is_tex_image_source(scope, v)
                    {
                        let offset = v.number_value(scope)?;
                        if offset < 0. {
                            return invalid(INVALID_VALUE);
                        }
                        c.source = Source::Offset(offset as usize);
                        continue;
                    }
                }
                if m.op == BufferData
                    && !v.is_array_buffer_view()
                    && !v.is_array_buffer()
                    && !v.is_shared_array_buffer()
                {
                    if v.is_null_or_undefined() {
                        return invalid(INVALID_VALUE);
                    }
                    c.args[n] = v.number_value(scope)?.trunc();
                    continue;
                }
                if matches!(ty, Bytes) && v.is_number() && (texture || m.op == ReadPixels) {
                    let x = v.number_value(scope)?;
                    if !webgl2 || x < 0. {
                        return invalid(INVALID_OPERATION);
                    }
                    c.source = Source::Offset(x as usize);
                    continue;
                }
                if texture
                    && v.is_null_or_undefined()
                    && (extended || !matches!(m.op, TexImage2D | TexSubImage2D))
                {
                    if matches!(m.op, TexSubImage2D | TexSubImage3D) {
                        return invalid(INVALID_VALUE);
                    }
                    continue;
                }
                if texture && !v.is_array_buffer_view() {
                    let Ok(obj) = v.try_cast::<v8::Object>() else {
                        throw_type_error(scope, "Expected a texture image source");
                        return None;
                    };
                    let (data, w, h) = if let Some((w, h)) =
                        moli_webapi::image_data::image_data_dimensions_from_object(scope, obj)
                    {
                        (
                            moli_webapi::image_data::image_data_bytes_from_object(scope, obj)?,
                            w,
                            h,
                        )
                    } else if webgl2
                        && super::super::state::gpu_canvas_enabled()
                        && !extended
                        && matches!(m.op, TexImage2D | TexSubImage2D)
                        && (web_api_interfaces::HTMLCanvasElement::is_instance(scope, obj)
                            || web_api_interfaces::OffscreenCanvas::is_instance(scope, obj))
                        && let Some(image) =
                            super::super::backing_store::canvas_texture_layer(scope, obj, &mut c)
                    {
                        image
                    } else {
                        super::super::image_source::image_source_pixels(
                            scope,
                            obj,
                            CanvasImageSize::NaturalPixels,
                        )?
                    };
                    if data.len() > MAX_TRANSFER {
                        return invalid(INVALID_VALUE);
                    }
                    if !extended {
                        let j = if m.op == TexImage2D { 3 } else { 4 };
                        c.args[6] = c.args[j];
                        c.args[7] = c.args[j + 1];
                        c.args[j] = w.into();
                        c.args[j + 1] = h.into();
                        if j == 3 {
                            c.args[5] = 0.
                        }
                    }
                    c.bytes = data;
                    c.source = Source::Image {
                        width: w,
                        height: h,
                        is_bitmap: web_api_interfaces::ImageBitmap::is_instance(scope, obj),
                    };
                    continue;
                }
                if texture && !extended {
                    throw_type_error(scope, "Missing texture dimensions");
                    return None;
                }
                if m.op == GetBufferSubData && !v.is_array_buffer_view() {
                    throw_type_error(scope, "Expected a destination ArrayBufferView");
                    return None;
                }
                let buffer = match webidl::convert::<Buffer>(
                    scope,
                    v,
                    webidl::Context::argument(m.name, n + 1),
                ) {
                    Ok(buffer) => buffer,
                    Err(_) => {
                        throw_type_error(scope, "Expected a BufferSource");
                        return None;
                    }
                };
                if buffer.byte_length() > MAX_TRANSFER {
                    return invalid(INVALID_VALUE);
                }
                if (texture || m.op == ReadPixels) && !valid_pixel_type(v, c.args[n - 1] as u32) {
                    return invalid(INVALID_OPERATION);
                }
                let stride = view_size(v);
                let out = matches!(m.op, ReadPixels | GetBufferSubData);
                let range = range(scope, args, m, n, stride, state)?;
                c.bytes = buffer.to_vec(scope);
                if !crop(&mut c.bytes, range) {
                    return invalid(INVALID_VALUE);
                }
                if out {
                    output = Some((buffer, range.0))
                }
                c.source = Source::Data;
                continue;
            }
        };
    }
    if m.query && !c.valid_query_enums(state.cfg.get().version) {
        return invalid(moli_webgl::INVALID_ENUM);
    }
    (!skip_uniform).then_some((c, output))
}

fn valid_pixel_type(value: v8::Local<'_, v8::Value>, ty: u32) -> bool {
    match ty {
        0x1400 => value.is_int8_array(),
        0x1401 => value.is_uint8_array() || value.is_uint8_clamped_array(),
        0x1402 => value.is_int16_array(),
        0x1403 | 0x140b | 0x8d61 | 0x8033 | 0x8034 | 0x8363 => value.is_uint16_array(),
        0x1404 => value.is_int32_array(),
        0x1406 => value.is_float32_array(),
        _ => value.is_uint32_array(),
    }
}

fn range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    m: &Method,
    n: usize,
    stride: usize,
    state: &State,
) -> Option<(usize, usize)> {
    if state.cfg.get().version == 1 {
        return Some((0, 0));
    }
    let offset = if m.op == Op::BufferData { 3 } else { n + 1 };
    if offset < m.params.len() || args.length() <= offset as i32 {
        return Some((0, 0));
    }
    let start = args.get(offset as i32).uint32_value(scope)? as usize;
    let length = if args.length() > offset as i32 + 1 {
        args.get(offset as i32 + 1).uint32_value(scope)? as usize
    } else {
        0
    };
    Some((start.checked_mul(stride)?, length.checked_mul(stride)?))
}

fn select_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    m: &Method,
    n: usize,
    data: &mut Vec<u8>,
    stride: usize,
    state: &State,
) -> bool {
    let Some(bounds) = range(scope, args, m, n, stride, state) else {
        return false;
    };
    if !crop(data, bounds) {
        state.error(INVALID_VALUE);
        return false;
    }
    true
}

fn crop(data: &mut Vec<u8>, (start, length): (usize, usize)) -> bool {
    if start > data.len() || length > data.len() - start {
        return false;
    }
    if start != 0 {
        data.drain(..start);
    }
    if length != 0 {
        data.truncate(length)
    }
    true
}
