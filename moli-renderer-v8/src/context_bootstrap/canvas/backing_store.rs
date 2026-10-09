use moli_webapi_declare::WebApiInstance;
use std::{cell::Cell, ptr::NonNull};

use super::super::image_data::new_uint8_clamped_array_from_bytes;
use super::{OFFSCREEN_CANVAS_HEIGHT_SLOT, OFFSCREEN_CANVAS_WIDTH_SLOT};
use crate::util::{get_private_object, get_private_value, set_private_value};
use crate::webidl;
use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, node_runtime_and_handle_from_object_or_detached},
};
use moli_canvas::{byte_len as canvas_byte_len, encode_data_url, encode_jpeg_data_url};

use moli_webapi::canvas_context_values::CANVAS_BACKING_STORE_SLOT;
const CANVAS_ORIGIN_CLEAN_SLOT: &str = "__moliCanvasOriginClean";
pub(super) const CANVAS_OWNER_SLOT: &str = "__moliCanvasOwner";
const CANVAS_HAS_CONTEXT_SLOT: &str = "__moliCanvasHasContext";
const CANVAS_2D_CONTEXT_SLOT: &str = "__moliCanvas2DContext";
const CANVAS_BITMAP_VALID_SLOT: &str = "__moliCanvasBitmapValid";
const CANVAS_BITMAP_WIDTH_SLOT: &str = "__moliCanvasBitmapWidth";
const CANVAS_BITMAP_HEIGHT_SLOT: &str = "__moliCanvasBitmapHeight";
const CANVAS_BITMAP_OPAQUE_SLOT: &str = "__moliCanvasBitmapOpaque";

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
    if super::context2d::is_canvas_context_receiver(scope, context) {
        set_private_value(scope, canvas, CANVAS_2D_CONTEXT_SLOT, context.into());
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
    // An unconfigured GPU canvas has no pixel buffer.
    if !moli_webapi::webgpu::GPUCanvasContext::is_instance(scope, context) {
        let _ = ensure_canvas_like_backing_store(scope, canvas);
    }
}

pub(crate) fn canvas_like_has_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, canvas, CANVAS_HAS_CONTEXT_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
}

pub(in crate::context_bootstrap) fn canvas_like_origin_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::is_placeholder(scope, canvas)
        && let Some(surface) = super::super::webgpu::canvas::surface(scope, canvas)
    {
        return surface.origin_clean();
    }
    get_private_value(scope, canvas, CANVAS_ORIGIN_CLEAN_SLOT)
        .is_none_or(|value| value.boolean_value(scope))
}

pub(super) fn set_canvas_like_origin_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    clean: bool,
) {
    let value = v8::Boolean::new(scope, clean);
    set_private_value(scope, canvas, CANVAS_ORIGIN_CLEAN_SLOT, value.into());
}

#[cfg(test)]
pub(crate) fn taint_canvas_for_capture_test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    set_canvas_like_origin_clean(scope, canvas, false);
}

pub(crate) fn reset_canvas_like_backing_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) {
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::reset(scope, canvas) {
        return;
    }
    // HTML width/height attributes resize only a blank bitmaprenderer output.
    // A transferred bitmap retains its own natural dimensions and pixels.
    if has_valid_bitmap_output(scope, canvas) && html_canvas_identity(scope, canvas).is_some() {
        return;
    }
    set_canvas_like_origin_clean(scope, canvas, true);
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
    if let Some(context) = canvas_2d_context(scope, canvas) {
        super::context2d::reset_canvas_context_state(scope, context);
    }
    let Some((width, height)) = canvas_like_dimensions(scope, canvas) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    let Some(len) = canvas_byte_len(width, height) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    let pixels = blank_canvas_pixels(scope, canvas, len);
    let Some(bytes) = new_uint8_clamped_array_from_bytes(scope, pixels) else {
        remove_html_canvas_pixels(scope, canvas);
        return;
    };
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, bytes.into());
    if let Some(storage) = CanvasPixels::from_view(scope, bytes, width, height) {
        crate::context_bootstrap::media_streams::note_canvas_write(
            scope,
            canvas,
            storage.width,
            storage.height,
            || Some(storage.pixels_copy()),
        );
        replace_html_canvas_pixels(scope, canvas, storage);
    }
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
) -> Option<()> {
    let opaque = get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    let input = CanvasPixels::from_view(scope, data.pixels, data.width, data.height)?;
    // Keep attached canvas backings in straight-alpha RGBA format.
    let view = if opaque || data.premultiplied {
        let mut pixels = input.pixels_copy();
        if opaque {
            if !data.premultiplied {
                moli_canvas::premultiply_rgba8_in_place(&mut pixels)?;
            }
            for pixel in pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        } else {
            super::image_bitmap::unpremultiply_bitmap_pixels(&mut pixels, true);
        }
        new_uint8_clamped_array_from_bytes(scope, pixels)?
    } else {
        data.pixels
    };
    let storage = CanvasPixels::from_view(scope, view, data.width, data.height)?;
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, view.into());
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
        CANVAS_BITMAP_VALID_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    replace_html_canvas_pixels(scope, canvas, storage);
    Some(())
}

