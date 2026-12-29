use super::backing_store::canvas_like_has_context;
use crate::{
    context_bootstrap::{
        OwnerPromiseResult, new_dom_exception_value, owner_promise::OwnerPromiseSink,
    },
    native_bridge::CanvasImageSize,
    util::throw_type_error,
    web_api_interfaces, webidl,
};
use moli_file_api::BlobData;
use moli_image::RgbaImage;
pub(super) use moli_webapi::image_bitmap::install_image_bitmap_template_bindings;

#[derive(webidl::WebIdlEnum)]
enum ColorSpaceConversion {
    None,
    Default,
}

#[derive(webidl::WebIdlEnum)]
enum ImageOrientation {
    #[webidl(token = "from-image")]
    FromImage,
    #[webidl(token = "flipY")]
    FlipY,
}

#[derive(webidl::WebIdlEnum)]
enum PremultiplyAlpha {
    None,
    Premultiply,
    Default,
}

#[derive(webidl::WebIdlEnum)]
enum ResizeQuality {
    Pixelated,
    Low,
    Medium,
    High,
}

// Getters and conversions are observable even for settings the rasterizer doesn't use.
#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "ImageBitmapOptions")]
struct ImageBitmapOptions {
    #[webidl(name = "colorSpaceConversion", converter = "enum")]
    _color_space_conversion: Option<ColorSpaceConversion>,
    #[webidl(name = "imageOrientation", converter = "enum")]
    _image_orientation: Option<ImageOrientation>,
    #[webidl(name = "premultiplyAlpha", converter = "enum")]
    _premultiply_alpha: Option<PremultiplyAlpha>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    resize_height: Option<u32>,
    #[webidl(name = "resizeQuality", converter = "enum")]
    _resize_quality: Option<ResizeQuality>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    resize_width: Option<u32>,
}

fn bitmap_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<ImageBitmapOptions, webidl::WebIdlError> {
    let context = |index: i32| webidl::Context::argument("createImageBitmap", index as usize + 1);
    let index = match args.length() {
        1 | 2 => 1,
        3 | 4 => {
            return Err(webidl::WebIdlError::custom_message(
                "Failed to execute 'createImageBitmap' on 'Window': The crop overload requires at least 5 arguments.",
            ));
        }
        _ => 5,
    };
    for i in 1..index {
        webidl::argument::<webidl::Long>(scope, args, i, context(i))?;
    }
    Ok(webidl::parse_dictionary(scope, args.get(index), context(index))?.unwrap_or_default())
}

pub(crate) fn window_create_image_bitmap_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.is_construct_call() {
        throw_type_error(scope, "createImageBitmap is not a constructor");
        return;
    }
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'createImageBitmap' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    const INVALID_SOURCE: &str = "Failed to execute 'createImageBitmap' on 'Window': The provided value is not a valid image source.";
    let Ok(source) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(scope, INVALID_SOURCE);
        return;
    };
    let image_bitmap = web_api_interfaces::ImageBitmap::is_instance(scope, source);
    let blob = crate::blob::blob_data_from_object(scope, source);
    let video_frame = web_api_interfaces::VideoFrame::is_instance(scope, source);
    let image_data = web_api_interfaces::ImageData::is_instance(scope, source);
    let html_canvas = web_api_interfaces::HTMLCanvasElement::is_instance(scope, source);
    let offscreen_canvas = web_api_interfaces::OffscreenCanvas::is_instance(scope, source);
    let image_element = web_api_interfaces::HTMLImageElement::is_instance(scope, source)
        || web_api_interfaces::SVGImageElement::is_instance(scope, source);
    if !image_bitmap
        && blob.is_none()
        && !video_frame
        && !image_data
        && !html_canvas
        && !image_element
        && !offscreen_canvas
    {
        throw_type_error(scope, INVALID_SOURCE);
        return;
    }
    let options = match bitmap_options(scope, &args) {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };

    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    if image_bitmap {
        let _ = match moli_webapi::image_bitmap::snapshot_image_bitmap(scope, source) {
            Some(bitmap) => moli_v8_util::js::pending::resolve(scope, resolver, bitmap.into()),
            None => {
                let error = new_dom_exception_value(
                    scope,
                    "The source ImageBitmap is closed.",
                    "InvalidStateError",
                );
                moli_v8_util::js::pending::reject(scope, resolver, error)
            }
        };
        return;
    }
    if let Some(blob) = blob {
        create_image_bitmap_from_blob(scope, resolver, blob);
        return;
    }
    if offscreen_canvas && !canvas_like_has_context(scope, source) {
        let error = new_dom_exception_value(
            scope,
            "Failed to execute 'createImageBitmap' on 'Window': The ImageBitmap could not be allocated.",
            "InvalidStateError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        return;
    }

    let result = {
        v8::tc_scope!(let tc, scope);
        let bitmap = if image_data {
            moli_webapi::image_data::image_data_clone_payload_from_object(tc, source)
                .and_then(|data| bitmap_from_rgba(tc, data.bytes, data.width, data.height, true))
        } else {
            let size = if image_element {
                (options.resize_width != Some(0) && options.resize_height != Some(0)).then_some(
                    CanvasImageSize::Bitmap {
                        resize_width: options.resize_width,
                        resize_height: options.resize_height,
                    },
                )
            } else {
                Some(CanvasImageSize::NaturalPixels)
            };
            size.and_then(|size| bitmap_from_source(tc, source, size))
        };
        bitmap.ok_or_else(|| {
            tc.exception().unwrap_or_else(|| {
                new_dom_exception_value(
                    tc,
                    "The source could not be converted to an ImageBitmap.",
                    "InvalidStateError",
                )
            })
        })
    };
    let _ = match result {
        Ok(bitmap) => moli_v8_util::js::pending::resolve(scope, resolver, bitmap.into()),
        Err(error) => moli_v8_util::js::pending::reject(scope, resolver, error),
    };
}

// Creating a bitmap preserves the source's origin-clean flag. Reading its
// pixels back from a canvas is where that flag is enforced.
pub(super) fn bitmap_from_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    size: CanvasImageSize,
) -> Option<v8::Local<'s, v8::Object>> {
    let (image, origin_clean) = super::image_source::image_source_snapshot(scope, source, size)?;
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let RgbaImage {
        rgba,
        width,
        height,
    } = image.into_image();
    bitmap_from_rgba(scope, rgba, width, height, origin_clean)
}

fn bitmap_from_rgba<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    origin_clean: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = crate::blob::array_buffer_from_bytes(scope, pixels)?;
    moli_webapi::image_bitmap::build_image_bitmap_from_rgba(
        scope,
        width,
        height,
        data,
        origin_clean,
    )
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
        && let Some(bitmap) = bitmap_from_rgba(scope, image.rgba, image.width, image.height, true)
    {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, bitmap.into());
    } else {
        let error = new_dom_exception_value(
            scope,
            "The source image could not be decoded.",
            "InvalidStateError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
}
