//! The shared EventTarget argument boundary, before target-specific mutation.

use crate::abort_signal_route::{ResolvedAbortSignal, event_listener_signal_from_options_value};
use crate::dom::native::DomStringValue;
use crate::webidl;
use std::borrow::Cow;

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

    pub(crate) fn as_str_lossy(&self) -> &str {
        self.0.as_str_lossy()
    }
}

type LabelBuffer = [std::mem::MaybeUninit<u8>; 64];

/// Native events have scalar names. Script can supply any DOMString.
pub(crate) trait EventTypeKey {
    fn label<'a>(&'a self, scope: &mut v8::Isolate, buffer: &'a mut LabelBuffer) -> Cow<'a, str>;
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>>;
}

// Object-local registrations already have the exact DOMString. Borrow a
// UTF-8 label only for native notifications, never as the registry key.
impl EventTypeKey for v8::Local<'_, v8::String> {
    fn label<'a>(&'a self, scope: &mut v8::Isolate, buffer: &'a mut LabelBuffer) -> Cow<'a, str> {
        self.to_rust_cow_lossy(scope, buffer)
    }

    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        Some(v8::Local::new(scope, *self))
    }
}

impl EventTypeKey for str {
    fn label<'a>(&'a self, _: &mut v8::Isolate, _: &'a mut LabelBuffer) -> Cow<'a, str> {
        Cow::Borrowed(self)
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        v8::String::new(scope, self)
    }
}

impl EventTypeKey for EventType {
    fn label<'a>(&'a self, _: &mut v8::Isolate, _: &'a mut LabelBuffer) -> Cow<'a, str> {
        Cow::Borrowed(self.as_str_lossy())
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
    #[webidl(required, with = webidl::add_event_listener_callback)]
    pub(crate) listener: Option<webidl::CallbackInterfaceArgument<'s>>,
    #[webidl(with = add_event_listener_options)]
    pub(crate) options: AddEventListenerOptions<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "EventTarget.removeEventListener")]
pub(crate) struct RemoveEventListenerArgs<'s> {
    #[webidl(required, name = "type", converter = "raw")]
    pub(crate) event_type: v8::Local<'s, v8::String>,
    #[webidl(required, with = webidl::remove_event_listener_callback)]
    pub(crate) listener: Option<v8::Local<'s, v8::Object>>,
    #[webidl(with = webidl::event_listener_options)]
    pub(crate) options: webidl::EventListenerOptions,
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