pub(super) fn transfer_canvas_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::active(scope, canvas) {
        let (bytes, width, height) = canvas_like_pixels_copy(scope, canvas)?;
        let data = moli_v8_util::array_buffer_from_bytes(scope, bytes)?;
        let bitmap = moli_webapi::image_bitmap::build_image_bitmap_from_rgba(scope, width, height, data)?;
        super::super::webgpu::canvas::reset(scope, canvas);
        return Some(bitmap);
    }
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        let (width, height) = canvas_like_dimensions(scope, canvas)?;
        let store = v8::ArrayBuffer::new_backing_store_from_vec(gl.pixels()?).make_shared();
        let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
        let bitmap =
            moli_webapi::image_bitmap::build_image_bitmap_from_rgba(scope, width, height, buffer)?;
        gl.reset(scope, canvas);
        return Some(bitmap);
    }
    let (pixels, width, height) = canvas_like_pixel_view(scope, canvas)?;
    let blank = blank_canvas_pixels(scope, canvas, pixels.byte_length());
    let replacement = new_uint8_clamped_array_from_bytes(scope, blank)?;
    let premultiplied = get_private_value(scope, canvas, CANVAS_BITMAP_PREMULTIPLIED_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    let bitmap = super::image_bitmap::build_image_bitmap_from_data(
        scope,
        super::image_bitmap::BitmapData {
            pixels,
            width,
            height,
            premultiplied,
        },
    )?;
    // Both allocations succeeded: move the old view without resetting drawing
    // state or the natural dimensions of a bitmaprenderer output.
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, replacement.into());
    set_private_value(
        scope,
        canvas,
        CANVAS_BITMAP_PREMULTIPLIED_SLOT,
        v8::Boolean::new(scope, false).into(),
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

fn blank_canvas_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    len: usize,
) -> Vec<u8> {
    let mut pixels = vec![0; len];
    if get_private_value(scope, canvas, CANVAS_BITMAP_OPAQUE_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    pixels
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
    if !canvas_like_origin_clean(scope, canvas) {
        webidl::throw_dom_exception(scope, "SecurityError", "Canvas is not origin-clean.");
        return None;
    }
    let (bytes, width, height) = canvas_like_pixels_copy(scope, canvas)?;
    if mime_type.eq_ignore_ascii_case("image/jpeg") {
        encode_jpeg_data_url(bytes, width, height, quality)
    } else {
        encode_data_url(&bytes, width, height)
    }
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
    get_private_object(scope, context, CANVAS_OWNER_SLOT)
}

pub(super) fn with_canvas_like_pixels_mut<'s, F>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    origin_clean: bool,
    mutate: F,
) -> bool
where
    F: FnOnce(&mut [u8], u32, u32),
{
    let Some(storage) = canvas_like_pixels(scope, canvas) else {
        return false;
    };
    // The backing store is private to the canvas and belongs to this isolate.
    // The pixel operation runs on the owner thread without calling JavaScript.
    let pixels = unsafe { std::slice::from_raw_parts_mut(storage.data().as_ptr(), storage.len()) };
    mutate(pixels, storage.width, storage.height);
    if !origin_clean {
        set_canvas_like_origin_clean(scope, canvas, false);
    }
    // Capture may only sample after the taint state of this write is known.
    crate::context_bootstrap::media_streams::note_canvas_write(
        scope,
        canvas,
        storage.width,
        storage.height,
        || Some(storage.pixels_copy()),
    );
    replace_html_canvas_pixels(scope, canvas, storage);
    true
}

