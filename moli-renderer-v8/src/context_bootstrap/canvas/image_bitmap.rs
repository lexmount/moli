use super::backing_store::canvas_like_pixels_copy;
use crate::{
    context_bootstrap::new_dom_exception_value,
    native_bridge::CanvasImageSize,
    util::{
        context_host_ptr_from_global_bridge, get_private_value, set_private_value, throw_type_error,
    },
    web_api_interfaces, webidl,
};

mod options;
use options::{BitmapOptions, BitmapParameters};

#[derive(Debug)]
pub(crate) struct BitmapTaskResult {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    premultiplied: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum BitmapRejection {
    InvalidState,
}

pub(super) use moli_webapi::image_bitmap::{
    IMAGE_BITMAP_HEIGHT_SLOT, IMAGE_BITMAP_PIXELS_SLOT, IMAGE_BITMAP_PREMULTIPLIED_SLOT,
    IMAGE_BITMAP_WIDTH_SLOT, build_image_bitmap_object, detach_image_bitmap,
    install_image_bitmap_template_bindings,
};

pub(crate) fn window_create_image_bitmap_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.is_construct_call() {
        throw_type_error(scope, "createImageBitmap is not a constructor");
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    // Promise-returning Web IDL operations turn conversion failures (including
    // arbitrary getter exceptions) into rejections of the returned Promise.
    let parsed = {
        let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
        let mut conversion_scope = try_catch.init();
        match parse_bitmap_arguments(&mut conversion_scope, &args) {
            Ok(parsed) => Ok(parsed),
            Err(error) => {
                webidl::throw_error(&mut conversion_scope, &error);
                let exception = conversion_scope
                    .exception()
                    .unwrap_or_else(|| v8::undefined(&conversion_scope).into());
                conversion_scope.reset();
                Err(exception)
            }
        }
    };
    let (source, parameters) = match parsed {
        Ok(parsed) => parsed,
        Err(exception) => {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
            return;
        }
    };
    if parameters
        .crop
        .is_some_and(|[_, _, width, height]| width == 0 || height == 0)
    {
        let message = crate::util::v8str(scope, "The crop rectangle has a zero dimension.");
        let error = v8::Exception::range_error(scope, message);
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        return;
    }
    if parameters.options.resize_width == Some(0) || parameters.options.resize_height == Some(0) {
        reject_bitmap(scope, resolver);
        return;
    }
    // Snapshot only after all observable conversions, which may mutate or
    // detach the source. No V8 handles or live DOM state cross the task boundary.
    let input = {
        v8::tc_scope!(let tc, scope);
        source
            .snapshot(tc, &parameters)
            .ok_or_else(|| tc.exception())
    };
    let input = match input {
        Ok(input) => input,
        Err(Some(exception)) => {
            let _ = resolver.reject(scope, exception);
            return;
        }
        Err(None) => {
            reject_bitmap(scope, resolver);
            return;
        }
    };
    let producer = context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
        // SAFETY: the bridge points at this callback's live Window host.
        unsafe { &mut *host_ptr }.register_pending_bitmap_task(scope, resolver)
    });
    let Some(producer) = producer else {
        reject_bitmap(scope, resolver);
        return;
    };
    match input {
        BitmapInput::Pixels(image) => {
            let _ = producer.send(parameters.apply(image));
        }
        BitmapInput::Blob(bytes) => {
            let decode = move || {
                let result = moli_image::decode_raster_image(&bytes)
                    .map_err(|_| BitmapRejection::InvalidState)
                    .and_then(|decoded| parameters.apply(decoded.image));
                let _ = producer.send(result);
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(decode);
            } else {
                std::thread::spawn(decode);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum BitmapSourceKind {
    Blob,
    Canvas,
    ImageData,
    ImageBitmap,
    ImageElement,
    VideoFrame,
}

struct BitmapSource<'s> {
    object: v8::Local<'s, v8::Object>,
    kind: BitmapSourceKind,
}

impl<'s> webidl::WebIdlConverter<'s> for BitmapSource<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _options: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        let object = webidl::convert::<v8::Local<'s, v8::Object>>(scope, value, context)?;
        let kind = if crate::blob::blob_id_from_object(scope, object).is_some() {
            BitmapSourceKind::Blob
        } else if web_api_interfaces::OffscreenCanvas::is_instance(scope, object)
            || web_api_interfaces::HTMLCanvasElement::is_instance(scope, object)
        {
            BitmapSourceKind::Canvas
        } else if web_api_interfaces::ImageData::is_instance(scope, object) {
            BitmapSourceKind::ImageData
        } else if image_bitmap_receiver_branded(scope, object) {
            BitmapSourceKind::ImageBitmap
        } else if web_api_interfaces::HTMLImageElement::is_instance(scope, object)
            || web_api_interfaces::SVGImageElement::is_instance(scope, object)
        {
            BitmapSourceKind::ImageElement
        } else if web_api_interfaces::VideoFrame::is_instance(scope, object) {
            BitmapSourceKind::VideoFrame
        } else {
            return Err(webidl::WebIdlError::custom_message(
                "The value is not a supported ImageBitmapSource.",
            ));
        };
        Ok(Self { object, kind })
    }
}

