//! The shared EventTarget argument boundary, before target-specific mutation.

use crate::abort_signal_route::{ResolvedAbortSignal, event_listener_signal_from_options_value};
use crate::dom::native::DomStringValue;
use crate::webidl;
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

// The registry owns a String for ordinary names. During lookup the same
// representation can borrow the callback's UTF-8 buffer. Only names that
// cannot round-trip through UTF-8 need the original code units as well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EventType<S = String> {
    Scalar(S),
    Unpaired(Rc<DomStringValue>),
}

pub(crate) type ListenerName<'a> = EventType<Cow<'a, str>>;

impl<S: AsRef<str>> EventType<S> {
    #[inline]
    pub(crate) fn as_str_lossy(&self) -> &str {
        match self {
            Self::Scalar(name) => name.as_ref(),
            Self::Unpaired(name) => name.as_str_lossy(),
        }
    }

    #[inline]
    fn from_label(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::String>,
        label: S,
    ) -> Self {
        // Only the UTF-8 encoding of U+FFFD can represent a lost code unit.
        // Its leading byte is sufficient to skip the common case.
        if label.as_ref().as_bytes().contains(&0xef) {
            // Keep the V8 view local to this conversion. Only owned Rust
            // data can survive the next V8 call.
            let view = v8::ValueView::new(scope, value);
            if let v8::ValueViewData::TwoByte(units) = view.data() {
                let original = DomStringValue::from_utf16(units);
                if original.as_str().is_none() {
                    return Self::Unpaired(Rc::new(original));
                }
            }
        }
        Self::Scalar(label)
    }
}

impl EventType {
    pub(crate) fn from_v8(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::String>,
    ) -> Self {
        Self::from_label(scope, value, value.to_rust_string_lossy(scope))
    }
}

impl<'a> ListenerName<'a> {
    #[inline]
    pub(crate) fn from_local(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::String>,
        buffer: &'a mut [std::mem::MaybeUninit<u8>; 64],
    ) -> Self {
        let label = value.to_rust_cow_lossy(scope, buffer);
        Self::from_label(scope, value, label)
    }

    pub(crate) fn to_event_type(&self) -> EventType {
        match self {
            Self::Scalar(name) => EventType::Scalar(name.as_ref().to_owned()),
            Self::Unpaired(name) => EventType::Unpaired(name.clone()),
        }
    }
}

impl<'a> From<&'a str> for ListenerName<'a> {
    fn from(name: &'a str) -> Self {
        Self::Scalar(Cow::Borrowed(name))
    }
}

impl<S: AsRef<str>> Hash for EventType<S> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Scalar(name) => name.as_ref().hash(state),
            Self::Unpaired(name) => name.utf16_units().hash(state),
        }
    }
}

impl indexmap::Equivalent<EventType> for ListenerName<'_> {
    fn equivalent(&self, other: &EventType) -> bool {
        match (self, other) {
            (Self::Scalar(name), EventType::Scalar(key)) => name == key,
            (Self::Unpaired(name), EventType::Unpaired(key)) => name == key,
            _ => false,
        }
    }
}

impl indexmap::Equivalent<EventType> for str {
    fn equivalent(&self, other: &EventType) -> bool {
        matches!(other, EventType::Scalar(name) if self == name)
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

impl<S: AsRef<str>> EventTypeKey for EventType<S> {
    fn label<'a>(&'a self, _: &mut v8::Isolate, _: &'a mut LabelBuffer) -> Cow<'a, str> {
        Cow::Borrowed(self.as_str_lossy())
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        match self {
            Self::Scalar(name) => name.as_ref().to_v8(scope),
            Self::Unpaired(name) => {
                v8::String::new_from_two_byte(scope, &name.utf16_units(), v8::NewStringType::Normal)
            }
        }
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
