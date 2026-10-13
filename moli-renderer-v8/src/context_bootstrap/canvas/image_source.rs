//! Shared CanvasImageSource identity and native pixel snapshots.
use super::{
    backing_store::{canvas_image_snapshot, canvas_like_origin_clean},
    image_bitmap::image_bitmap_snapshot,
    pixels::CanvasImage,
};
use crate::{
    context_bootstrap::throw_dom_exception_value, native_bridge::CanvasImageSize, web_api_interfaces,
};

pub(in crate::context_bootstrap) struct CanvasImageSource;

impl CanvasImageSource {
    pub(in crate::context_bootstrap) const NAME: &'static str = "CanvasImageSource";

    pub(in crate::context_bootstrap) fn is_instance<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        source: v8::Local<'s, v8::Object>,
    ) -> bool {
        [
            web_api_interfaces::HTMLImageElement::DESCRIPTOR,
            web_api_interfaces::SVGImageElement::DESCRIPTOR,
            web_api_interfaces::HTMLVideoElement::DESCRIPTOR,
            web_api_interfaces::HTMLCanvasElement::DESCRIPTOR,
            web_api_interfaces::OffscreenCanvas::DESCRIPTOR,
            web_api_interfaces::ImageBitmap::DESCRIPTOR,
            web_api_interfaces::VideoFrame::DESCRIPTOR,
        ]
        .iter()
        .any(|interface| interface.is_instance(scope, source))
    }
}

pub(in crate::context_bootstrap) fn image_source_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    size: CanvasImageSize,
) -> Option<(Vec<u8>, u32, u32)> {
    image_source_image(scope, source, size)?.into_rgba8()
}

pub(super) fn image_source_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    size: CanvasImageSize,
) -> Option<CanvasImage> {
    let realm = scope.get_current_context();
    let (image, _, origin_clean) =
        image_source_image_with_presentation_size(scope, source, Some(realm), size)?;
    if !origin_clean {
        throw_dom_exception_value(
            scope,
            "The image source is not origin-clean.",
            "SecurityError",
        );
        return None;
    }
    Some(image)
}

pub(super) fn image_source_image_with_presentation_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    realm: Option<v8::Local<'s, v8::Context>>,
    size: CanvasImageSize,
) -> Option<(CanvasImage, (f64, f64), bool)> {
    let with_pixel_size = |image: CanvasImage, origin_clean| {
        let size = (f64::from(image.pixels.width()), f64::from(image.pixels.height()));
        (image, size, origin_clean)
    };
    if web_api_interfaces::VideoFrame::is_instance(scope, source) {
        let (bytes, width, height) = super::super::video_frame::rendered_pixels(scope, source)?;
        return CanvasImage::rgba8(width, height, bytes).map(|image| with_pixel_size(image, true));
    }
    if web_api_interfaces::ImageBitmap::is_instance(scope, source) {
        let pixels = image_bitmap_snapshot(scope, source);
        if pixels.is_none() {
            throw_dom_exception_value(scope, "The ImageBitmap is detached.", "InvalidStateError");
        }
        return pixels.map(|image| with_pixel_size(image, true));
    }
    if web_api_interfaces::HTMLImageElement::is_instance(scope, source)
        || web_api_interfaces::SVGImageElement::is_instance(scope, source)
    {
        let (host, handle) =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, source)
                .ok()?;
        let realm = realm?;
        let origin = canvas_window_origin(realm)?;
        let caller = scope.get_incumbent_context().unwrap_or(realm);
        if caller != realm
            && !canvas_window_origin(caller).is_some_and(|caller| caller.same_origin(&origin))
        {
            return None;
        }
        match unsafe { &*host }.canvas_image_pixels(handle, &origin, size) {
            Ok(pixels) => pixels.and_then(|(pixels, presentation_size, origin_clean)| {
                CanvasImage::rgba8(pixels.width, pixels.height, pixels.rgba.clone())
                    .map(|image| (image, presentation_size, origin_clean))
            }),
            Err(_) => {
                throw_dom_exception_value(
                    scope,
                    "The source image could not be decoded.",
                    "InvalidStateError",
                );
                None
            }
        }
    } else if web_api_interfaces::HTMLCanvasElement::is_instance(scope, source)
        || web_api_interfaces::OffscreenCanvas::is_instance(scope, source)
    {
        canvas_image_snapshot(scope, source)
            .map(|image| with_pixel_size(image, canvas_like_origin_clean(scope, source)))
    } else {
        // HTML video still needs a native pixel producer.
        None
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
