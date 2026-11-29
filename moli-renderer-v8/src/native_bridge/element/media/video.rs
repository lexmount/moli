use crate::util::v8_string;
use crate::webidl;

use super::super::{
    html_element_getter_receiver, html_element_setter_receiver, property_usv_string_value,
    reflected_attribute, resolve_url_like_attribute, set_reflected_attribute,
};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLVideoElement.requestVideoFrameCallback")]
struct RequestVideoFrameArgs {
    #[webidl(required, converter = "callback_function")]
    callback: webidl::WebIdlCallbackFunction,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLVideoElement.cancelVideoFrameCallback")]
struct CancelVideoFrameArgs {
    #[webidl(required, converter = "unsigned_long")]
    handle: u32,
}

pub(in crate::native_bridge) fn request_video_frame_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<RequestVideoFrameArgs>(scope, &args) else {
        return;
    };
    let Ok((host, media)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    rv.set_uint32(unsafe { &mut *host }.request_video_frame_callback(
        scope,
        media,
        parsed.callback,
    ));
}

pub(in crate::native_bridge) fn cancel_video_frame_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CancelVideoFrameArgs>(scope, &args) else {
        return;
    };
    let Ok((host, media)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    unsafe { &mut *host }.cancel_video_frame_callback(media, parsed.handle);
}

fn video_getter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(
    *mut crate::native_bridge::PageScriptHost,
    crate::document_runtime::DomHandle,
)> {
    html_element_getter_receiver(scope, receiver, "HTMLVideoElement", member, "video")
}

fn video_setter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(
    *mut crate::native_bridge::PageScriptHost,
    crate::document_runtime::DomHandle,
)> {
    html_element_setter_receiver(scope, receiver, "HTMLVideoElement", member, "video")
}

pub(in crate::native_bridge) fn media_poster_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = video_getter_receiver(scope, args.this(), "poster") else {
        rv.set_null();
        return;
    };
    let value = resolve_url_like_attribute(unsafe { &*runtime_ptr }, handle, "poster");
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn media_poster_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = video_setter_receiver(scope, args.this(), "poster") else {
        rv.set_undefined();
        return;
    };
    let Some(value) = property_usv_string_value(scope, args.get(0), "HTMLVideoElement", "poster")
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, "poster", &value);
    rv.set_undefined();
}

fn media_video_dimensions(
    host: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> (u32, u32) {
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    if let Some(dimensions) = host.video_dimensions(handle) {
        return dimensions;
    }
    host.media_video_metadata(handle)
        .map_or((0, 0), |metadata| (metadata.width, metadata.height))
}

pub(in crate::native_bridge) fn media_video_width_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((host, handle)) = video_getter_receiver(scope, args.this(), "videoWidth") else {
        rv.set_uint32(0);
        return;
    };
    rv.set_uint32(media_video_dimensions(unsafe { &*host }, handle).0);
}

pub(in crate::native_bridge) fn media_video_height_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((host, handle)) = video_getter_receiver(scope, args.this(), "videoHeight") else {
        rv.set_uint32(0);
        return;
    };
    rv.set_uint32(media_video_dimensions(unsafe { &*host }, handle).1);
}

pub(in crate::native_bridge) fn media_width_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_unsigned_long_attribute_getter(scope, args.this(), rv, "width");
}

pub(in crate::native_bridge) fn media_width_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_unsigned_long_attribute_setter(scope, args.this(), "width", args.get(0), "width");
    rv.set_undefined();
}

pub(in crate::native_bridge) fn media_height_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_unsigned_long_attribute_getter(scope, args.this(), rv, "height");
}

pub(in crate::native_bridge) fn media_height_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_unsigned_long_attribute_setter(scope, args.this(), "height", args.get(0), "height");
    rv.set_undefined();
}

fn media_unsigned_long_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    attribute: &'static str,
) {
    let Some((runtime_ptr, handle)) = video_getter_receiver(scope, object, attribute) else {
        rv.set_uint32(0);
        return;
    };
    let value = reflected_attribute(unsafe { &*runtime_ptr }, handle, attribute)
        .and_then(|value| parse_unsigned_long_prefix(&value))
        .filter(|value| *value <= i32::MAX as u32)
        .unwrap_or(0);
    rv.set_uint32(value);
}

fn media_unsigned_long_attribute_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    attribute: &str,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) {
    let Some((runtime_ptr, handle)) = video_setter_receiver(scope, object, member) else {
        return;
    };
    let value = match webidl::convert::<webidl::UnsignedLong>(
        scope,
        value,
        webidl::Context::member("HTMLVideoElement", member),
    ) {
        Ok(value) if value.0 <= i32::MAX as u32 => value.0,
        Ok(_) => 0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    set_reflected_attribute(scope, runtime_ptr, handle, attribute, &value.to_string());
}

fn parse_unsigned_long_prefix(value: &str) -> Option<u32> {
    let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let value = value.strip_prefix('+').unwrap_or(value);
    let digits = value
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}
