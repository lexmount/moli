use super::backing_store::{
    canvas_like_origin_clean, canvas_like_pixels_copy, set_canvas_like_origin_clean,
};
use crate::{
    context_bootstrap::new_dom_exception_value,
    native_bridge::CanvasImageSize,
    util::{context_host_ptr_from_global_bridge, set_private_value, throw_type_error},
    web_api_interfaces, webidl,
};

use moli_webapi_declare::WebApiInstance;

mod options;
use options::{BitmapOptions, BitmapParameters};

#[derive(Debug)]
pub(crate) struct BitmapTaskResult {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    premultiplied: bool,
    origin_clean: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum BitmapRejection {
    InvalidState,
}

pub(super) use moli_webapi::image_bitmap::{
    IMAGE_BITMAP_PIXELS_SLOT, IMAGE_BITMAP_PREMULTIPLIED_SLOT, build_image_bitmap_object,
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
            let _ = resolver.reject(scope, exception);
            return;
        }
    };
    if parameters
        .crop
        .is_some_and(|[_, _, width, height]| width == 0 || height == 0)
    {
        let message = crate::util::v8str(scope, "The crop rectangle has a zero dimension.");
        let error = v8::Exception::range_error(scope, message);
        let _ = resolver.reject(scope, error);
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
        BitmapInput::Blob(data) => {
            if data.is_empty() || data.len() > moli_image::MAX_ENCODED_IMAGE_BYTES {
                let _ = producer.send(Err(BitmapRejection::InvalidState));
                return;
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = producer.send(
                        decode_blob(data)
                            .await
                            .ok_or(BitmapRejection::InvalidState)
                            .and_then(|image| parameters.apply(image)),
                    );
                });
            } else {
                data.read_all(Box::new(move |result| {
                    std::thread::spawn(move || {
                        let _ = producer.send(
                            result
                                .map_err(|_| BitmapRejection::InvalidState)
                                .and_then(|bytes| {
                                    moli_image::decode_raster_image(&bytes)
                                        .map_err(|_| BitmapRejection::InvalidState)
                                        .and_then(|decoded| parameters.apply(decoded.image))
                                }),
                        );
                    });
                }));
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
    instance: WebApiInstance<'s>,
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
        let unsupported = || {
            webidl::WebIdlError::custom_message("The value is not a supported ImageBitmapSource.")
        };
        let instance = WebApiInstance::from_object(scope, object).ok_or_else(unsupported)?;
        let kind = if instance.implements(scope, web_api_interfaces::Blob::DESCRIPTOR) {
            BitmapSourceKind::Blob
        } else if instance.implements(scope, web_api_interfaces::OffscreenCanvas::DESCRIPTOR)
            || instance.implements(scope, web_api_interfaces::HTMLCanvasElement::DESCRIPTOR)
        {
            BitmapSourceKind::Canvas
        } else if instance.implements(scope, web_api_interfaces::ImageData::DESCRIPTOR) {
            BitmapSourceKind::ImageData
        } else if instance.implements(scope, web_api_interfaces::ImageBitmap::DESCRIPTOR) {
            BitmapSourceKind::ImageBitmap
        } else if instance.implements(scope, web_api_interfaces::HTMLImageElement::DESCRIPTOR)
            || instance.implements(scope, web_api_interfaces::SVGImageElement::DESCRIPTOR)
        {
            BitmapSourceKind::ImageElement
        } else if instance.implements(scope, web_api_interfaces::VideoFrame::DESCRIPTOR) {
            BitmapSourceKind::VideoFrame
        } else {
            return Err(unsupported());
        };
        Ok(Self { instance, kind })
    }
}

enum BitmapInput {
    Blob(BlobData),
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
                return moli_webapi::blob::blob_data_from_instance(scope, self.instance)
                    .map(BitmapInput::Blob);
            }
            BitmapSourceKind::Canvas => canvas_like_pixels_copy(scope, self.instance.target())?,
            BitmapSourceKind::ImageData => {
                let data =
                    crate::context_bootstrap::image_data::image_data_clone_payload_from_object(
                        scope,
                        self.instance.target(),
                    )?;
                (data.bytes, data.width, data.height)
            }
            BitmapSourceKind::ImageBitmap => {
                moli_webapi::image_bitmap::image_bitmap_pixels_copy(scope, self.instance)?
            }
            BitmapSourceKind::ImageElement => {
                let size = if parameters.crop.is_some() {
                    CanvasImageSize::NaturalPixels
                } else {
                    CanvasImageSize::Bitmap {
                        resize_width: parameters.options.resize_width,
                        resize_height: parameters.options.resize_height,
                    }
                };
                super::image_source::image_source_pixels(scope, self.instance, size)?
            }
            BitmapSourceKind::VideoFrame => {
                moli_webapi::video_frame::rendered_pixels(scope, self.instance)?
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
    let origin_clean = !matches!(
        source.kind,
        BitmapSourceKind::Canvas | BitmapSourceKind::ImageBitmap
    ) || canvas_like_origin_clean(scope, source.instance.target());
    Ok((
        source,
        BitmapParameters {
            crop,
            options,
            origin_clean,
        },
    ))
}

pub(crate) fn settle_bitmap_task_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    result: Result<BitmapTaskResult, BitmapRejection>,
) {
    let bitmap = result.ok().and_then(|result| {
        let bitmap = build_image_bitmap_object(scope, result.width, result.height)?;
        if !result.origin_clean {
            set_canvas_like_origin_clean(scope, bitmap, false);
        }
        let pixels =
            super::super::image_data::new_uint8_clamped_array_from_bytes(scope, result.pixels)?;
        set_private_value(scope, bitmap, IMAGE_BITMAP_PIXELS_SLOT, pixels.into());
        set_private_value(
            scope,
            bitmap,
            IMAGE_BITMAP_PREMULTIPLIED_SLOT,
            v8::Boolean::new(scope, result.premultiplied).into(),
        );
        Some(bitmap)
    });
    match bitmap {
        Some(bitmap) => {
            let _ = resolver.resolve(scope, bitmap.into());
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
    let _ = resolver.reject(scope, error);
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
