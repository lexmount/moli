use super::*;
use crate::webidl;
use moli_canvas::{ImageDataRect, byte_len, extract_image_data};

pub(super) fn create_cropped_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    if args.length() < 5 {
        throw_type_error(
            scope,
            "The createImageBitmap crop overload requires five arguments.",
        );
        return None;
    }
    let source = args.get(0).try_cast::<v8::Object>().ok();
    let Some(source) = source else {
        throw_type_error(scope, "createImageBitmap requires an image source.");
        return None;
    };
    let image_data = web_api_interfaces::ImageData::is_instance(scope, source);
    if !image_data
        && !web_api_interfaces::VideoFrame::is_instance(scope, source)
        && !web_api_interfaces::ImageBitmap::is_instance(scope, source)
        && !web_api_interfaces::HTMLCanvasElement::is_instance(scope, source)
        && !web_api_interfaces::OffscreenCanvas::is_instance(scope, source)
    {
        throw_type_error(scope, "createImageBitmap requires a native pixel source.");
        return None;
    }
    let mut coordinates = [0; 4];
    for (index, coordinate) in coordinates.iter_mut().enumerate() {
        match webidl::argument::<webidl::Long>(
            scope,
            args,
            index as i32 + 1,
            webidl::Context::argument("createImageBitmap", index + 2),
        ) {
            Ok(value) => *coordinate = value.0,
            Err(error) => {
                webidl::throw_error(scope, &error);
                return None;
            }
        }
    }
    let [x, y, width, height] = coordinates;
    if width == 0 || height == 0 {
        let message = v8::String::new(scope, "ImageBitmap crop dimensions must be nonzero.")?;
        let error = v8::Exception::range_error(scope, message);
        scope.throw_exception(error);
        return None;
    }
    let rect = ImageDataRect::new(x, y, width, height);
    byte_len(rect.width(), rect.height())?;
    let (pixels, width, height) = if image_data {
        let data = moli_webapi::image_data::image_data_clone_payload_from_object(scope, source)?;
        (data.bytes, data.width, data.height)
    } else {
        super::super::image_source::image_source_pixels(scope, source)?
    };
    if width == 0 || height == 0 {
        return None;
    }
    let cropped = extract_image_data(&pixels, width, height, rect);
    let buffer = crate::blob::array_buffer_from_bytes(scope, cropped)?;
    moli_webapi::image_bitmap::build_image_bitmap_from_rgba(
        scope,
        rect.width(),
        rect.height(),
        buffer,
    )
}
