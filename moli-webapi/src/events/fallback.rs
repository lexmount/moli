//! Plain event objects used when an event constructor is unavailable.

use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{BindError, WebApiObject};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Event, prototype = "Object", data_properties, enumerable)]
struct PlainEventDeclaration<'scope> {
    r#type: v8::Local<'scope, v8::String>,
}

/// Keep Object.prototype and allocate through the registered Event template
/// so borrowed Event methods accept the receiver in workers.
pub fn new_plain_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: v8::Local<'s, v8::String>,
) -> Result<v8::Local<'s, v8::Object>, BindError> {
    PlainEventDeclaration::new(event_type).bind(scope)
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PopStateEvent, prototype = "Object")]
pub struct PlainPopStateEventDeclaration<'scope> {
    #[webapi(data_property)]
    state: v8::Local<'scope, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PromiseRejectionEvent, prototype = "Object")]
pub struct PlainPromiseRejectionEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    promise: v8::Local<'scope, v8::Promise>,
    #[webapi(data_property, enumerable)]
    reason: v8::Local<'scope, v8::Value>,
}
