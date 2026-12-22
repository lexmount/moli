use super::super::image_data::{ImageDataColorSpace, ImageDataPixelFormat};
use super::{OFFSCREEN_CANVAS_HEIGHT_SLOT, OFFSCREEN_CANVAS_WIDTH_SLOT};
use super::{pixels::CanvasImage, settings::Canvas2dSettings};
use crate::util::{get_private_object, get_private_value, set_private_value};
use crate::webidl;
use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, node_runtime_and_handle_from_object_or_detached},
};
use moli_canvas::{AlphaMode, PixelBuffer};
use moli_webapi_declare::WebApiInstance;

use moli_webapi::canvas_context_values::CANVAS_BACKING_STORE_SLOT;
pub(super) const CANVAS_OWNER_SLOT: &str = "__moliCanvasOwner";
const CANVAS_HAS_CONTEXT_SLOT: &str = "__moliCanvasHasContext";
const CANVAS_2D_CONTEXT_SLOT: &str = "__moliCanvas2DContext";
const CANVAS_BITMAP_VALID_SLOT: &str = "__moliCanvasBitmapValid";
const CANVAS_BITMAP_WIDTH_SLOT: &str = "__moliCanvasBitmapWidth";
const CANVAS_BITMAP_HEIGHT_SLOT: &str = "__moliCanvasBitmapHeight";
const CANVAS_BITMAP_PREMULTIPLIED_SLOT: &str = "__moliCanvasBitmapPremultiplied";
const CANVAS_BITMAP_OPAQUE_SLOT: &str = "__moliCanvasBitmapOpaque";
const CANVAS_COLOR_SPACE_SLOT: &str = "__moliCanvasColorSpace";
const CANVAS_PIXEL_FORMAT_SLOT: &str = "__moliCanvasPixelFormat";
const CANVAS_ORIGIN_CLEAN_SLOT: &str = "__moliCanvasOriginClean";

pub(in crate::context_bootstrap) fn canvas_origin_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    let canvas = moli_webapi_declare::web_api_object_target(scope, canvas).unwrap_or(canvas);
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::is_placeholder(scope, canvas)
        && let Some(surface) = super::super::webgpu::canvas::surface(scope, canvas)
    {
        return surface.origin_clean();
    }
    get_private_value(scope, canvas, CANVAS_ORIGIN_CLEAN_SLOT)
        .is_none_or(|value| value.boolean_value(scope))
}

pub(super) fn set_canvas_origin_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    clean: bool,
) {
    let canvas = moli_webapi_declare::web_api_object_target(scope, canvas).unwrap_or(canvas);
    set_private_value(
        scope,
        canvas,
        CANVAS_ORIGIN_CLEAN_SLOT,
        v8::Boolean::new(scope, clean).into(),
    );
}

pub(super) fn require_canvas_origin_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    if canvas_origin_clean(scope, canvas) {
        true
    } else {
        webidl::throw_dom_exception(
            scope,
            "SecurityError",
            "The canvas bitmap is not origin-clean",
        );
        false
    }
}

