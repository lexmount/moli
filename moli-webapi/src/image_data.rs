//! ImageData declarations, pixel snapshots, and clone helpers.

use crate::{embedding, interfaces as web_api_interfaces};
use moli_canvas::byte_len as rgba8_byte_len;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, throw_type_error, v8_string,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;
use std::str::FromStr;
use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

const IMAGE_DATA_WIDTH_SLOT: &str = "__moliImageDataWidth";
const IMAGE_DATA_HEIGHT_SLOT: &str = "__moliImageDataHeight";
const IMAGE_DATA_COLOR_SPACE_SLOT: &str = "__moliImageDataColorSpace";
const IMAGE_DATA_PIXEL_FORMAT_SLOT: &str = "__moliImageDataPixelFormat";
const IMAGE_DATA_DATA_SLOT: &str = "__moliImageDataData";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ImageData)]
struct ImageDataObjectDeclaration<'s> {
    #[webapi(slot = IMAGE_DATA_WIDTH_SLOT)]
    width: u32,
    #[webapi(slot = IMAGE_DATA_HEIGHT_SLOT)]
    height: u32,
    #[webapi(slot = IMAGE_DATA_PIXEL_FORMAT_SLOT)]
    pixel_format: &'static str,
    #[webapi(slot = IMAGE_DATA_DATA_SLOT)]
    data: v8::Local<'s, v8::Uint8ClampedArray>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ImageData, signature)]
struct ImageDataPrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = image_data_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    width: (),
    #[webapi(
        accessor_property,
        resolved_getter = image_data_getter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    height: (),
    #[webapi(
        accessor_property,
        resolved_getter = image_data_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    data: (),
    #[webapi(
        accessor_property,
        resolved_getter = image_data_getter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    color_space: (),
    #[webapi(
        accessor_property,
        resolved_getter = image_data_getter_callback,
        data = callback_data_index_value(scope, 4),
        enumerable
    )]
    pixel_format: (),
}

#[derive(Clone, Debug)]
pub struct ImageDataClonePayload {
    pub width: u32,
    pub height: u32,
    pub color_space: String,
    pub bytes: Vec<u8>,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, strum::EnumString, strum::IntoStaticStr, webidl::WebIdlEnum,
)]
#[webidl(name = "PredefinedColorSpace", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum ImageDataColorSpace {
    Srgb,
    #[strum(serialize = "srgb-linear")]
    SrgbLinear,
    #[strum(serialize = "display-p3")]
    DisplayP3,
    #[strum(serialize = "display-p3-linear")]
    DisplayP3Linear,
}

impl ImageDataColorSpace {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }

    fn label(self) -> &'static str {
        self.into()
    }
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "ImageDataSettings", snapshot)]
struct ImageDataSettingsMembers {
    #[webidl(converter = "enum", default = ImageDataColorSpace::Srgb)]
    #[webidl(snapshot_slot = IMAGE_DATA_COLOR_SPACE_SLOT, snapshot_with = color_space_snapshot)]
    color_space: ImageDataColorSpace,
}

fn color_space_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &ImageDataColorSpace,
    _: SnapshotPrototype,
) -> Option<v8::Local<'s, v8::Value>> {
    v8_string(scope, value.label()).map(Into::into)
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ImageData")]
struct ImageDataSizeArgs {
    #[webidl(required, converter = "unsigned_long")]
    width: u32,
    #[webidl(required, converter = "unsigned_long")]
    height: u32,
    #[webidl(dictionary)]
    settings: ImageDataSettingsMembers,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ImageData")]
struct ImageDataSourceArgs<'s> {
    #[webidl(required)]
    data: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "unsigned_long")]
    width: u32,
    #[webidl(converter = "unsigned_long")]
    height: Option<u32>,
    #[webidl(dictionary)]
    settings: ImageDataSettingsMembers,
}

