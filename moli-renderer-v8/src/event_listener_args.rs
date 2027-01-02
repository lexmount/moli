//! The shared EventTarget argument boundary, before target-specific mutation.

use crate::abort_signal_route::{ResolvedAbortSignal, event_listener_signal_from_options_value};
use crate::dom::native::DomStringValue;
use crate::webidl;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EventType(DomStringValue);

impl EventType {
    pub(crate) fn from_v8(scope: &v8::PinScope<'_, '_>, value: v8::Local<'_, v8::String>) -> Self {
        // Latin-1 has no unpaired surrogates. Copy it straight to the UTF-8
        // view without allocating a temporary UTF-16 buffer for each listener.
        if value.is_onebyte() {
            return Self(value.to_rust_string_lossy(scope).into());
        }
        let mut units = vec![0; value.length()];
        value.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
        Self(DomStringValue::from_utf16(&units))
    }
}

// The Web IDL conversion produces a local DOMString. Keep that exact key
// through option getters and reentry. Only native consumers need UTF-8.
pub(crate) struct ListenerKey<'s, 'a> {
    value: v8::Local<'s, v8::String>,
    label: std::borrow::Cow<'a, str>,
}

impl<'s, 'a> ListenerKey<'s, 'a> {
    pub(crate) fn new(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::String>,
        buffer: &'a mut [std::mem::MaybeUninit<u8>; 64],
    ) -> Self {
        Self {
            value,
            label: value.to_rust_cow_lossy(scope, buffer),
        }
    }
}

impl EventTypeKey for ListenerKey<'_, '_> {
    fn label(&self) -> &str {
        &self.label
    }

    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        Some(v8::Local::new(scope, self.value))
    }
}

impl EventType {
    pub(crate) fn as_str_lossy(&self) -> &str {
        self.0.as_str_lossy()
    }
}

/// Native events have scalar names. Script can supply any DOMString.
pub(crate) trait EventTypeKey {
    fn label(&self) -> &str;
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>>;
}

impl EventTypeKey for str {
    fn label(&self) -> &str {
        self
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        v8::String::new(scope, self)
    }
}

impl EventTypeKey for EventType {
    fn label(&self) -> &str {
        self.as_str_lossy()
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        if let Some(name) = self.0.as_str() {
            return name.to_v8(scope);
        }
        v8::String::new_from_two_byte(scope, &self.0.utf16_units(), v8::NewStringType::Normal)
    }
}

pub(crate) fn parse_listener_args<'s, T: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    operation: &str,
) -> Option<T> {
    // Both listener operations require type and callback. Check the complete
    // arity before derived field conversion can invoke the type's toString().
    if args.length() < 2 {
        webidl::throw_type_error(
            scope,
            &format!(
                "Failed to execute '{operation}' on 'EventTarget': 2 arguments required, but only {} present.",
                args.length(),
            ),
        );
        return None;
    }
    webidl::parse_args(scope, args)
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "EventTarget.addEventListener")]
pub(crate) struct AddEventListenerArgs<'s> {
    #[webidl(required, name = "type", converter = "raw")]
    pub(crate) event_type: v8::Local<'s, v8::String>,
    #[webidl(required, with = add_event_listener_callback)]
    pub(crate) listener: Option<ListenerArgument<'s>>,
    #[webidl(with = add_event_listener_options)]
    pub(crate) options: AddEventListenerOptions<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "EventTarget.removeEventListener")]
pub(crate) struct RemoveEventListenerArgs<'s> {
    #[webidl(required, name = "type", converter = "raw")]
    pub(crate) event_type: v8::Local<'s, v8::String>,
    #[webidl(required, converter = "raw", nullable)]
    pub(crate) listener: Option<webidl::CallbackInterfaceIdentity<'s>>,
    #[webidl(with = webidl::event_listener_options)]
    pub(crate) options: webidl::EventListenerOptions,
}

// The two-argument call has no more author code between conversion and
// native duplicate detection. With an options argument, capture both
// realms and callability before even the first dictionary getter.
#[derive(Clone, Copy)]
pub(crate) enum ListenerArgument<'s> {
    Identity(webidl::CallbackInterfaceIdentity<'s>),
    Captured(webidl::LocalWebIdlCallbackInterface<'s>),
}

impl<'s> ListenerArgument<'s> {
    pub(crate) fn callback(self) -> v8::Local<'s, v8::Object> {
        match self {
            Self::Identity(id) => id.callback(),
            Self::Captured(listener) => listener.callback(),
        }
    }

    pub(crate) fn resolve(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> webidl::LocalWebIdlCallbackInterface<'s> {
        match self {
            Self::Identity(id) => id.capture(scope),
            Self::Captured(listener) => listener,
        }
    }
}

fn add_event_listener_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Option<ListenerArgument<'s>>, webidl::WebIdlError> {
    let raw = args.get(index);
    if raw.is_null_or_undefined() {
        return Ok(None);
    }
    let id = webidl::convert::<webidl::CallbackInterfaceIdentity>(
        scope,
        raw,
        webidl::Context::argument("EventTarget.addEventListener", 2),
    )?;
    Ok(Some(if args.length() == index + 1 {
        ListenerArgument::Identity(id)
    } else {
        ListenerArgument::Captured(id.capture(scope))
    }))
}

#[derive(Default)]
pub(crate) struct AddEventListenerOptions<'s> {
    pub(crate) options: webidl::EventListenerOptions,
    pub(crate) signal: Option<ResolvedAbortSignal<'s>>,
}

fn add_event_listener_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<AddEventListenerOptions<'s>, webidl::WebIdlError> {
    if args.length() <= index {
        return Ok(AddEventListenerOptions::default());
    }
    // Inherited members come first, followed by this dictionary's members in
    // lexical order. Finish conversion even when the callback is null.
    let value = args.get(index);
    let options = webidl::add_event_listener_options_value(scope, value)?;
    let signal = event_listener_signal_from_options_value(scope, value)?;
    Ok(AddEventListenerOptions { options, signal })
}
