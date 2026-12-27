//! Convert the texture upload overloads at the WebIDL boundary.

use super::{is_webgl2_context, web_api_interfaces};
use moli_webapi_declare::WebApiInstance;
use moli_webidl as webidl;

const TEX_IMAGE_2D: &str = "WebGLRenderingContext.texImage2D";
const TEX_IMAGE_3D: &str = "WebGL2RenderingContext.texImage3D";

pub(super) fn tex_image_2d<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let result = match args.length() {
        6 => validate_image_source_upload(scope, &args),
        9.. => {
            let webgl2 = is_webgl2_context(scope, args.this());
            validate_sized_upload(scope, &args, TEX_IMAGE_2D, 6, webgl2)
        }
        _ => Err(webidl::WebIdlError::custom_message(
            "WebGLRenderingContext.texImage2D: No overload matches the number of arguments",
        )),
    };
    if let Err(error) = result {
        webidl::throw_error(scope, &error);
    }
}

pub(super) fn tex_image_3d<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() < 10 {
        webidl::throw_type_error(
            scope,
            "WebGL2RenderingContext.texImage3D: 10 arguments required",
        );
        return;
    }
    if let Err(error) = validate_sized_upload(scope, &args, TEX_IMAGE_3D, 7, true) {
        webidl::throw_error(scope, &error);
    }
}

fn validate_image_source_upload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<(), webidl::WebIdlError> {
    // The short overload takes one of the native image interfaces.
    if tex_image_source(scope, args.get(5)).is_none() {
        return Err(webidl::WebIdlError::cannot_convert(
            webidl::Context::argument(TEX_IMAGE_2D, 6),
            "TexImageSource",
        ));
    }
    validate_upload_parameters(scope, args, TEX_IMAGE_2D, 3)
}

fn validate_sized_upload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &'static str,
    format_index: i32,
    webgl2: bool,
) -> Result<(), webidl::WebIdlError> {
    validate_upload_parameters(scope, args, method, format_index)?;
    let source_index = format_index + 2;
    let source = args.get(source_index);
    let context = webidl::Context::argument(method, source_index as usize + 1);
    if webgl2 && args.length() > source_index + 1 {
        // The extra source offset selects the non-nullable view overload.
        validate_pixels(scope, source, context)?;
        webidl::argument::<webidl::UnsignedLongLong>(
            scope,
            args,
            source_index + 1,
            webidl::Context::argument(method, source_index as usize + 2),
        )?;
    } else if !source.is_null_or_undefined() {
        if source.is_array_buffer_view() || !webgl2 {
            validate_pixels(scope, source, context)?;
        } else if tex_image_source(scope, source).is_none() {
            // WebGL 2 also accepts a numeric pixel unpack buffer offset.
            webidl::convert::<webidl::LongLong>(scope, source, context)?;
        }
    }
    Ok(())
}

fn validate_upload_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &'static str,
    format_index: i32,
) -> Result<(), webidl::WebIdlError> {
    // The target, format, and type are GLenum. The intervening level,
    // internal format, and any dimensions/border are signed longs.
    webidl::argument::<webidl::UnsignedLong>(scope, args, 0, webidl::Context::argument(method, 1))?;
    for index in 1..format_index {
        let context = webidl::Context::argument(method, index as usize + 1);
        webidl::argument::<webidl::Long>(scope, args, index, context)?;
    }
    for index in [format_index, format_index + 1] {
        let context = webidl::Context::argument(method, index as usize + 1);
        webidl::argument::<webidl::UnsignedLong>(scope, args, index, context)?;
    }
    Ok(())
}

fn validate_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
    context: webidl::Context,
) -> Result<(), webidl::WebIdlError> {
    if !source.is_array_buffer_view() {
        return Err(webidl::WebIdlError::cannot_convert(
            context,
            "ArrayBufferView",
        ));
    }
    webidl::convert::<webidl::AllowSharedBufferSource>(scope, source, context)?;
    Ok(())
}

pub fn tex_image_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
) -> Option<WebApiInstance<'s>> {
    let source = v8::Local::<v8::Object>::try_from(source).ok()?;
    WebApiInstance::resolve_any(
        scope,
        source,
        &[
            web_api_interfaces::ImageData::DESCRIPTOR,
            web_api_interfaces::HTMLImageElement::DESCRIPTOR,
            web_api_interfaces::HTMLCanvasElement::DESCRIPTOR,
            web_api_interfaces::HTMLVideoElement::DESCRIPTOR,
            web_api_interfaces::OffscreenCanvas::DESCRIPTOR,
            web_api_interfaces::ImageBitmap::DESCRIPTOR,
            web_api_interfaces::VideoFrame::DESCRIPTOR,
        ],
    )
}