pub fn image_data_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'ImageData': Please use the 'new' operator.",
        );
        return;
    }

    let Some((declaration, settings)) = image_data_constructor_parts(scope, &args) else {
        return;
    };

    settings
        .initialize_snapshot(scope, args.this())
        .expect("ImageData settings");
    declaration
        .initialize(scope, args.this())
        .expect("ImageData declaration should initialize object");
    rv.set(args.this().into());
}

pub fn install_image_data_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype = template.prototype_template(scope);
    ImageDataPrototypeDeclaration::initialize_prototype_template(scope, prototype);
}

fn image_data_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        IMAGE_DATA_ATTRIBUTE_SLOTS,
        "ImageData attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let value = get_private_value(scope, instance.target(), slot)
        .unwrap_or_else(|| v8::undefined(scope).into());
    rv.set(value);
}

fn rgba8_declaration<'s>(
    width: u32,
    height: u32,
    data: v8::Local<'s, v8::Uint8ClampedArray>,
) -> ImageDataObjectDeclaration<'s> {
    ImageDataObjectDeclaration::new(width, height, "rgba-unorm8", data)
}

fn image_data_constructor_parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(ImageDataObjectDeclaration<'s>, ImageDataSettingsMembers)> {
    // Four arguments select the data overload before any numeric conversion.
    let has_data = args.get(0).is_uint8_clamped_array();
    if args.length() >= 4 || has_data {
        if !has_data {
            throw_type_error(
                scope,
                "ImageData requires a Uint8ClampedArray data argument.",
            );
            return None;
        }
        let parsed = webidl::parse_args::<ImageDataSourceArgs>(scope, args)?;
        let data = v8::Local::<v8::Uint8ClampedArray>::try_from(parsed.data).ok()?;
        let length = data.byte_length();
        if parsed.width == 0 || parsed.height == Some(0) {
            throw_image_data_index_size_error(scope);
            return None;
        }
        if length == 0 || !length.is_multiple_of(4) {
            embedding::throw_dom_exception_value(
                scope,
                "The data must contain whole RGBA pixels.",
                "InvalidStateError",
            );
            return None;
        }
        let pixels = length / 4;
        let width = parsed.width as usize;
        let Ok(height) = u32::try_from(pixels / width) else {
            throw_image_data_index_size_error(scope);
            return None;
        };
        if !pixels.is_multiple_of(width) || parsed.height.is_some_and(|h| h != height) {
            throw_image_data_index_size_error(scope);
            return None;
        }
        return Some((
            rgba8_declaration(parsed.width, height, data),
            parsed.settings,
        ));
    }
    let parsed = webidl::parse_args::<ImageDataSizeArgs>(scope, args)?;
    if parsed.width == 0 || parsed.height == 0 {
        throw_image_data_index_size_error(scope);
        return None;
    }
    let len = image_data_expected_len(scope, parsed.width, parsed.height)?;
    let data = new_uint8_clamped_array_from_bytes(scope, vec![0; len])?;
    Some((
        rgba8_declaration(parsed.width, parsed.height, data),
        parsed.settings,
    ))
}

const IMAGE_DATA_ATTRIBUTE_SLOTS: &[&str] = &[
    IMAGE_DATA_WIDTH_SLOT,
    IMAGE_DATA_HEIGHT_SLOT,
    IMAGE_DATA_DATA_SLOT,
    IMAGE_DATA_COLOR_SPACE_SLOT,
    IMAGE_DATA_PIXEL_FORMAT_SLOT,
];

fn image_data_expected_len(
    scope: &mut v8::PinScope<'_, '_>,
    width: u32,
    height: u32,
) -> Option<usize> {
    rgba8_byte_len(width, height).or_else(|| {
        throw_image_data_index_size_error(scope);
        None
    })
}

pub fn new_uint8_clamped_array_from_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Uint8ClampedArray>> {
    let len = bytes.len();
    let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
    v8::Uint8ClampedArray::new(scope, buffer, 0, len)
}

pub fn build_image_data_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if width == 0 || height == 0 {
        throw_image_data_index_size_error(scope);
        return None;
    }
    let len = image_data_expected_len(scope, width, height)?;
    bind_image_data(
        scope,
        width,
        height,
        ImageDataColorSpace::Srgb,
        vec![0; len],
    )
}

