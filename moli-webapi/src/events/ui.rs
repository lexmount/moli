use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::WebApiObject;
use moli_webidl as webidl;
use webidl::WebIdlDictionarySerialize;

fn nullable_window_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: Option<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Value> {
    window
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

/// UIEventInit members, converted after EventInit in dictionary order.
#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "UIEventInit", snapshot)]
pub struct UiEventInit<'s> {
    #[webidl(inherit)]
    base: super::init::EventInit,
    #[webidl(default = 0)]
    detail: i32,
    #[webidl(nullable, interface = web_api_interfaces::InputDeviceCapabilities)]
    source_capabilities: Option<v8::Local<'s, v8::Object>>,
    #[webidl(nullable, interface = web_api_interfaces::Window, brand_check = is_window_receiver)]
    view: Option<v8::Local<'s, v8::Object>>,
}

impl<'s> UiEventInit<'s> {
    pub(super) fn from_native(
        base: super::init::EventInit,
        detail: i32,
        view: Option<v8::Local<'s, v8::Object>>,
    ) -> Self {
        Self {
            base,
            detail,
            view,
            source_capabilities: None,
        }
    }

    pub fn event_flags(&self) -> (bool, bool, bool) {
        (self.base.bubbles, self.base.cancelable, self.base.composed)
    }

    pub fn initialize(&self, scope: &mut v8::PinScope<'s, '_>, event: v8::Local<'s, v8::Object>) {
        self.initialize_snapshot(scope, event)
            .expect("UIEvent state should initialize");
    }
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct LegacyUiEventState<'s> {
    view: v8::Local<'s, v8::Value>,
    detail: i32,
}

pub fn initialize_legacy_ui_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    view: Option<v8::Local<'s, v8::Object>>,
    detail: i32,
) {
    let view = nullable_window_value(scope, view);
    initialize_legacy_ui_event_values(scope, event, view, detail);
}

pub(super) fn initialize_legacy_ui_event_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    view: v8::Local<'s, v8::Value>,
    detail: i32,
) {
    LegacyUiEventState::new(view, detail)
        .initialize(scope, event)
        .expect("legacy UIEvent state should initialize");
}

// The embedder retains the exact native Window and detached-global predicate.
// Dictionary conversion does not infer Window identity from public properties.
pub(crate) fn is_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    (super::runtime(scope).is_window_receiver)(scope, receiver)
}

pub(super) fn mouse_event_which(button: i16) -> u32 {
    // The legacy unsigned value is one-based. A button of -1 means none.
    (i32::from(button) + 1) as u32
}

pub(super) fn mouse_event_page_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    client_x: f64,
    client_y: f64,
) -> (f64, f64) {
    let (scroll_x, scroll_y) = super::state::event_attribute(scope, event, "view")
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .map_or((0.0, 0.0), |view| {
            (super::runtime(scope).window_scroll_offset)(scope, view)
        });
    (client_x + scroll_x, client_y + scroll_y)
}