enum BitmapInput {
    Blob(Vec<u8>),
    Pixels(moli_image::RgbaImage),
}

impl<'s> BitmapSource<'s> {
    fn snapshot(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        parameters: &BitmapParameters,
    ) -> Option<BitmapInput> {
        let (pixels, width, height) = match self.kind {
            BitmapSourceKind::Blob => {
                return crate::blob::blob_bytes_from_object(scope, self.object)
                    .map(BitmapInput::Blob);
            }
            BitmapSourceKind::Canvas => canvas_like_pixels_copy(scope, self.object)?,
            BitmapSourceKind::ImageData => {
                let data =
                    crate::context_bootstrap::image_data::image_data_clone_payload_from_object(
                        scope,
                        self.object,
                    )?;
                (data.bytes, data.width, data.height)
            }
            BitmapSourceKind::ImageBitmap => image_bitmap_pixels_copy(scope, self.object)?,
            BitmapSourceKind::ImageElement => {
                let size = if parameters.crop.is_some() {
                    CanvasImageSize::NaturalPixels
                } else {
                    CanvasImageSize::Bitmap {
                        resize_width: parameters.options.resize_width,
                        resize_height: parameters.options.resize_height,
                    }
                };
                super::image_source::image_source_pixels(scope, self.object, size)?
            }
            BitmapSourceKind::VideoFrame => {
                moli_webapi::video_frame::rendered_pixels(scope, self.object)?
            }
        };
        if width == 0 || height == 0 {
            return None;
        }
        moli_image::RgbaImage::try_new(width, height, pixels)
            .ok()
            .map(BitmapInput::Pixels)
    }
}

fn parse_bitmap_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<(BitmapSource<'s>, BitmapParameters), webidl::WebIdlError> {
    let context = |index| webidl::Context::argument("createImageBitmap", index);
    if args.length() == 0 {
        return Err(webidl::WebIdlError::missing_required(context(1)));
    }
    if matches!(args.length(), 3 | 4) {
        return Err(webidl::WebIdlError::custom_message(
            "The crop overload requires five arguments.",
        ));
    }
    let source = webidl::argument::<BitmapSource>(scope, args, 0, context(1))?;
    let crop = if args.length() >= 5 {
        let mut crop = [0; 4];
        for (index, coordinate) in crop.iter_mut().enumerate() {
            *coordinate = webidl::argument::<webidl::Long>(
                scope,
                args,
                index as i32 + 1,
                context(index + 2),
            )?
            .0;
        }
        Some(crop)
    } else {
        None
    };
    let options_index = if crop.is_some() { 5 } else { 1 };
    let options = webidl::parse_dictionary::<BitmapOptions>(
        scope,
        args.get(options_index),
        context(options_index as usize + 1),
    )?
    .unwrap_or_default();
    Ok((source, BitmapParameters { crop, options }))
}

pub(crate) fn settle_bitmap_task_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    result: Result<BitmapTaskResult, BitmapRejection>,
) {
    let bitmap = result.ok().and_then(|result| {
        let pixels =
            super::super::image_data::new_uint8_clamped_array_from_bytes(scope, result.pixels)?;
        build_image_bitmap_from_data(
            scope,
            BitmapData {
                pixels,
                width: result.width,
                height: result.height,
                premultiplied: result.premultiplied,
            },
        )
    });
    match bitmap {
        Some(bitmap) => {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, bitmap.into());
        }
        None => reject_bitmap(scope, resolver),
    }
}

