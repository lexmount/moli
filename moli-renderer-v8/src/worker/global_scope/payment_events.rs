//! Script-created payment handler events. There is no interactive payment
//! request associated with these events, even while dispatchEvent is running.

use super::*;
use moli_webapi::events::{
    init::{EventInit, event_type_argument, parse_event_dictionary},
    initialize_event_from_init,
};
use moli_webapi_declare::WebApiInstance;
use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

mod conversion;

// Script-created events do not run the interactive request validation or JSON conversion.
#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentRequestEventInit", snapshot)]
struct PaymentRequestEventInit<'s> {
    #[webidl(inherit)]
    base: moli_webapi::events::init::EventInit,
    #[webidl(sequence, converter = "dictionary", default = Vec::new(), snapshot_frozen)]
    method_data: Vec<conversion::MethodData<'s>>,
    #[webidl(sequence, converter = "dictionary", default = Vec::new(), snapshot_frozen)]
    modifiers: Vec<conversion::Modifier<'s>>,
    #[webidl(dictionary, snapshot_default = v8::null(scope).into())]
    payment_options: Option<conversion::Options>,
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    payment_request_id: webidl::DomString16,
    #[webidl(converter = "usv_string", default = "")]
    payment_request_origin: String,
    #[webidl(sequence, converter = "dictionary", snapshot_frozen, snapshot_default = v8::null(scope).into())]
    shipping_options: Option<Vec<conversion::ShippingOption>>,
    #[webidl(converter = "usv_string", default = "")]
    top_origin: String,
    #[webidl(dictionary, snapshot_default = v8::Object::new(scope).into())]
    total: Option<conversion::Amount>,
}

const PAYMENT_DETAILS: &str = "__moliPaymentRequestEventDetails";

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::CanMakePaymentEvent,
    constructor_callback = can_make_payment,
    constructor_length = 1,
    readonly_prototype,
    enumerable
)]
struct CanMakePaymentEventTemplate {
    #[webapi(method, callback = respond_with, length = 1)]
    respond_with: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::PaymentRequestEvent,
    constructor_callback = payment_request,
    constructor_length = 1,
    readonly_prototype,
    enumerable
)]
struct PaymentRequestEventTemplate {
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "topOrigin"))]
    top_origin: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "paymentRequestOrigin"))]
    payment_request_origin: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "paymentRequestId"))]
    payment_request_id: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "methodData"))]
    method_data: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "total"))]
    total: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "modifiers"))]
    modifiers: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "paymentOptions"))]
    payment_options: (),
    #[webapi(accessor_property, resolved_getter = detail, data = v8str(scope, "shippingOptions"))]
    shipping_options: (),
    #[webapi(method, callback = open_window, returns_promise, length = 1)]
    open_window: (),
    #[webapi(method, callback = change_payment_method, returns_promise, length = 1)]
    change_payment_method: (),
    #[webapi(method, callback = change_shipping_address, returns_promise, length = 0)]
    change_shipping_address: (),
    #[webapi(method, callback = change_shipping_option, returns_promise, length = 1)]
    change_shipping_option: (),
    #[webapi(method, callback = respond_with, length = 1)]
    respond_with: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct PaymentEventGlobals<'s> {
    #[webapi(data_property = "CanMakePaymentEvent")]
    can_make_payment_event: v8::Local<'s, v8::Function>,
    #[webapi(data_property = "PaymentRequestEvent")]
    payment_request_event: v8::Local<'s, v8::Function>,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    parent: v8::Local<'s, v8::Function>,
    parent_proto: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let can_make_payment_template = CanMakePaymentEventTemplate::build(scope);
    let payment_request_template = PaymentRequestEventTemplate::build(scope);
    let mut constructor = |template: v8::Local<'s, v8::FunctionTemplate>, name: &'static str| {
        let ctor = template
            .get_function(scope)
            .ok_or_else(|| anyhow!("missing {name} constructor"))?;
        let prototype = constructor_prototype(scope, ctor, name)?;
        set_worker_to_string_tag(scope, prototype, name);
        if ctor.set_prototype(scope, parent.into()) != Some(true)
            || prototype.set_prototype(scope, parent_proto.into()) != Some(true)
        {
            return Err(anyhow!("failed to inherit ExtendableEvent for {name}"));
        }
        Ok(ctor)
    };
    let can_make_payment = constructor(can_make_payment_template, "CanMakePaymentEvent")?;
    let payment_request = constructor(payment_request_template, "PaymentRequestEvent")?;
    PaymentEventGlobals::new(can_make_payment, payment_request)
        .initialize(scope, global)
        .map_err(Into::into)
}

