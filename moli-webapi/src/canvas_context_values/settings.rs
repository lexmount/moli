use crate::image_data::ImageDataColorSpace;
use moli_v8_util::{get_private_value, new_null_prototype_object, set_private_value};
use moli_webapi_declare::{WebApiObject, web_api_object_target};
use moli_webidl as webidl;
use std::str::FromStr;

const WILL_READ_FREQUENTLY: &str = "__moliCanvas2dWillReadFrequently";

#[derive(Clone, Copy, Default, strum::EnumString, webidl::WebIdlEnum)]
#[webidl(name = "CanvasColorType", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum CanvasColorType {
    #[default]
    Unorm8,
    Float16,
}

impl CanvasColorType {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }
}

#[derive(Clone, Copy, webidl::WebIdlDictionary)]
#[webidl(prefix = "CanvasRenderingContext2DSettings")]
pub struct Canvas2dSettings {
    #[webidl(name = "alpha", default = true)]
    _alpha: bool,
    #[webidl(name = "colorSpace", converter = "enum", default = ImageDataColorSpace::Srgb)]
    _color_space: ImageDataColorSpace,
    #[webidl(name = "colorType", converter = "enum", default = CanvasColorType::Unorm8)]
    _color_type: CanvasColorType,
    #[webidl(name = "desynchronized", default = false)]
    _desynchronized: bool,
    #[webidl(default = false)]
    will_read_frequently: bool,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct Attributes {
    #[webapi(data_property, enumerable)]
    alpha: bool,
    #[webapi(data_property = "colorSpace", enumerable)]
    color_space: String,
    #[webapi(data_property = "colorType", enumerable)]
    color_type: String,
    #[webapi(data_property, enumerable)]
    desynchronized: bool,
    #[webapi(data_property = "willReadFrequently", enumerable)]
    will_read_frequently: bool,
}

pub fn parse_canvas_2d_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
) -> Option<Canvas2dSettings> {
    // The API accepts `any`; only object options participate in dictionary conversion.
    let options = v8::Local::<v8::Object>::try_from(options)
        .unwrap_or_else(|_| new_null_prototype_object(scope));
    match webidl::parse_dictionary_object::<Canvas2dSettings>(scope, options) {
        Ok(settings) => Some(settings),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

impl Canvas2dSettings {
    pub fn initialize(self, scope: &mut v8::PinScope<'_, '_>, context: v8::Local<'_, v8::Object>) {
        let hint = v8::Boolean::new(scope, self.will_read_frequently);
        set_private_value(scope, context, WILL_READ_FREQUENTLY, hint.into());
    }
}

pub fn get_context_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let hint = get_private_value(scope, context, WILL_READ_FREQUENTLY)
        .is_some_and(|value| value.boolean_value(scope));
    // Report the format the CPU backing store actually provides.
    if let Ok(attributes) =
        Attributes::new(true, "srgb".to_owned(), "unorm8".to_owned(), false, hint).bind(scope)
    {
        rv.set(attributes.into());
    }
}