pub fn build_image_data_object_with_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Object>> {
    bind_image_data(scope, width, height, ImageDataColorSpace::Srgb, bytes)
}

pub fn build_image_data_object_from_clone_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: ImageDataClonePayload,
) -> Option<v8::Local<'s, v8::Object>> {
    let color_space = ImageDataColorSpace::parse(&payload.color_space)?;
    bind_image_data(
        scope,
        payload.width,
        payload.height,
        color_space,
        payload.bytes,
    )
}

fn bind_image_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    color_space: ImageDataColorSpace,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Object>> {
    if width == 0 || height == 0 || rgba8_byte_len(width, height)? != bytes.len() {
        return None;
    }
    let data = new_uint8_clamped_array_from_bytes(scope, bytes)?;
    let image = rgba8_declaration(width, height, data).bind(scope).ok()?;
    ImageDataSettingsMembers { color_space }.initialize_snapshot(scope, image)?;
    Some(image)
}

pub fn image_data_clone_payload_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<ImageDataClonePayload> {
    let (width, height) = image_data_dimensions_from_object(scope, object)?;
    let bytes = image_data_bytes_from_object(scope, object)?;
    if bytes.len() != rgba8_byte_len(width, height)? {
        return None;
    }
    let color_space =
        image_data_string_from_object_slot(scope, object, IMAGE_DATA_COLOR_SPACE_SLOT)?;
    Some(ImageDataClonePayload {
        width,
        height,
        color_space,
        bytes,
    })
}

pub fn image_data_dimensions_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(u32, u32)> {
    Some((
        image_data_dimension_from_object_slot(scope, object, IMAGE_DATA_WIDTH_SLOT)?,
        image_data_dimension_from_object_slot(scope, object, IMAGE_DATA_HEIGHT_SLOT)?,
    ))
}

fn image_data_dimension_from_object_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<u32> {
    let value = get_private_value(scope, object, slot)?.number_value(scope)?;
    if !value.is_finite() || value <= 0.0 || value > u32::MAX as f64 {
        return None;
    }
    Some(value as u32)
}

fn image_data_string_from_object_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<String> {
    get_private_value(scope, object, slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

pub fn image_data_buffer_is_detached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<bool> {
    let view = get_private_value(scope, object, IMAGE_DATA_DATA_SLOT)
        .and_then(|value| v8::Local::<v8::Uint8ClampedArray>::try_from(value).ok())?;
    Some(view.buffer(scope)?.was_detached())
}

pub fn image_data_bytes_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Vec<u8>> {
    let view = get_private_value(scope, object, IMAGE_DATA_DATA_SLOT)
        .and_then(|value| v8::Local::<v8::Uint8ClampedArray>::try_from(value).ok())?;
    let mut bytes = vec![0; view.byte_length()];
    let written = view.copy_contents(&mut bytes);
    bytes.truncate(written);
    Some(bytes)
}

fn throw_image_data_index_size_error(scope: &mut v8::PinScope<'_, '_>) {
    embedding::throw_dom_exception_value(
        scope,
        "The dimensions are invalid or do not match the pixel data.",
        "IndexSizeError",
    );
}

#[cfg(test)]
mod image_data_color_space_tests {
    use super::ImageDataColorSpace;

    #[test]
    fn image_data_color_space_parses_supported_settings_token() {
        assert_eq!(
            ImageDataColorSpace::parse("srgb"),
            Some(ImageDataColorSpace::Srgb)
        );
        assert_eq!(ImageDataColorSpace::parse("SRGB"), None);
        assert_eq!(
            ImageDataColorSpace::parse("display-p3"),
            Some(ImageDataColorSpace::DisplayP3)
        );
    }

    #[test]
    fn image_data_color_space_label_uses_web_exposed_token() {
        assert_eq!(ImageDataColorSpace::Srgb.label(), "srgb");
        assert_eq!(ImageDataColorSpace::DisplayP3.label(), "display-p3");
    }
}