/// Private, fixed-size canvas storage. Only immutable snapshots leave the
/// renderer thread. Multiple views in this thread may own the same backing.
#[derive(Clone)]
pub(crate) struct CanvasPixels {
    backing: v8::SharedRef<v8::BackingStore>,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl CanvasPixels {
    fn from_view<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        view: v8::Local<'s, v8::Uint8ClampedArray>,
        width: u32,
        height: u32,
    ) -> Option<Self> {
        let backing = view.buffer(scope)?.get_backing_store();
        if view.byte_offset() != 0
            || view.byte_length() != canvas_byte_len(width, height)?
            || view.byte_length() != backing.byte_length()
            || backing.is_shared()
            || backing.is_resizable_by_user_javascript()
        {
            return None;
        }
        Some(Self {
            backing,
            width,
            height,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.backing.byte_length()
    }

    fn data(&self) -> NonNull<u8> {
        self.backing
            .data()
            .map(NonNull::cast)
            .unwrap_or_else(NonNull::dangling)
    }

    pub(crate) fn same_storage(&self, other: &Self) -> bool {
        std::ptr::eq(&*self.backing, &*other.backing)
            && self.width == other.width
            && self.height == other.height
    }

    pub(crate) fn pixels_copy(&self) -> Vec<u8> {
        self.backing.iter().map(Cell::get).collect()
    }

    /// The caller must keep the isolate and the source allocation quiescent
    /// until the returned slice is dropped.
    pub(super) unsafe fn draw_source<'a>(
        &'a self,
        destination: &[u8],
    ) -> std::borrow::Cow<'a, [u8]> {
        if self.data().as_ptr().cast_const() == destination.as_ptr() {
            // A self draw must finish sampling the old pixels before writing.
            std::borrow::Cow::Owned(destination.to_vec())
        } else {
            // Canvas backings are disjoint allocations. The Canvas drawing
            // callback performs no script calls while it holds this borrow.
            let bytes = unsafe { std::slice::from_raw_parts(self.data().as_ptr(), self.len()) };
            std::borrow::Cow::Borrowed(bytes)
        }
    }

    #[cfg(any(test, feature = "webgl", feature = "webgpu"))]
    pub(crate) fn from_owned(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        assert_eq!(Some(rgba.len()), canvas_byte_len(width, height));
        Self {
            backing: v8::ArrayBuffer::new_backing_store_from_vec(rgba).make_shared(),
            width,
            height,
        }
    }
}

pub(crate) fn canvas_like_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    let storage = canvas_like_pixels(scope, canvas)?;
    Some((storage.pixels_copy(), storage.width, storage.height))
}

pub(super) fn canvas_like_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<CanvasPixels> {
    let (width, height) = canvas_like_dimensions(scope, canvas)?;
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        let data = gl.pixels()?;
        if canvas_byte_len(width, height)? != data.len() {
            return None;
        }
        return Some(CanvasPixels::from_owned(width, height, data));
    }
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::active(scope, canvas)
        || super::super::webgpu::canvas::is_placeholder(scope, canvas)
    {
        return super::super::webgpu::canvas::pixels(scope, canvas);
    }
    let view = ensure_canvas_like_backing_store(scope, canvas)?;
    CanvasPixels::from_view(scope, view, width, height)
}

fn ensure_canvas_like_backing_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Uint8ClampedArray>> {
    let (width, height) = canvas_like_dimensions(scope, canvas)?;
    let expected_len = canvas_byte_len(width, height)?;
    if let Some(existing) = get_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT)
        .and_then(|value| v8::Local::<v8::Uint8ClampedArray>::try_from(value).ok())
        && existing.byte_length() == expected_len
    {
        return Some(existing);
    }
    let pixels = blank_canvas_pixels(scope, canvas, expected_len);
    let bytes = new_uint8_clamped_array_from_bytes(scope, pixels)?;
    set_private_value(scope, canvas, CANVAS_BACKING_STORE_SLOT, bytes.into());
    if let Some(storage) = CanvasPixels::from_view(scope, bytes, width, height) {
        replace_html_canvas_pixels(scope, canvas, storage);
    }
    Some(bytes)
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
    storage: CanvasPixels,
) {
    let Some((runtime_ptr, handle)) = html_canvas_identity(scope, canvas) else {
        #[cfg(feature = "webgpu")]
        super::super::webgpu::canvas::queue_bitmap(scope, canvas);
        return;
    };
    let _ = unsafe { &mut *runtime_ptr }.replace_canvas_pixels(handle, storage);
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
