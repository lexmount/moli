//! Native CanvasImageSource pixel snapshots.
pub(super) use moli_webapi::canvas_context_values::CanvasImageSource;
use moli_image::RgbaImage;
use std::sync::Arc;
use super::backing_store::{canvas_like_origin_clean, canvas_like_pixels_copy};
use super::image_bitmap::image_bitmap_pixels_copy;
use crate::{
    context_bootstrap::throw_dom_exception_value, native_bridge::CanvasImageSize,
    web_api_interfaces,
};

pub(in crate::context_bootstrap) fn image_source_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    size: CanvasImageSize,
) -> Option<(Vec<u8>, u32, u32)> {
    let realm = scope.get_current_context();
    let (pixels, width, height, _, origin_clean) =
        image_source_pixels_with_presentation_size(scope, source, Some(realm), size)?;
    if !origin_clean {
        throw_dom_exception_value(
            scope,
            "The image source is not origin-clean.",
            "SecurityError",
        );
        return None;
    }
    Some((pixels, width, height))
}

pub(super) fn image_source_pixels_with_presentation_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    realm: Option<v8::Local<'s, v8::Context>>,
    size: CanvasImageSize,
) -> Option<(Vec<u8>, u32, u32, (f64, f64), bool)> {
    if web_api_interfaces::VideoFrame::is_instance(scope, source) {
        return moli_webapi::video_frame::rendered_pixels(scope, source).map(
            |(bytes, width, height)| {
                (bytes, width, height, (f64::from(width), f64::from(height)), true)
            },
        );
    }
    if web_api_interfaces::ImageBitmap::is_instance(scope, source) {
        let pixels = image_bitmap_pixels_copy(scope, source);
        if pixels.is_none() {
            throw_dom_exception_value(scope, "The ImageBitmap is detached.", "InvalidStateError");
        }
        return pixels.map(|(bytes, width, height)| {
            (bytes, width, height, (f64::from(width), f64::from(height)), true)
        });
    }
    if web_api_interfaces::HTMLImageElement::is_instance(scope, source)
        || web_api_interfaces::SVGImageElement::is_instance(scope, source)
    {
        let (pixels, presentation_size, origin_clean) =
            image_element_pixels(scope, source, realm?, size)?;
        Some((
            pixels.rgba.clone(),
            pixels.width,
            pixels.height,
            presentation_size,
            origin_clean,
        ))
    } else if web_api_interfaces::HTMLCanvasElement::is_instance(scope, source)
        || web_api_interfaces::OffscreenCanvas::is_instance(scope, source)
    {
        canvas_like_pixels_copy(scope, source).map(|(bytes, width, height)| {
            (bytes, width, height, (f64::from(width), f64::from(height)), canvas_like_origin_clean(scope, source))
        })
    } else {
        // Video elements still need a native pixel producer.
        None
    }
}

pub(super) fn image_source_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    size: CanvasImageSize,
) -> Option<(moli_image::PixelLease, bool)> {
    // Decoded images are immutable and can be shared. Mutable canvas and
    // media sources need an owned snapshot at the time of this call.
    if web_api_interfaces::HTMLImageElement::is_instance(scope, source)
        || web_api_interfaces::SVGImageElement::is_instance(scope, source)
    {
        let realm = scope.get_current_context();
        let (image, _, origin_clean) = image_element_pixels(scope, source, realm, size)?;
        return Some((image, origin_clean));
    }
    let (pixels, origin_clean) = if web_api_interfaces::VideoFrame::is_instance(scope, source) {
        (
            moli_webapi::video_frame::rendered_pixels(scope, source)?,
            true,
        )
    } else if web_api_interfaces::ImageBitmap::is_instance(scope, source) {
        let Some((rgba, width, height, origin_clean)) = image_bitmap_pixels_copy(scope, source)
        else {
            throw_dom_exception_value(scope, "The ImageBitmap is detached.", "InvalidStateError");
            return None;
        };
        ((rgba, width, height), origin_clean)
    } else if web_api_interfaces::HTMLCanvasElement::is_instance(scope, source)
        || web_api_interfaces::OffscreenCanvas::is_instance(scope, source)
    {
        (
            canvas_like_pixels_copy(scope, source)?,
            canvas_like_origin_clean(scope, source),
        )
    } else {
        // Video elements still need a native pixel producer.
        return None;
    };
    let (rgba, width, height) = pixels;
    Some((
        Arc::new(RgbaImage {
            rgba,
            width,
            height,
        }),
        origin_clean,
    ))
}

fn image_element_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    realm: v8::Local<'s, v8::Context>,
    size: CanvasImageSize,
) -> Option<(moli_image::PixelLease, (f64, f64), bool)> {
    let (host, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, source)
            .ok()?;
    let origin = canvas_window_origin(realm)?;
    let caller = scope
        .get_incumbent_context()
        .unwrap_or_else(|| scope.get_current_context());
    if caller != realm
        && !canvas_window_origin(caller).is_some_and(|caller| caller.same_origin(&origin))
    {
        return None;
    }
    let input = unsafe { &*host }.canvas_image_source(handle, &origin)?;
    match input.pixels(size) {
        Ok(pixels) => pixels,
        Err(_) => {
            throw_dom_exception_value(scope, "Image pixels are unavailable.", "InvalidStateError");
            None
        }
    }
}

fn canvas_window_origin(context: v8::Local<'_, v8::Context>) -> Option<moli_url::WebOrigin> {
    let host = crate::util::context_host_ptr_from_context_slot(context)?;
    let host = unsafe { &*host };
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    if !host.window_execution_context_identity_is_current(identity) {
        return None;
    }
    let origin = host.window_document_origin(identity.dispatch_scope())?;
    Some(moli_url::WebOrigin::from_serialized(&origin))
}
