use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, set_private_value,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
pub const IMAGE_BITMAP_WIDTH_SLOT: &str = "__moliImageBitmapWidth";
pub const IMAGE_BITMAP_HEIGHT_SLOT: &str = "__moliImageBitmapHeight";
pub const IMAGE_BITMAP_PIXELS_SLOT: &str = "__moliImageBitmapPixels";
pub const IMAGE_BITMAP_PREMULTIPLIED_SLOT: &str = "__moliImageBitmapPremultiplied";

const IMAGE_BITMAP_DIMENSION_SLOTS: &[&str] = &[IMAGE_BITMAP_WIDTH_SLOT, IMAGE_BITMAP_HEIGHT_SLOT];

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ImageBitmap, require_prototype)]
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
        resolved_getter = image_bitmap_dimension_getter,
        data = callback_data_index_value(scope, 0)
    )]
    width: (),

    #[webapi(
        accessor_property,
        resolved_getter = image_bitmap_dimension_getter,
        data = callback_data_index_value(scope, 1)
    )]
    height: (),

    #[webapi(method, length = 0, resolved_callback = image_bitmap_close_callback)]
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
    ImageBitmapObjectDeclaration::new(width as f64, height as f64)
        .bind(scope)
        .ok()
}

/// Bind a captured RGBA buffer to a new ImageBitmap.
pub fn build_image_bitmap_from_rgba<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    rgba: v8::Local<'s, v8::ArrayBuffer>,
) -> Option<v8::Local<'s, v8::Object>> {
    let pixels = v8::Uint8ClampedArray::new(scope, rgba, 0, rgba.byte_length())?;
    let bitmap = build_image_bitmap_object(scope, width, height)?;
    set_private_value(scope, bitmap, IMAGE_BITMAP_PIXELS_SLOT, pixels.into());
    Some(bitmap)
}

/// Clone the dimensions and immutable backing store of an open bitmap.
pub fn snapshot_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: WebApiInstance<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !source.implements(scope, web_api_interfaces::ImageBitmap::DESCRIPTOR) {
        return None;
    }
    let source = source.target();
    let width = get_private_value(scope, source, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, source, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    if width == 0 || height == 0 {
        return None;
    }
    let bitmap = build_image_bitmap_object(scope, width, height)?;
    for slot in [
        IMAGE_BITMAP_PIXELS_SLOT,
        IMAGE_BITMAP_PREMULTIPLIED_SLOT,
        crate::canvas_context_values::CANVAS_ORIGIN_CLEAN_SLOT,
    ] {
        if let Some(value) = get_private_value(scope, source, slot) {
            set_private_value(scope, bitmap, slot, value);
        }
    }
    Some(bitmap)
}

pub fn image_bitmap_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: WebApiInstance<'s>,
) -> Option<(Vec<u8>, u32, u32)> {
    if !bitmap.implements(scope, web_api_interfaces::ImageBitmap::DESCRIPTOR) {
        return None;
    }
    let bitmap = bitmap.target();
    let width = get_private_value(scope, bitmap, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, bitmap, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    let view = v8::Local::<v8::Uint8ClampedArray>::try_from(get_private_value(
        scope,
        bitmap,
        IMAGE_BITMAP_PIXELS_SLOT,
    )?)
    .ok()?;
    let mut pixels = vec![0; view.byte_length()];
    view.copy_contents(&mut pixels);
    if get_private_value(scope, bitmap, IMAGE_BITMAP_PREMULTIPLIED_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255 + alpha / 2)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
    Some((pixels, width, height))
}

fn image_bitmap_dimension_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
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
    let value = get_private_value(scope, instance.target(), slot)
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0);
    rv.set_uint32(value.max(0.0) as u32);
}

fn image_bitmap_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    for slot in IMAGE_BITMAP_DIMENSION_SLOTS {
        set_private_value(
            scope,
            instance.target(),
            slot,
            v8::Number::new(scope, 0.0).into(),
        );
    }
    set_private_value(
        scope,
        instance.target(),
        IMAGE_BITMAP_PIXELS_SLOT,
        v8::undefined(scope).into(),
    );
    rv.set_undefined();
}