pub(crate) fn attach_canvas_like_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
) {
    if !super::native_webgl_enabled()
        && canvas_owner_from_context(scope, context).is_none()
        && (moli_webapi::interfaces::WebGLRenderingContext::is_instance(scope, context)
            || moli_webapi::interfaces::WebGL2RenderingContext::is_instance(scope, context))
    {
        let dimensions = canvas_like_dimensions(scope, canvas);
        moli_webapi::webgl::initialize_viewport(scope, dimensions, context);
    }
    set_private_value(scope, context, CANVAS_OWNER_SLOT, canvas.into());
    let is_2d = super::context2d::is_canvas_context_receiver(scope, context);
    if is_2d {
        set_private_value(scope, canvas, CANVAS_2D_CONTEXT_SLOT, context.into());
        set_private_value(
            scope,
            canvas,
            CANVAS_BITMAP_PREMULTIPLIED_SLOT,
            v8::Boolean::new(scope, true).into(),
        );
        let settings = Canvas2dSettings::for_context(scope, context);
        set_canvas_pixel_settings(scope, canvas, settings.color_space, settings.pixel_format());
        set_private_value(
            scope,
            canvas,
            CANVAS_BITMAP_OPAQUE_SLOT,
            v8::Boolean::new(scope, !settings.alpha).into(),
        );
    }
    set_private_value(
        scope,
        canvas,
        CANVAS_HAS_CONTEXT_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    #[cfg(feature = "webgl")]
    if super::webgl::for_canvas(scope, canvas).is_some() {
        return;
    }
    if is_2d {
        // Acquiring the first 2D context initializes its configured bitmap,
        // including opaque alpha, even if dimensions allocated a blank surface.
        reset_canvas_like_backing_store(scope, canvas);
    } else if !moli_webapi::webgpu::GPUCanvasContext::is_instance(scope, context) {
        let _ = ensure_canvas_like_backing_store(scope, canvas);
    }
}

#[cfg(feature = "webgpu")]
pub(crate) fn canvas_like_has_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, canvas, CANVAS_HAS_CONTEXT_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
}

#[cfg(test)]
pub(crate) fn taint_canvas_for_capture_test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    set_canvas_origin_clean(scope, canvas, false);
}

pub(crate) fn reset_canvas_like_backing_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::reset(scope, canvas) {
        return;
    }
    reset_bitmap(scope, canvas, true);
}

pub(super) fn clear_canvas_context_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    let origin_clean = canvas_origin_clean(scope, canvas);
    reset_bitmap(scope, canvas, origin_clean);
}

fn reset_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    origin_clean: bool,
) {
    // HTML width/height attributes resize only a blank bitmaprenderer output.
    // A transferred bitmap retains its own natural dimensions and pixels.
    if has_valid_bitmap_output(scope, canvas) && html_canvas_identity(scope, canvas).is_some() {
        return;
    }
    set_canvas_origin_clean(scope, canvas, origin_clean);
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        return gl.reset(scope, canvas);
    }
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_VALID_SLOT,
        v8::Boolean::new(scope, false).into(),
    );
    let context = canvas_2d_context(scope, canvas);
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_PREMULTIPLIED_SLOT,
        v8::Boolean::new(scope, context.is_some()).into(),
    );
    if let Some(context) = context {
        super::context2d::reset_canvas_context_state(scope, context);
    }
    let Some((width, height)) = canvas_like_dimensions(scope, canvas) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    let Some(image) = blank_canvas_image(scope, canvas, width, height) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    let Some(bytes) = image.into_view(scope) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, bytes.into());
    replace_html_canvas_pixels(scope, canvas, bytes, width, height, true);
}

pub(super) fn initialize_canvas_bitmap_renderer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    alpha: bool,
) {
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_OPAQUE_SLOT,
        v8::Boolean::new(scope, !alpha).into(),
    );
    set_private_value(
        scope,
        canvas,
        CANVAS_HAS_CONTEXT_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    clear_canvas_bitmap_output(scope, canvas);
}

pub(super) fn clear_canvas_bitmap_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    set_canvas_pixel_settings(
        scope,
        canvas,
        ImageDataColorSpace::Srgb,
        ImageDataPixelFormat::RgbaUnorm8,
    );
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_VALID_SLOT,
        v8::Boolean::new(scope, false).into(),
    );
    reset_canvas_like_backing_store(scope, canvas);
}

pub(super) fn set_canvas_bitmap_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    data: super::image_bitmap::BitmapData<'s>,
) {
    set_canvas_origin_clean(scope, canvas, data.origin_clean);
    set_canvas_pixel_settings(scope, canvas, data.color_space, data.pixel_format);
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, data.pixels.into());
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_WIDTH_SLOT,
        v8::Integer::new_from_unsigned(scope, data.width).into(),
    );
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_HEIGHT_SLOT,
        v8::Integer::new_from_unsigned(scope, data.height).into(),
    );
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_PREMULTIPLIED_SLOT,
        v8::Boolean::new(scope, data.premultiplied).into(),
    );
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_VALID_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    replace_html_canvas_pixels(scope, canvas, data.pixels, data.width, data.height, false);
}

