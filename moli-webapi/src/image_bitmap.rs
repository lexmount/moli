use crate::interfaces as web_api_interfaces;
use moli_canvas::{
    DrawImageBlit, ImageDataRect, ScaleFilter, byte_len, extract_image_data, flip_y_rgba8_in_place,
    scale_rgba8,
};
use moli_v8_util::{
    array_buffer_from_bytes, callback_data_index_value, callback_data_item, get_private_value,
    global_constructor_prototype, set_private_value, throw_range_error,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

const IMAGE_BITMAP_WIDTH_SLOT: &str = "__moliImageBitmapWidth";
const IMAGE_BITMAP_HEIGHT_SLOT: &str = "__moliImageBitmapHeight";
const IMAGE_BITMAP_RGBA_SLOT: &str = "__moliImageBitmapRGBA";

const IMAGE_BITMAP_DIMENSION_SLOTS: &[&str] = &[IMAGE_BITMAP_WIDTH_SLOT, IMAGE_BITMAP_HEIGHT_SLOT];

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ImageBitmap)]
struct ImageBitmapObjectDeclaration {
    #[webapi(slot = IMAGE_BITMAP_WIDTH_SLOT)]
    width: f64,
    #[webapi(slot = IMAGE_BITMAP_HEIGHT_SLOT)]
    height: f64,
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ImageBitmap, enumerable)]
struct ImageBitmapPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = image_bitmap_dimension_getter,
        data = callback_data_index_value(scope, 0)
    )]
    width: (),

    #[webapi(
        accessor_property,
        getter = image_bitmap_dimension_getter,
        data = callback_data_index_value(scope, 1)
    )]
    height: (),

    #[webapi(method, length = 0, callback = image_bitmap_close_callback)]
    close: (),
}

pub fn install_image_bitmap_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype = template.prototype_template(scope);
    ImageBitmapPrototypeDeclaration::initialize_prototype_template(scope, prototype);
}

pub fn build_image_bitmap_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let prototype = global_constructor_prototype(scope, "ImageBitmap")?;
    let bitmap = v8::Object::new(scope);
    if bitmap.set_prototype(scope, prototype.into()) != Some(true) {
        return None;
    }
    ImageBitmapObjectDeclaration::new(width as f64, height as f64)
        .initialize(scope, bitmap)
        .ok()?;
    Some(bitmap)
}

/// Bind immutable native RGBA storage to a fresh ImageBitmap. Closing one
/// bitmap drops its reference without mutating the captured source or clones.
pub fn build_image_bitmap_from_rgba<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    rgba: v8::Local<'s, v8::ArrayBuffer>,
) -> Option<v8::Local<'s, v8::Object>> {
    let bitmap = build_image_bitmap_object(scope, width, height)?;
    set_private_value(scope, bitmap, IMAGE_BITMAP_RGBA_SLOT, rgba.into());
    Some(bitmap)
}

#[derive(Clone, Copy, Default, PartialEq, webidl::WebIdlEnum)]
enum Orientation {
    #[default]
    #[webidl(token = "from-image")]
    FromImage,
    #[webidl(token = "flipY")]
    FlipY,
    None,
}

#[derive(Clone, Copy, Default, PartialEq, webidl::WebIdlEnum)]
enum ResizeQuality {
    #[default]
    Low,
    Medium,
    High,
    Pixelated,
}

#[derive(Clone, Copy, Default, webidl::WebIdlEnum)]
enum ColorSpaceConversion {
    #[default]
    Default,
    None,
}

#[derive(Clone, Copy, Default, webidl::WebIdlEnum)]
enum PremultiplyAlpha {
    #[default]
    Default,
    None,
    Premultiply,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "ImageBitmapOptions")]
struct ImageBitmapOptions {
    #[webidl(name = "colorSpaceConversion", converter = "enum", default = ColorSpaceConversion::Default)]
    _color_space_conversion: ColorSpaceConversion,
    #[webidl(converter = "enum", default = Orientation::FromImage)]
    image_orientation: Orientation,
    #[webidl(name = "premultiplyAlpha", converter = "enum", default = PremultiplyAlpha::Default)]
    premultiply_alpha: PremultiplyAlpha,
    #[webidl(converter = "enforce_range_unsigned_long")]
    resize_height: Option<u32>,
    #[webidl(converter = "enum", default = ResizeQuality::Low)]
    resize_quality: ResizeQuality,
    #[webidl(converter = "enforce_range_unsigned_long")]
    resize_width: Option<u32>,
}

/// Capture or transform an ImageBitmap using the same overloads in both realms.
pub fn resolve_image_bitmap_from_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    source: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) {
    let result = {
        v8::tc_scope!(let tc, scope);
        transform_image_bitmap(tc, args, source).ok_or_else(|| {
            tc.exception().unwrap_or_else(|| {
                crate::dom_exception::new_dom_exception_value(
                    tc,
                    "The source could not be converted to an ImageBitmap.",
                    "InvalidStateError",
                )
            })
        })
    };
    match result {
        Ok(bitmap) => resolver.resolve(scope, bitmap.into()),
        Err(error) => resolver.reject(scope, error),
    };
}

