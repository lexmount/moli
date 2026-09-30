use super::shared::append_console_message;
use super::*;
use crate::{document_runtime::EventTargetHandle, native_bridge::PageScriptHost};

mod accessors;
mod console;
mod error;
mod install;
mod promise;

pub(crate) const SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES: &[&str] = &["onpointerrawupdate"];

/// GlobalEventHandlers members Chromium exposes only with touch input
/// (`TouchEventFeatureDetection`): absent on a desktop without touch.
pub(crate) const TOUCH_EVENT_HANDLER_PROPERTIES: &[&str] =
    &["ontouchstart", "ontouchend", "ontouchmove", "ontouchcancel"];

pub(crate) const SECURE_WINDOW_EVENT_HANDLER_PROPERTIES: &[&str] = &[
    "ondevicemotion",
    "ondeviceorientation",
    "ondeviceorientationabsolute",
];

pub(crate) fn window_event_handler_properties() -> impl Iterator<Item = &'static str> {
    WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(SECURE_WINDOW_EVENT_HANDLER_PROPERTIES)
        .chain(SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES)
        .copied()
}

pub(crate) const WINDOW_EVENT_HANDLER_PROPERTIES: &[&str] = &[
    "onabort",
    "onafterprint",
    "onanimationcancel",
    "onanimationend",
    "onanimationiteration",
    "onanimationstart",
    "onauxclick",
    "onbeforeinput",
    "onbeforematch",
    "oncontentvisibilityautostatechange",
    "onbeforeprint",
    "onbeforetoggle",
    "onbeforexrselect",
    "onbeforeunload",
    "onblur",
    "oncancel",
    "oncanplay",
    "oncanplaythrough",
    "onchange",
    "onclick",
    "onclose",
    "oncommand",
    "oncontextlost",
    "oncontextmenu",
    "oncontextrestored",
    "oncopy",
    "oncuechange",
    "oncut",
    "ondblclick",
    "ondrag",
    "ondragend",
    "ondragenter",
    "ondragleave",
    "ondragover",
    "ondragstart",
    "ondrop",
    "ondurationchange",
    "onemptied",
    "onended",
    "onerror",
    "onfocus",
    "onformdata",
    "ongamepadconnected",
    "ongamepaddisconnected",
    "ongotpointercapture",
    "onhashchange",
    "oninput",
    "oninvalid",
    "onkeydown",
    "onkeypress",
    "onkeyup",
    "onlanguagechange",
    "onload",
    "onloadeddata",
    "onloadedmetadata",
    "onloadstart",
    "onlostpointercapture",
    "onmessage",
    "onmessageerror",
    "onmousedown",
    "onmousemove",
    "onmouseenter",
    "onmouseleave",
    "onmouseout",
    "onmouseover",
    "onmouseup",
    "onmousewheel",
    "onoffline",
    "ononline",
    "onpagehide",
    "onpagereveal",
    "onpageshow",
    "onpageswap",
    "onpaste",
    "onpause",
    "onplay",
    "onplaying",
    "onpointercancel",
    "onpointerdown",
    "onpointerenter",
    "onpointerleave",
    "onpointermove",
    "onpointerout",
    "onpointerover",
    "onpointerup",
    "onpopstate",
    "onprogress",
    "onratechange",
    "onrejectionhandled",
    "onreset",
    "onresize",
    "onscroll",
    "onscrollend",
    "onscrollsnapchange",
    "onscrollsnapchanging",
    "onsecuritypolicyviolation",
    "onseeked",
    "onseeking",
    "onsearch",
    "onselect",
    "onselectionchange",
    "onselectstart",
    "onslotchange",
    "onstalled",
    "onstorage",
    "onsubmit",
    "onsuspend",
    "ontimeupdate",
    "ontoggle",
    "ontouchcancel",
    "ontouchend",
    "ontouchmove",
    "ontouchstart",
    "ontransitioncancel",
    "ontransitionend",
    "ontransitionrun",
    "ontransitionstart",
    "onunhandledrejection",
    "onunload",
    "onvolumechange",
    "onwaiting",
    "onwebkitanimationend",
    "onwebkitanimationiteration",
    "onwebkitanimationstart",
    "onwebkittransitionend",
    "onwheel",
];

pub(crate) fn is_window_event_handler_property(property: &str) -> bool {
    WINDOW_EVENT_HANDLER_PROPERTIES.contains(&property)
        || SECURE_WINDOW_EVENT_HANDLER_PROPERTIES.contains(&property)
        || SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES.contains(&property)
}

pub(super) use accessors::{window_console_getter, window_event_getter, window_event_setter};
pub(super) use console::WindowConsole;
pub(super) use error::window_report_error_callback;
pub(crate) use error::{
    dispatch_window_callback_exception, dispatch_window_error_event,
    dispatch_window_error_event_with_details, dispatch_window_report_error_message,
};
pub(crate) use install::{
    clear_simple_window_event_handler_values, install_secure_window_event_handler_accessors,
    install_simple_window_event_handlers,
};
pub(crate) use install::{event_handler_property_is_exposed, realm_touch_events_enabled};
pub(super) use install::{filter_touch_event_handlers, install_window_event_handler_templates};
pub(crate) use promise::dispatch_window_promise_rejection_event;

pub(in crate::context_bootstrap) use install::{
    finalize_secure_global_event_handler_realm_bindings, remove_secure_window_event_handlers,
    seed_realm_touch_events,
};