fn can_make_payment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "CanMakePaymentEvent requires the 'new' operator.");
        return;
    }
    let Some(event_type) = event_type_argument(scope, &args, "CanMakePaymentEvent") else {
        return;
    };
    // Only the inherited event flags are read. Payment details belong to PaymentRequestEvent.
    let Some(init) = parse_event_dictionary::<EventInit>(scope, &args, "CanMakePaymentEvent")
    else {
        return;
    };
    let event = args.this();
    if initialize_event_from_init(scope, event, event_type, init).is_some() {
        web_api_interfaces::CanMakePaymentEvent::DESCRIPTOR
            .initialize(scope, event)
            .expect("CanMakePaymentEvent state");
        rv.set(event.into());
    }
}

fn payment_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "PaymentRequestEvent requires the 'new' operator.");
        return;
    }
    let Some(event_type) = event_type_argument(scope, &args, "PaymentRequestEvent") else {
        return;
    };
    let Some(init) =
        parse_event_dictionary::<PaymentRequestEventInit>(scope, &args, "PaymentRequestEvent")
    else {
        return;
    };
    let Some(details) = init.to_js_snapshot(scope, SnapshotPrototype::Ordinary) else {
        return;
    };
    let event = args.this();
    if initialize_event_from_init(scope, event, event_type, init.base).is_some() {
        web_api_interfaces::PaymentRequestEvent::DESCRIPTOR
            .initialize(scope, event)
            .expect("PaymentRequestEvent state");
        set_private_value(scope, event, PAYMENT_DETAILS, details.into());
        rv.set(event.into());
    }
}

fn detail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let details = get_private_value(scope, instance.target(), PAYMENT_DETAILS)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("PaymentRequestEvent dictionary");
    if let Some(value) = details.get(scope, args.data()) {
        rv.set(value);
    }
}

// Perform the IDL conversions before checking for an associated request.
// Promise-returning bindings turn this exception into a rejected promise.
fn require_request<'s, A: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    if webidl::parse_args::<A>(scope, args).is_some() {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "The event has no associated payment request.",
        );
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "respondWith")]
struct ResponseArgs<'s> {
    #[webidl(required)]
    _response: v8::Local<'s, v8::Promise>,
}

fn respond_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    require_request::<ResponseArgs>(scope, &args);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequestEvent.openWindow")]
struct OpenWindowArgs {
    #[webidl(required, converter = "usv_string")]
    _url: String,
}

fn open_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    require_request::<OpenWindowArgs>(scope, &args);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequestEvent.changePaymentMethod")]
struct ChangeMethodArgs<'s> {
    #[webidl(required)]
    _method_name: String,
    #[webidl(nullable, converter = "raw")]
    _method_details: Option<v8::Local<'s, v8::Object>>,
}

fn change_payment_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    require_request::<ChangeMethodArgs>(scope, &args);
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AddressInit")]
struct AddressInit {
    #[webidl(name = "addressLine", sequence)]
    _address_line: Option<Vec<String>>,
    #[webidl(name = "city")]
    _city: Option<String>,
    #[webidl(name = "country")]
    _country: Option<String>,
    #[webidl(name = "dependentLocality")]
    _dependent_locality: Option<String>,
    #[webidl(name = "organization")]
    _organization: Option<String>,
    #[webidl(name = "phone")]
    _phone: Option<String>,
    #[webidl(name = "postalCode")]
    _postal_code: Option<String>,
    #[webidl(name = "recipient")]
    _recipient: Option<String>,
    #[webidl(name = "region")]
    _region: Option<String>,
    #[webidl(name = "sortingCode")]
    _sorting_code: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequestEvent.changeShippingAddress")]
struct ChangeAddressArgs {
    #[webidl(dictionary)]
    _address: AddressInit,
}

fn change_shipping_address<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    require_request::<ChangeAddressArgs>(scope, &args);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequestEvent.changeShippingOption")]
struct ChangeShippingOptionArgs {
    #[webidl(required)]
    _shipping_option: String,
}

fn change_shipping_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    require_request::<ChangeShippingOptionArgs>(scope, &args);
}