fn transform_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    // An options getter or integer conversion can close the source.
    let (crop, options) = match parse_bitmap_transform(scope, args) {
        Ok(transform) => transform,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return None;
        }
    };
    if crop.is_some_and(|rect| rect.width() == 0 || rect.height() == 0) {
        throw_range_error(
            scope,
            "The ImageBitmap crop width and height must be nonzero.",
        );
        return None;
    }
    let source = moli_webapi_declare::web_api_object_target(scope, source)?;
    let width = get_private_value(scope, source, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, source, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    if width == 0 || height == 0 {
        return None;
    }
    byte_len(width, height)?;
    let full_image = ImageDataRect::new(0, 0, width as i32, height as i32);
    let crop = crop.filter(|&rect| rect != full_image);
    let (crop_width, crop_height) =
        crop.map_or((width, height), |rect| (rect.width(), rect.height()));
    let (output_width, output_height) = resized_dimensions(crop_width, crop_height, &options)?;
    if output_width == 0 || output_height == 0 {
        return None;
    }
    byte_len(crop_width, crop_height)?;
    byte_len(output_width, output_height)?;

    let Some(rgba) = get_private_value(scope, source, IMAGE_BITMAP_RGBA_SLOT)
        .and_then(|value| value.try_cast::<v8::ArrayBuffer>().ok())
    else {
        return build_image_bitmap_object(scope, output_width, output_height);
    };
    let flip_y = options.image_orientation == Orientation::FlipY;
    let resize = (output_width, output_height) != (crop_width, crop_height);
    if crop.is_none() && !resize && !flip_y {
        return build_image_bitmap_from_rgba(scope, width, height, rgba);
    }

    let mut pixels = copy_bitmap_rgba(rgba);
    if let Some(crop) = crop {
        pixels = extract_image_data(&pixels, width, height, crop);
    }
    if resize {
        let blit = DrawImageBlit::new(
            0.0,
            0.0,
            f64::from(crop_width),
            f64::from(crop_height),
            0.0,
            0.0,
            f64::from(output_width),
            f64::from(output_height),
        )?;
        let filter = match (options.resize_quality, options.premultiply_alpha) {
            (ResizeQuality::Pixelated, _) => ScaleFilter::Nearest,
            (_, PremultiplyAlpha::None) => {
                // Fully transparent bitmap pixels contribute transparent black.
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    if pixel[3] == 0 {
                        pixel[..3].fill(0);
                    }
                }
                ScaleFilter::Bilinear
            }
            _ => ScaleFilter::BilinearPremultipliedAlpha,
        };
        pixels = scale_rgba8(
            &pixels,
            crop_width,
            crop_height,
            blit,
            0,
            0,
            output_width,
            output_height,
            filter,
        )?;
    }
    if flip_y {
        flip_y_rgba8_in_place(&mut pixels, output_width, output_height)?;
    }
    let rgba = array_buffer_from_bytes(scope, pixels)?;
    build_image_bitmap_from_rgba(scope, output_width, output_height, rgba)
}

fn parse_bitmap_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<(Option<ImageDataRect>, ImageBitmapOptions), webidl::WebIdlError> {
    let crop = match args.length() {
        0..=2 => None,
        3..=4 => {
            return Err(webidl::WebIdlError::custom_message(
                "The createImageBitmap crop overload requires sx, sy, sw, and sh.",
            ));
        }
        _ => {
            let mut coordinate = |index| {
                webidl::convert::<webidl::Long>(
                    scope,
                    args.get(index),
                    webidl::Context::argument("createImageBitmap", index as usize + 1),
                )
                .map(|value| value.0)
            };
            Some(ImageDataRect::new(
                coordinate(1)?,
                coordinate(2)?,
                coordinate(3)?,
                coordinate(4)?,
            ))
        }
    };
    let index = if crop.is_some() { 5 } else { 1 };
    let options = webidl::parse_dictionary(
        scope,
        args.get(index),
        webidl::Context::argument("createImageBitmap", index as usize + 1),
    )?
    .unwrap_or_default();
    Ok((crop, options))
}

fn resized_dimensions(width: u32, height: u32, options: &ImageBitmapOptions) -> Option<(u32, u32)> {
    let proportional = |resize: u32, side: u32, reference: u32| {
        u32::try_from((u64::from(resize) * u64::from(side)).div_ceil(u64::from(reference))).ok()
    };
    Some(match (options.resize_width, options.resize_height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, proportional(w, height, width)?),
        (None, Some(h)) => (proportional(h, width, height)?, h),
        (None, None) => (width, height),
    })
}

pub fn image_bitmap_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    if !web_api_interfaces::ImageBitmap::is_instance(scope, bitmap) {
        return None;
    }
    let bitmap = moli_webapi_declare::web_api_object_target(scope, bitmap)?;
    let rgba = get_private_value(scope, bitmap, IMAGE_BITMAP_RGBA_SLOT)?
        .try_cast::<v8::ArrayBuffer>()
        .ok()?;
    let width = get_private_value(scope, bitmap, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, bitmap, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    Some((copy_bitmap_rgba(rgba), width, height))
}

fn copy_bitmap_rgba(rgba: v8::Local<'_, v8::ArrayBuffer>) -> Vec<u8> {
    rgba.get_backing_store()
        .iter()
        .map(std::cell::Cell::get)
        .collect()
}

fn image_bitmap_dimension_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        IMAGE_BITMAP_DIMENSION_SLOTS,
        "ImageBitmap dimension slots",
    ) else {
        rv.set_uint32(0);
        return;
    };
    let value = get_private_value(scope, args.this(), slot)
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0);
    rv.set_uint32(value.max(0.0) as u32);
}

fn image_bitmap_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    for slot in IMAGE_BITMAP_DIMENSION_SLOTS {
        set_private_value(scope, args.this(), slot, v8::Number::new(scope, 0.0).into());
    }
    set_private_value(
        scope,
        args.this(),
        IMAGE_BITMAP_RGBA_SLOT,
        v8::undefined(scope).into(),
    );
    rv.set_undefined();
}
