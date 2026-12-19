//! The shared EventTarget argument boundary, before target-specific mutation.

use crate::abort_signal_route::{ResolvedAbortSignal, event_listener_signal_from_options_value};
use crate::dom::native::DomStringValue;
use crate::webidl;
use indexmap::Equivalent;
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EventType(DomStringValue);

impl EventType {
    pub(crate) fn from_v8(scope: &v8::PinScope<'_, '_>, value: v8::Local<'_, v8::String>) -> Self {
        let mut units = vec![0; value.length()];
        value.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
        Self(DomStringValue::from_utf16(&units))
    }
}

impl<'s> webidl::WebIdlConverter<'s> for EventType {
    type Options = webidl::StringOptions;

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        options: &Self::Options,
    ) -> Result<Self, webidl::WebIdlError> {
        webidl::DomString16::convert(scope, value, context, options)
            .map(|value| Self(DomStringValue::from_utf16(&value.0)))
    }
}

impl EventType {
    pub(crate) fn as_str_lossy(&self) -> &str {
        self.0.as_str_lossy()
    }
}

impl Hash for EventType {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Borrowed native event names and scalar DOMStrings must hash alike.
        if let Some(name) = self.0.as_str() {
            name.hash(state);
        } else {
            self.0.utf16_units().hash(state);
        }
    }
}

impl Equivalent<EventType> for str {
    fn equivalent(&self, other: &EventType) -> bool {
        other.0.as_str() == Some(self)
    }
}

impl Equivalent<EventType> for String {
    fn equivalent(&self, other: &EventType) -> bool {
        self.as_str().equivalent(other)
    }
}

/// Native events have scalar names. Script can supply any DOMString.
pub(crate) trait EventTypeKey: Hash + Equivalent<EventType> {
    fn to_event_type(&self) -> EventType;
    fn label(&self) -> &str;
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>>;
}

impl EventTypeKey for str {
    fn to_event_type(&self) -> EventType {
        EventType(self.into())
    }
    fn label(&self) -> &str {
        self
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        v8::String::new(scope, self)
    }
}

impl EventTypeKey for String {
    fn to_event_type(&self) -> EventType {
        self.as_str().to_event_type()
    }
    fn label(&self) -> &str {
        self
    }
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        self.as_str().to_v8(scope)
    }
}

impl EventTypeKey for EventType {
    fn to_event_type(&self) -> EventType {
        self.clone()
    }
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
    pub(crate) event_type: EventType,
    #[webidl(required, converter = "callback_interface", nullable)]
    pub(crate) listener: Option<webidl::WebIdlCallbackInterface>,
    #[webidl(with = add_event_listener_options)]
    pub(crate) options: AddEventListenerOptions<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "EventTarget.removeEventListener")]
pub(crate) struct RemoveEventListenerArgs {
    #[webidl(required, name = "type", converter = "raw")]
    pub(crate) event_type: EventType,
    #[webidl(required, converter = "callback_interface", nullable)]
    pub(crate) listener: Option<webidl::WebIdlCallbackInterface>,
    #[webidl(with = webidl::event_listener_options)]
    pub(crate) options: webidl::EventListenerOptions,
}

pub(crate) struct AddEventListenerOptions<'s> {
    pub(crate) options: webidl::EventListenerOptions,
    pub(crate) signal: Option<ResolvedAbortSignal<'s>>,
}

fn add_event_listener_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<AddEventListenerOptions<'s>, webidl::WebIdlError> {
    // Inherited members come first, followed by this dictionary's members in
    // lexical order. Finish conversion even when the callback is null.
    let value = args.get(index);
    let options = webidl::add_event_listener_options_value(scope, value)?;
    let signal = event_listener_signal_from_options_value(scope, value)?;
    Ok(AddEventListenerOptions { options, signal })
}