pub(super) fn transfer_canvas_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (pixels, width, height) = canvas_like_pixel_view(scope, canvas)?;
    let (color_space, pixel_format) = canvas_pixel_settings(scope, canvas);
    let premultiplied = get_private_value(scope, canvas, CANVAS_BITMAP_PREMULTIPLIED_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    let origin_clean = canvas_origin_clean(scope, canvas);
    let bitmap = super::image_bitmap::build_image_bitmap_from_data(
        scope,
        super::image_bitmap::BitmapData {
            pixels,
            width,
            height,
            premultiplied,
            color_space,
            pixel_format,
            origin_clean,
        },
    )?;
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        gl.reset(scope, canvas);
        return Some(bitmap);
    }
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::reset(scope, canvas) {
        return Some(bitmap);
    }
    let replacement = blank_canvas_image(scope, canvas, width, height)?.into_view(scope)?;
    // Both allocations succeeded: move the old view without resetting drawing
    // state or the natural dimensions of a bitmaprenderer output.
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, replacement.into());
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_PREMULTIPLIED_SLOT,
        v8::Boolean::new(scope, premultiplied).into(),
    );
    Some(bitmap)
}

fn has_valid_bitmap_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, canvas, CANVAS_BITMAP_VALID_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
}

fn blank_canvas_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    width: u32,
    height: u32,
) -> Option<CanvasImage> {
    let (color_space, pixel_format) = canvas_pixel_settings(scope, canvas);
    let mut pixels = PixelBuffer::blank_with_alpha_mode(
        width,
        height,
        pixel_format.native(),
        canvas_alpha_mode(scope, canvas),
    )?;
    if get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        pixels.force_opaque();
    }
    Some(CanvasImage {
        pixels,
        color_space,
        origin_clean: true,
    })
}

pub(super) fn canvas_2d_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, canvas, CANVAS_2D_CONTEXT_SLOT)
}

pub(crate) fn reset_html_canvas_backing_store_for_dimension_assignment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    namespace: Option<&str>,
    local_name: &str,
) {
    if namespace.is_some()
        || !unsafe { &*runtime_ptr }
            .dom_host()
            .is_html_element_named(handle, "canvas")
        || (!local_name.eq_ignore_ascii_case("width") && !local_name.eq_ignore_ascii_case("height"))
    {
        return;
    }
    #[cfg(feature = "webgpu")]
    if unsafe { &*runtime_ptr }
        .canvas_surface(handle)
        .is_some_and(|s| s.is_placeholder())
    {
        // Updating the element's reflected dimensions must not reset the
        // independently owned OffscreenCanvas or unregister its surface.
        return;
    }
    let Some(canvas) = crate::util::node_wrapper_from_handle(scope, handle) else {
        let _ = unsafe { &mut *runtime_ptr }.remove_canvas_pixels(handle);
        return;
    };
    #[cfg(feature = "webgl")]
    if super::webgl::for_canvas(scope, canvas).is_some() {
        return reset_canvas_like_backing_store(scope, canvas);
    }
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::reset(scope, canvas) {
        return;
    }
    if get_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT).is_none() {
        let _ = unsafe { &mut *runtime_ptr }.remove_canvas_pixels(handle);
        return;
    }
    reset_canvas_like_backing_store(scope, canvas);
}