fn reject_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) {
    let error = new_dom_exception_value(
        scope,
        "The image source could not be decoded or allocated.",
        "InvalidStateError",
    );
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

pub(super) fn image_bitmap_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    let data = image_bitmap_data(scope, bitmap)?;
    let mut pixels = vec![0; data.pixels.byte_length()];
    data.pixels.copy_contents(&mut pixels);
    unpremultiply_bitmap_pixels(&mut pixels, data.premultiplied);
    Some((pixels, data.width, data.height))
}

pub(super) struct BitmapData<'s> {
    pub(super) pixels: v8::Local<'s, v8::Uint8ClampedArray>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) premultiplied: bool,
}

pub(super) fn build_image_bitmap_from_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: BitmapData<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let bitmap = build_image_bitmap_object(scope, data.width, data.height)?;
    set_private_value(scope, bitmap, IMAGE_BITMAP_PIXELS_SLOT, data.pixels.into());
    set_private_value(
        scope,
        bitmap,
        IMAGE_BITMAP_PREMULTIPLIED_SLOT,
        v8::Boolean::new(scope, data.premultiplied).into(),
    );
    Some(bitmap)
}

pub(super) fn image_bitmap_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<BitmapData<'s>> {
    let bitmap = moli_webapi_declare::web_api_object_target(scope, bitmap)?;
    let width = get_private_value(scope, bitmap, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, bitmap, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    let view = v8::Local::<v8::Uint8ClampedArray>::try_from(get_private_value(
        scope,
        bitmap,
        IMAGE_BITMAP_PIXELS_SLOT,
    )?)
    .ok()?;
    let premultiplied = get_private_value(scope, bitmap, IMAGE_BITMAP_PREMULTIPLIED_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    Some(BitmapData {
        pixels: view,
        width,
        height,
        premultiplied,
    })
}

pub(super) fn unpremultiply_bitmap_pixels(pixels: &mut [u8], premultiplied: bool) {
    if premultiplied {
        for pixel in pixels.chunks_exact_mut(4) {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255 + alpha / 2)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
}

pub(super) fn image_bitmap_receiver_branded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    web_api_interfaces::ImageBitmap::is_instance(scope, receiver)
}

use crate::context_bootstrap::{OwnerPromiseResult, owner_promise::OwnerPromiseSink};
use moli_file_api::BlobData;
use moli_image::RgbaImage;
fn bitmap_from_rgba<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = crate::blob::array_buffer_from_bytes(scope, pixels)?;
    moli_webapi::image_bitmap::build_image_bitmap_from_rgba(scope, width, height, data)
}

pub(crate) fn create_image_bitmap_from_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    blob: BlobData,
) {
    if !blob.is_empty()
        && blob.len() <= moli_image::MAX_ENCODED_IMAGE_BYTES
        && let Ok(handle) = tokio::runtime::Handle::try_current()
        && let Some(sink) = OwnerPromiseSink::register(scope, resolver)
    {
        handle.spawn(async move {
            sink.send(OwnerPromiseResult::ImageBitmap(decode_blob(blob).await));
        });
    } else {
        settle_blob_bitmap(scope, resolver, None);
    }
}

async fn decode_blob(blob: BlobData) -> Option<RgbaImage> {
    // Bound parallel reads and decodes even when a model starts all its textures at once.
    static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _permit = DECODERS.acquire().await.ok()?;
    let bytes = if let Some(bytes) = blob.memory_bytes() {
        bytes
    } else {
        let (send, receive) = tokio::sync::oneshot::channel();
        blob.read_all(Box::new(move |result| {
            let _ = send.send(result);
        }));
        receive.await.ok()?.ok()?.into()
    };
    tokio::task::spawn_blocking(move || moli_image::decode_raster_image(&bytes))
        .await
        .ok()?
        .ok()
        .map(|decoded| decoded.image)
}

pub(in crate::context_bootstrap) fn settle_blob_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    image: Option<RgbaImage>,
) {
    if let Some(image) = image
        && let Some(bitmap) = bitmap_from_rgba(scope, image.rgba, image.width, image.height)
    {
        let _ = resolver.resolve(scope, bitmap.into());
    } else {
        let error = new_dom_exception_value(
            scope,
            "The source image could not be decoded.",
            "InvalidStateError",
        );
        let _ = resolver.reject(scope, error);
    }
}
