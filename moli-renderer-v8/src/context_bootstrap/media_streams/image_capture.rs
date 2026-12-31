use super::*;

const TRACK: &str = "__moliImageCaptureTrack";
const FRAME_RESULT: &str = "__moliImageCaptureFrameResult";
const DELIVERY: &str = "__moliImageCaptureDelivery";
const PENDING: &str = "__moliImageCapturePending";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ImageCapture)]
struct CaptureSlots<'s> {
    #[webapi(slot = TRACK)]
    track: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ImageCapture, signature, enumerable)]
pub(super) struct ImageCapturePrototype {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, TRACK))]
    track: (),
    #[webapi(method, length = 0, callback = get_photo_capabilities, returns_promise)]
    get_photo_capabilities: (),
    #[webapi(method, length = 0, callback = get_photo_settings, returns_promise)]
    get_photo_settings: (),
    #[webapi(method, length = 0, callback = grab_frame, returns_promise)]
    grab_frame: (),
    #[webapi(method, length = 0, callback = take_photo, returns_promise)]
    take_photo: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ImageCapture")]
struct ConstructorArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::MediaStreamTrack)]
    track: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct PhotoCapabilities {
    red_eye_reduction: &'static str,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct PhotoSettings {
    image_height: u32,
    image_width: u32,
}

pub(in crate::context_bootstrap) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "ImageCapture requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    if !source_value(scope, parsed.track, KIND).strict_equals(v8str(scope, "video").into()) {
        webidl::throw_dom_exception(
            scope,
            "NotSupportedError",
            "ImageCapture requires a video track.",
        );
        return;
    }
    CaptureSlots::new(parsed.track)
        .initialize(scope, args.this())
        .expect("ImageCapture slots");
    rv.set(args.this().into());
}

fn live_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    capture: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = target(scope, capture);
    let track = get_private_object(scope, object, TRACK).expect("ImageCapture track");
    if !track_live(scope, track) {
        webidl::throw_dom_exception(scope, "InvalidStateError", "The capture track is not live.");
        return None;
    }
    Some(track)
}

fn resolve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, value.into());
        rv.set(resolver.get_promise(scope).into());
    }
}

fn grab_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(track) = live_track(scope, args.this()) else {
        return;
    };
    if !track_enabled(scope, track) {
        webidl::throw_dom_exception(scope, "InvalidStateError", "The capture track is disabled.");
        return;
    }
    if !canvas_capture::clean_track_source(scope, track) {
        webidl::throw_dom_exception(scope, "UnknownError", "No capture frame is available.");
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let result = v8::Object::new(scope);
    let Some(callback) = v8::Function::builder(bind_frame)
        .data(result.into())
        .build(scope)
    else {
        return;
    };
    let Ok(delivery) =
        moli_v8_util::js::pending::then(scope, resolver.get_promise(scope), callback)
    else {
        return;
    };
    let resolver_object = v8::Local::<v8::Object>::from(resolver);
    set_private_value(scope, resolver_object, FRAME_RESULT, result.into());
    set_private_value(scope, resolver_object, DELIVERY, delivery.into());
    // Keep an outstanding request alive only while its Promise is reachable.
    // The canvas observer holds the resolver weakly.
    let pending = v8::Array::new_with_elements(scope, &[track.into(), resolver.into()]);
    set_private_value(scope, delivery.into(), PENDING, pending.into());
    if let Some(frame) = canvas_capture::latest_frame(scope, track) {
        frame_ready(scope, resolver, &frame);
    } else if !canvas_capture::wait_for_frame(scope, track, resolver) {
        reject_frame(
            scope,
            resolver,
            "UnknownError",
            "No capture frame is available.",
        );
    }
    rv.set(delivery.into());
}

fn bind_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let bitmap = args
        .data()
        .try_cast::<v8::Object>()
        .ok()
        .and_then(|result| get_private_value(scope, result, FRAME_RESULT))
        .and_then(|value| canvas_capture::Frame::from_value(scope, value))
        .and_then(|frame| {
            moli_webapi::image_bitmap::build_image_bitmap_from_rgba(
                scope,
                frame.width,
                frame.height,
                frame.buffer,
                true,
            )
        });
    if let Some(bitmap) = bitmap {
        rv.set(bitmap.into());
    } else {
        webidl::throw_dom_exception(scope, "UnknownError", "No capture frame is available.");
    }
}

fn release_pending<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) {
    if let Some(delivery) = get_private_object(scope, resolver.into(), DELIVERY) {
        set_private_value(scope, delivery, PENDING, v8::undefined(scope).into());
    }
}

pub(super) fn frame_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    frame: &canvas_capture::Frame<'s>,
) {
    let context = resolver
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let result = get_private_object(scope, resolver.into(), FRAME_RESULT).expect("capture result");
    let value = frame.as_value(scope);
    set_private_value(scope, result, FRAME_RESULT, value);
    release_pending(scope, resolver);
    // Resolve with a primitive so drawing cannot synchronously invoke an
    // author's then getter. The promise reaction creates the bitmap.
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
}

pub(super) fn reject_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    name: &str,
    message: &str,
) {
    let context = resolver
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let error = moli_webapi::dom_exception::new_dom_exception_value(scope, message, name);
    release_pending(scope, resolver);
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn get_photo_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if live_track(scope, args.this()).is_some()
        && let Ok(capabilities) = PhotoCapabilities::new("never").bind(scope)
    {
        resolve(scope, capabilities, rv);
    }
}

fn get_photo_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if live_track(scope, args.this()).is_some()
        && let Ok(settings) = PhotoSettings::new(0, 0).bind(scope)
    {
        resolve(scope, settings, rv);
    }
}

fn take_photo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if live_track(scope, args.this()).is_some() {
        webidl::throw_dom_exception(
            scope,
            "UnknownError",
            "This video source does not take still photos.",
        );
    }
}