pub(crate) fn canvas_like_to_data_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    mime_type: &str,
    quality: Option<f64>,
) -> Option<String> {
    if !super::layers::require_closed(scope, canvas) || !require_canvas_origin_clean(scope, canvas)
    {
        return None;
    }
    let pixels = canvas_image_snapshot(scope, canvas);
    let encode = super::CanvasBlobEncodeJob::new(pixels, mime_type, quality);
    Some(
        encode
            .encode()
            .map_or_else(|| "data:,".to_owned(), super::CanvasBlobFile::into_data_url),
    )
}

pub(crate) fn canvas_context_owner_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let owner = canvas_owner_from_context(scope, instance.target());
    if let Some(canvas) = owner {
        rv.set(canvas.into());
    }
}

pub(super) fn canvas_owner_from_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = moli_webapi_declare::web_api_object_target(scope, context)?;
    get_private_object(scope, context, CANVAS_OWNER_SLOT)
}

pub(super) fn with_canvas_image_mut<'s, F>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    mutate: F,
) -> bool
where
    F: FnOnce(&mut CanvasImage),
{
    match try_with_canvas_image_mut(scope, canvas, |image| {
        mutate(image);
        Ok::<(), std::convert::Infallible>(())
    }) {
        Ok(changed) => changed,
        Err(never) => match never {},
    }
}

pub(super) fn try_with_canvas_image_mut<'s, E, F>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    mutate: F,
) -> Result<bool, E>
where
    F: FnOnce(&mut CanvasImage) -> Result<(), E>,
{
    let Some((view, width, height)) = canvas_like_pixel_view(scope, canvas) else {
        return Ok(false);
    };
    let (space, format) = canvas_pixel_settings(scope, canvas);
    let alpha_mode = canvas_alpha_mode(scope, canvas);
    let Some(mut image) = CanvasImage::from_view(view, width, height, format, space, alpha_mode)
    else {
        return Ok(false);
    };
    mutate(&mut image)?;
    if get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        image.pixels.force_opaque();
    }
    if write_bytes_to_view(scope, view, image.pixels.bytes()).is_none() {
        return Ok(false);
    }
    replace_html_canvas_pixels(scope, canvas, view, width, height, true);
    Ok(true)
}

#[cfg(feature = "webgpu")]
pub(crate) fn canvas_like_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    canvas_image_snapshot(scope, canvas)?.into_rgba8()
}

pub(super) fn canvas_image_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<CanvasImage> {
    let (view, width, height) = canvas_like_pixel_view(scope, canvas)?;
    let (color_space, format) = canvas_pixel_settings(scope, canvas);
    let alpha_mode = canvas_alpha_mode(scope, canvas);
    let mut image = CanvasImage::from_view(view, width, height, format, color_space, alpha_mode)?;
    image.origin_clean = canvas_origin_clean(scope, canvas);
    let opaque = get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    if opaque && canvas_2d_context(scope, canvas).is_none() {
        image.pixels.premultiply();
        image.pixels.force_opaque();
    }
    Some(image)
}

fn canvas_alpha_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> AlphaMode {
    if get_private_value(scope, canvas, CANVAS_BITMAP_PREMULTIPLIED_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        AlphaMode::Premultiplied
    } else {
        AlphaMode::Straight
    }
}

fn canvas_like_pixel_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::ArrayBufferView>, u32, u32)> {
    let (width, height) = canvas_like_dimensions(scope, canvas)?;
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        let data = gl.pixels()?;
        if moli_canvas::byte_len(width, height)? != data.len() {
            return None;
        }
        let store = v8::ArrayBuffer::new_backing_store_from_vec(data).make_shared();
        let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
        let view = v8::Uint8ClampedArray::new(scope, buffer, 0, buffer.byte_length())?;
        return Some((view.into(), width, height));
    }
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::active(scope, canvas)
        || super::super::webgpu::canvas::is_placeholder(scope, canvas)
    {
        let image = super::super::webgpu::canvas::pixels(scope, canvas)?;
        let (width, height) = (image.pixels.width(), image.pixels.height());
        return Some((image.into_view(scope)?, width, height));
    }
    let view = ensure_canvas_like_backing_store(scope, canvas)?;
    Some((view, width, height))
}

