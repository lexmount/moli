//! CSS declaration objects and their private declaration metadata.

pub mod options;

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_value, set_private_value, v8_string};
use moli_webapi_declare::WebApiObject;

const STYLE_INTERFACE_SLOT: &str = "__moliStyleInterface";

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::CSSStyleProperties,
    own_to_string_tag = "CSSStyleProperties"
)]
struct LightweightCssStylePropertiesDeclaration {
    #[webapi(slot = STYLE_INTERFACE_SLOT)]
    interface: &'static str,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::CSSFontFaceDescriptors,
    own_to_string_tag = "CSSFontFaceDescriptors"
)]
struct LightweightCssFontFaceDescriptorsDeclaration {
    #[webapi(slot = STYLE_INTERFACE_SLOT)]
    interface: &'static str,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::CSSFunctionDescriptors,
    own_to_string_tag = "CSSFunctionDescriptors"
)]
struct LightweightCssFunctionDescriptorsDeclaration {
    #[webapi(slot = STYLE_INTERFACE_SLOT)]
    interface: &'static str,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::CSSPageDescriptors,
    own_to_string_tag = "CSSPageDescriptors"
)]
struct LightweightCssPageDescriptorsDeclaration {
    #[webapi(slot = STYLE_INTERFACE_SLOT)]
    interface: &'static str,
}

pub fn initialize_lightweight_css_style_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) {
    LightweightCssStylePropertiesDeclaration {
        interface: "CSSStyleProperties",
    }
    .bind_into(scope, style)
    .expect("CSSStyleProperties declaration should bind");
}

pub fn initialize_lightweight_css_font_face_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) {
    LightweightCssFontFaceDescriptorsDeclaration {
        interface: "CSSFontFaceDescriptors",
    }
    .bind_into(scope, style)
    .expect("CSSFontFaceDescriptors declaration should bind");
}

pub fn initialize_lightweight_css_function_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) {
    LightweightCssFunctionDescriptorsDeclaration {
        interface: "CSSFunctionDescriptors",
    }
    .bind_into(scope, style)
    .expect("CSSFunctionDescriptors declaration should bind");
}

pub fn initialize_lightweight_css_page_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) {
    LightweightCssPageDescriptorsDeclaration {
        interface: "CSSPageDescriptors",
    }
    .bind_into(scope, style)
    .expect("CSSPageDescriptors declaration should bind");
}

pub fn set_style_interface(
    scope: &mut v8::PinScope<'_, '_>,
    style: v8::Local<'_, v8::Object>,
    interface_name: &str,
) {
    let Some(interface_name) = v8_string(scope, interface_name) else {
        return;
    };
    set_private_value(scope, style, STYLE_INTERFACE_SLOT, interface_name.into());
}

pub fn is_lightweight_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, style, STYLE_INTERFACE_SLOT).is_some()
}
