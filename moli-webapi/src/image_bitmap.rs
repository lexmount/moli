use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, set_private_value,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const IMAGE_BITMAP_WIDTH_SLOT: &str = "__moliImageBitmapWidth";
const IMAGE_BITMAP_HEIGHT_SLOT: &str = "__moliImageBitmapHeight";
const IMAGE_BITMAP_RGBA_SLOT: &str = "__moliImageBitmapRGBA";
const IMAGE_BITMAP_ORIGIN_CLEAN_SLOT: &str = "__moliImageBitmapOriginClean";

const IMAGE_BITMAP_DIMENSION_SLOTS: &[&str] = &[IMAGE_BITMAP_WIDTH_SLOT, IMAGE_BITMAP_HEIGHT_SLOT];

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ImageBitmap, require_prototype)]
struct ImageBitmapObjectDeclaration {
    #[webapi(slot = IMAGE_BITMAP_WIDTH_SLOT)]
    width: f64,
    #[webapi(slot = IMAGE_BITMAP_HEIGHT_SLOT)]
    height: f64,
    #[webapi(slot = IMAGE_BITMAP_ORIGIN_CLEAN_SLOT)]
    origin_clean: bool,
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ImageBitmap, enumerable, signature)]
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
    ImageBitmapObjectDeclaration::new(width as f64, height as f64, true)
        .bind(scope)
        .ok()
}

/// Bind immutable native RGBA storage to a fresh ImageBitmap. Closing one
/// bitmap drops its reference without mutating the captured source or clones.
pub fn build_image_bitmap_from_rgba<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    rgba: v8::Local<'s, v8::ArrayBuffer>,
    origin_clean: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let bitmap = ImageBitmapObjectDeclaration::new(width as f64, height as f64, origin_clean)
        .bind(scope)
        .ok()?;
    set_private_value(scope, bitmap, IMAGE_BITMAP_RGBA_SLOT, rgba.into());
    Some(bitmap)
}

/// Clone the dimensions, origin-clean flag and immutable backing store of an open bitmap.
pub fn snapshot_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !web_api_interfaces::ImageBitmap::is_instance(scope, source) {
        return None;
    }
    let width = get_private_value(scope, source, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, source, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    if width == 0 || height == 0 {
        return None;
    }
    match get_private_value(scope, source, IMAGE_BITMAP_RGBA_SLOT)
        .and_then(|value| value.try_cast::<v8::ArrayBuffer>().ok())
    {
        Some(rgba) => {
            let clean = get_private_value(scope, source, IMAGE_BITMAP_ORIGIN_CLEAN_SLOT)?.is_true();
            build_image_bitmap_from_rgba(scope, width, height, rgba, clean)
        }
        None => build_image_bitmap_object(scope, width, height),
    }
}

fn image_bitmap_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::ArrayBuffer>, u32, u32, bool)> {
    let bitmap = web_api_interfaces::ImageBitmap::DESCRIPTOR
        .resolve_instance(scope, bitmap)?
        .target();
    let rgba = get_private_value(scope, bitmap, IMAGE_BITMAP_RGBA_SLOT)?
        .try_cast::<v8::ArrayBuffer>()
        .ok()?;
    let width = get_private_value(scope, bitmap, IMAGE_BITMAP_WIDTH_SLOT)?.uint32_value(scope)?;
    let height = get_private_value(scope, bitmap, IMAGE_BITMAP_HEIGHT_SLOT)?.uint32_value(scope)?;
    let origin_clean = get_private_value(scope, bitmap, IMAGE_BITMAP_ORIGIN_CLEAN_SLOT)?.is_true();
    Some((rgba, width, height, origin_clean))
}

/// Closing a bitmap clears its private buffer. Only origin-clean pixels may
/// leave the source realm through structured cloning or transfer.
pub fn clone_payload_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(u32, u32, v8::Local<'s, v8::ArrayBuffer>)> {
    let (rgba, width, height, clean) = image_bitmap_pixels(scope, bitmap)?;
    clean.then_some((width, height, rgba))
}

pub fn image_bitmap_pixels_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32, bool)> {
    let (rgba, width, height, origin_clean) = image_bitmap_pixels(scope, bitmap)?;
    let rgba = rgba
        .get_backing_store()
        .iter()
        .map(std::cell::Cell::get)
        .collect();
    Some((rgba, width, height, origin_clean))
}

fn image_bitmap_dimension_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    close_object(scope, instance.target());
    rv.set_undefined();
}

pub fn close_object<'s>(scope: &mut v8::PinScope<'s, '_>, bitmap: v8::Local<'s, v8::Object>) {
    for slot in IMAGE_BITMAP_DIMENSION_SLOTS {
        set_private_value(scope, bitmap, slot, v8::Number::new(scope, 0.0).into());
    }
    set_private_value(
        scope,
        bitmap,
        IMAGE_BITMAP_RGBA_SLOT,
        v8::undefined(scope).into(),
    );
}