fn ensure_canvas_like_backing_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::ArrayBufferView>> {
    let (width, height) = canvas_like_dimensions(scope, canvas)?;
    let (_, format) = canvas_pixel_settings(scope, canvas);
    let expected_len = format.byte_len(width, height)?;
    if let Some(existing) = get_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT)
        .and_then(|value| v8::Local::<v8::ArrayBufferView>::try_from(value).ok())
        && existing.byte_length() == expected_len
        && existing.is_float16_array() == (format == ImageDataPixelFormat::RgbaFloat16)
    {
        return Some(existing);
    }
    let image = blank_canvas_image(scope, canvas, width, height)?;
    let bytes = image.into_view(scope)?;
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, bytes.into());
    replace_html_canvas_pixels(scope, canvas, bytes, width, height, false);
    Some(bytes)
}

fn set_canvas_pixel_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    color_space: ImageDataColorSpace,
    format: ImageDataPixelFormat,
) {
    let space = crate::util::v8str(scope, color_space.label());
    set_private_value(scope, canvas, CANVAS_COLOR_SPACE_SLOT, space.into());
    let format = crate::util::v8str(scope, format.label());
    set_private_value(scope, canvas, CANVAS_PIXEL_FORMAT_SLOT, format.into());
}

fn canvas_pixel_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> (ImageDataColorSpace, ImageDataPixelFormat) {
    let color_space = get_private_value(scope, canvas, CANVAS_COLOR_SPACE_SLOT)
        .and_then(|value| value.to_string(scope))
        .and_then(|value| value.to_rust_string_lossy(scope).parse().ok())
        .unwrap_or(ImageDataColorSpace::Srgb);
    let format = get_private_value(scope, canvas, CANVAS_PIXEL_FORMAT_SLOT)
        .and_then(|value| value.to_string(scope))
        .and_then(|value| value.to_rust_string_lossy(scope).parse().ok())
        .unwrap_or_default();
    (color_space, format)
}

pub(crate) fn html_canvas_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, canvas).ok()?;
    unsafe { &*runtime_ptr }
        .dom_host()
        .is_html_element_named(handle, "canvas")
        .then_some((runtime_ptr, handle))
}

fn replace_html_canvas_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    view: v8::Local<'s, v8::ArrayBufferView>,
    width: u32,
    height: u32,
    notify_capture: bool,
) {
    let Some((runtime_ptr, handle)) = html_canvas_identity(scope, canvas) else {
        #[cfg(feature = "webgpu")]
        super::super::webgpu::canvas::queue_bitmap(scope, canvas);
        return;
    };
    let host = unsafe { &mut *runtime_ptr };
    let (color_space, format) = canvas_pixel_settings(scope, canvas);
    let alpha_mode = canvas_alpha_mode(scope, canvas);
    let opaque_bitmap = get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
        && canvas_2d_context(scope, canvas).is_none();
    let Some(backing) = view.buffer(scope).map(|buffer| buffer.get_backing_store()) else {
        host.remove_canvas_pixels(handle);
        return;
    };
    if view.byte_offset() != 0
        || view.byte_length() != backing.byte_length()
        || format.byte_len(width, height) != Some(view.byte_length())
        || backing.is_shared()
        || backing.is_resizable_by_user_javascript()
    {
        host.remove_canvas_pixels(handle);
        return;
    }
    let pixels = CanvasPixels {
        backing,
        width,
        height,
        color_space,
        format,
        alpha_mode,
        opaque_bitmap,
    };
    if notify_capture {
        crate::context_bootstrap::media_streams::note_canvas_write(
            scope,
            canvas,
            width,
            height,
            || pixels.pixels_copy(),
        );
    }
    host.replace_canvas_pixels(handle, pixels);
}

/// The canvas owns the backing on its renderer thread. Paint snapshots
/// convert its pixels lazily and retain an independent immutable copy.
#[derive(Clone)]
pub(crate) struct CanvasPixels {
    backing: v8::SharedRef<v8::BackingStore>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    color_space: ImageDataColorSpace,
    format: ImageDataPixelFormat,
    alpha_mode: AlphaMode,
    opaque_bitmap: bool,
}

impl CanvasPixels {
    pub(crate) fn len(&self) -> usize {
        self.backing.byte_length()
    }

    pub(crate) fn same_storage(&self, other: &Self) -> bool {
        std::ptr::eq(&*self.backing, &*other.backing)
            && self.width == other.width
            && self.height == other.height
            && self.color_space == other.color_space
            && self.format == other.format
            && self.alpha_mode == other.alpha_mode
            && self.opaque_bitmap == other.opaque_bitmap
    }

    pub(crate) fn pixels_copy(&self) -> Option<Vec<u8>> {
        let bytes = self.backing.iter().map(std::cell::Cell::get).collect();
        let mut pixels = PixelBuffer::new_with_alpha_mode(
            self.width,
            self.height,
            self.format.native(),
            self.alpha_mode,
            bytes,
        )?;
        if self.opaque_bitmap {
            pixels.premultiply();
            pixels.force_opaque();
        }
        CanvasImage {
            pixels,
            color_space: self.color_space,
            origin_clean: false,
        }
        .into_rgba8()
        .map(|(bytes, _, _)| bytes)
    }

    #[cfg(test)]
    pub(crate) fn from_owned(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        assert_eq!(Some(rgba.len()), moli_canvas::byte_len(width, height));
        Self {
            backing: v8::ArrayBuffer::new_backing_store_from_vec(rgba).make_shared(),
            width,
            height,
            color_space: ImageDataColorSpace::Srgb,
            format: ImageDataPixelFormat::RgbaUnorm8,
            alpha_mode: AlphaMode::Straight,
            opaque_bitmap: false,
        }
    }
}

fn remove_html_canvas_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    let Some((runtime_ptr, handle)) = html_canvas_identity(scope, canvas) else {
        return;
    };
    let _ = unsafe { &mut *runtime_ptr }.remove_canvas_pixels(handle);
}

pub(in crate::context_bootstrap) fn canvas_like_dimensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(u32, u32)> {
    if has_valid_bitmap_output(scope, canvas) {
        let width =
            get_private_value(scope, canvas, CANVAS_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
        let height =
            get_private_value(scope, canvas, CANVAS_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
        return Some((width, height));
    }
    if let Some((runtime, handle)) = html_canvas_identity(scope, canvas) {
        return unsafe { &*runtime }
            .dom_host()
            .dom()
            .element(handle)
            .map(crate::native_bridge::element::canvas_dimensions);
    }
    let width = canvas_like_dimension(scope, canvas, OFFSCREEN_CANVAS_WIDTH_SLOT, "width")?;
    let height = canvas_like_dimension(scope, canvas, OFFSCREEN_CANVAS_HEIGHT_SLOT, "height")?;
    Some((width, height))
}

fn canvas_like_dimension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    slot: &str,
    public_name: &'static str,
) -> Option<u32> {
    let value = get_private_value(scope, canvas, slot)
        .and_then(|value| value.number_value(scope))
        .or_else(|| webidl::optional_number_property(scope, canvas, public_name))
        .unwrap_or(0.0);
    Some(value.max(0.0).trunc() as u32)
}

fn write_bytes_to_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: v8::Local<'s, v8::ArrayBufferView>,
    bytes: &[u8],
) -> Option<()> {
    if view.byte_length() != bytes.len() {
        return None;
    }
    let backing_store = view.buffer(scope)?;
    let data = backing_store.data()?;
    let ptr = data.as_ptr() as *mut u8;
    let byte_offset = view.byte_offset();
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.add(byte_offset), bytes.len());
    }
    Some(())
}
