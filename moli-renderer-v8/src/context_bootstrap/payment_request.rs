use std::collections::HashSet;

use super::{
    initialize_simple_event_target, new_dom_exception_value, simple_object_event_set_handler,
    throw_dom_exception_value,
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{OwnerDispatchScope, PageScriptHost},
    util::{
        context_host_ptr_from_context_slot, get_private_value, set_private_value, throw_type_error,
    },
    web_api_interfaces, webidl,
};
use moli_v8_util::throw_range_error;
use moli_webapi::media_capabilities::promises::{set_rejected_promise, try_parse_promise_args};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const ID_SLOT: &str = "__moliPaymentRequestId";
const REALM_ANCHOR_SLOT: &str = "__moliPaymentRequestRealmAnchor";
const CLOSED_SLOT: &str = "__moliPaymentRequestClosed";
const PAYMENT_METHOD_CHANGE_SLOT: &str = "__moliPaymentRequestOnPaymentMethodChange";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PaymentRequest)]
struct PaymentRequestObject<'s> {
    #[webapi(slot = REALM_ANCHOR_SLOT)]
    realm_anchor: v8::Local<'s, v8::Object>,
    #[webapi(slot = ID_SLOT)]
    id: webidl::DomString16,
    #[webapi(slot = CLOSED_SLOT, init = false)]
    closed: (),
    #[webapi(slot = PAYMENT_METHOD_CHANGE_SLOT, init = "null")]
    payment_method_change: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PaymentRequest, signature, enumerable)]
struct PaymentRequestPrototype {
    #[webapi(accessor_property, getter = payment_request_id)]
    id: (),
    #[webapi(method, length = 0, callback = payment_request_show, returns_promise)]
    show: (),
    #[webapi(method, length = 0, callback = payment_request_can_make_payment, returns_promise)]
    can_make_payment: (),
    #[webapi(method, length = 0, callback = payment_request_abort, returns_promise)]
    abort: (),
    #[webapi(
        accessor_property = "onpaymentmethodchange",
        getter = payment_method_change_getter,
        setter = payment_method_change_setter
    )]
    onpaymentmethodchange: (),
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentMethodData")]
struct PaymentMethodData<'s> {
    data: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required)]
    supported_methods: String,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentCurrencyAmount")]
struct PaymentCurrencyAmount {
    #[webidl(required)]
    currency: String,
    #[webidl(required)]
    value: String,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentItem")]
struct PaymentItem {
    #[webidl(required, dictionary)]
    amount: PaymentCurrencyAmount,
    #[webidl(name = "label", required)]
    _label: String,
    #[webidl(name = "pending", converter = "boolean", default = false)]
    _pending: bool,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentDetailsModifier")]
struct PaymentDetailsModifier<'s> {
    #[webidl(name = "supportedMethods", required)]
    _supported_methods: String,
    #[webidl(dictionary)]
    total: Option<PaymentItem>,
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    additional_display_items: Vec<PaymentItem>,
    data: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentDetailsBase")]
struct PaymentDetailsBase<'s> {
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    display_items: Vec<PaymentItem>,
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    modifiers: Vec<PaymentDetailsModifier<'s>>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentDetailsInit")]
struct PaymentDetailsInit<'s> {
    #[webidl(inherit)]
    base: PaymentDetailsBase<'s>,
    #[webidl(converter = "raw")]
    id: Option<webidl::DomString16>,
    #[webidl(required, dictionary)]
    total: PaymentItem,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentOptions")]
struct PaymentOptions {
    #[webidl(name = "requestPayerEmail", converter = "boolean", default = false)]
    _request_payer_email: bool,
    #[webidl(name = "requestPayerName", converter = "boolean", default = false)]
    _request_payer_name: bool,
    #[webidl(name = "requestPayerPhone", converter = "boolean", default = false)]
    _request_payer_phone: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequest")]
struct PaymentRequestArgs<'s> {
    #[webidl(required, sequence, converter = "dictionary")]
    method_data: Vec<PaymentMethodData<'s>>,
    #[webidl(required, dictionary)]
    details: PaymentDetailsInit<'s>,
    #[webidl(name = "options", dictionary)]
    _options: PaymentOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentRequest.show")]
struct PaymentRequestShowArgs<'s> {
    #[webidl(name = "detailsPromise")]
    _details_promise: Option<v8::Local<'s, v8::Promise>>,
}

pub(super) fn install_payment_request_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PaymentRequestPrototype::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

pub(super) fn payment_request_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "PaymentRequest must be constructed with new.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<PaymentRequestArgs<'s>>(scope, &args) else {
        return;
    };
    let request = args.this();
    let Some((host, _, document)) = active_payment_document(scope.get_current_context()) else {
        throw_dom_exception_value(
            scope,
            "The Document is not fully active.",
            "InvalidStateError",
        );
        return;
    };
    if !unsafe { &*host }
        .document_permissions_policy_for_document_handle(document)
        .is_some_and(|policy| policy.payment_enabled())
    {
        throw_dom_exception_value(
            scope,
            "Permissions Policy disallows payment.",
            "SecurityError",
        );
        return;
    }
    if parsed.method_data.is_empty() {
        throw_type_error(scope, "At least one payment method is required.");
        return;
    }
    let mut seen_methods = HashSet::new();
    for method in parsed.method_data {
        let Some(identifier) = canonical_payment_method(method.supported_methods) else {
            throw_range_error(scope, "Invalid payment method identifier.");
            return;
        };
        if !seen_methods.insert(identifier) {
            throw_range_error(scope, "Duplicate payment method identifier.");
            return;
        }
        if let Some(data) = method.data
            && !serialize_payment_data(scope, data)
        {
            return;
        }
    }
    let PaymentDetailsInit { base, id, total } = parsed.details;
    if !validate_amount(scope, &total.amount, true)
        || !base
            .display_items
            .iter()
            .all(|item| validate_amount(scope, &item.amount, false))
    {
        return;
    }
    for modifier in base.modifiers {
        if modifier
            .total
            .is_some_and(|total| !validate_amount(scope, &total.amount, true))
            || !modifier
                .additional_display_items
                .iter()
                .all(|item| validate_amount(scope, &item.amount, false))
        {
            return;
        }
        if let Some(data) = modifier.data
            && !serialize_payment_data(scope, data)
        {
            return;
        }
    }
    let id = match id {
        Some(id) => id,
        None => {
            let mut bytes = [0; 16];
            if moli_crypto::fill_secure_random(&mut bytes).is_err() {
                throw_type_error(scope, "Unable to generate a payment request ID.");
                return;
            }
            let id = uuid::Builder::from_random_bytes(bytes)
                .into_uuid()
                .to_string();
            webidl::DomString16(id.encode_utf16().collect())
        }
    };
    let realm_anchor = v8::Object::new(scope);
    if PaymentRequestObject::new(realm_anchor, id)
        .initialize(scope, request)
        .is_ok()
    {
        initialize_simple_event_target(scope, request);
        rv.set(request.into());
    }
}

fn serialize_payment_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Object>,
) -> bool {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    if v8::json::stringify(&scope, data.into()).is_some() {
        return true;
    }
    if !scope.has_caught() && !moli_v8_util::js::is_stopping(&scope) {
        throw_type_error(
            &mut scope,
            "Payment method data cannot be serialized as JSON.",
        );
    }
    scope.rethrow();
    false
}

fn canonical_payment_method(method: String) -> Option<String> {
    if let Ok(url) = url::Url::parse(&method) {
        return (url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none_or(str::is_empty))
        .then(|| url.into());
    }
    let valid = method.split('-').all(|part| {
        let mut bytes = part.bytes();
        bytes.next().is_some_and(|first| first.is_ascii_lowercase())
            && bytes.all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
    });
    valid.then_some(method)
}

fn validate_amount(
    scope: &mut v8::PinScope<'_, '_>,
    amount: &PaymentCurrencyAmount,
    total: bool,
) -> bool {
    let currency = amount.currency.as_bytes();
    let value = &amount.value;
    if currency.len() != 3 || !currency.iter().all(u8::is_ascii_alphabetic) {
        throw_range_error(scope, "Invalid payment currency code.");
        return false;
    }
    let digits = value.strip_prefix('-').unwrap_or(value);
    let valid_digits =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let valid = match digits.split_once('.') {
        Some((integer, fraction)) => valid_digits(integer) && valid_digits(fraction),
        None => valid_digits(digits),
    };
    if !valid || (total && value.starts_with('-')) {
        throw_type_error(scope, "Invalid payment amount.");
        return false;
    }
    true
}

fn active_payment_document(
    context: v8::Local<'_, v8::Context>,
) -> Option<(*mut PageScriptHost, OwnerDispatchScope, DomHandle)> {
    let host_ptr = context_host_ptr_from_context_slot(context)?;
    let host = unsafe { &*host_ptr };
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    let owner = identity.dispatch_scope();
    let document = host.window_document_handle_for_dispatch_scope(owner)?;
    (host.window_execution_context_identity_is_current(identity)
        && host.document_is_fully_active(document))
    .then_some((host_ptr, owner, document))
}

fn request_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, OwnerDispatchScope, DomHandle)> {
    let anchor =
        v8::Local::<v8::Object>::try_from(get_private_value(scope, request, REALM_ANCHOR_SLOT)?)
            .ok()?;
    active_payment_document(anchor.get_creation_context(scope)?)
}

fn is_closed<'s>(scope: &mut v8::PinScope<'s, '_>, request: v8::Local<'s, v8::Object>) -> bool {
    get_private_value(scope, request, CLOSED_SLOT).is_some_and(|value| value.is_true())
}

fn payment_request_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(id) = get_private_value(scope, args.this(), ID_SLOT) {
        rv.set(id);
    }
}

fn payment_method_change_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(handler) = get_private_value(scope, args.this(), PAYMENT_METHOD_CHANGE_SLOT) {
        rv.set(handler);
    }
}

fn payment_method_change_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    simple_object_event_set_handler(
        scope,
        args.this(),
        "paymentmethodchange",
        PAYMENT_METHOD_CHANGE_SLOT,
        args.get(0),
    );
}

fn payment_request_show<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Err(error) = try_parse_promise_args::<PaymentRequestShowArgs<'s>>(scope, &args) {
        set_rejected_promise(scope, &mut rv, error);
        return;
    }
    let request = args.this();
    let (name, message) = match request_document(scope, request) {
        None => ("InvalidStateError", "The Document is not fully active."),
        Some((host, owner, _)) => {
            let host = unsafe { &mut *host };
            if !host.scope_has_transient_user_activation(owner) {
                (
                    "SecurityError",
                    "PaymentRequest.show() requires transient user activation.",
                )
            } else {
                host.consume_transient_user_activation(owner);
                if !host.document_activity().visible {
                    ("AbortError", "The Document is not visible.")
                } else if is_closed(scope, request) {
                    ("InvalidStateError", "The payment request is closed.")
                } else {
                    let closed = v8::Boolean::new(scope, true);
                    set_private_value(scope, request, CLOSED_SLOT, closed.into());
                    ("NotSupportedError", "No payment handler is available.")
                }
            }
        }
    };
    let reason = new_dom_exception_value(scope, message, name);
    set_rejected_promise(scope, &mut rv, reason);
}

fn payment_request_can_make_payment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if request_document(scope, args.this()).is_none() || is_closed(scope, args.this()) {
        let reason = new_dom_exception_value(
            scope,
            "The payment request is inactive.",
            "InvalidStateError",
        );
        set_rejected_promise(scope, &mut rv, reason);
    } else if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let _ = moli_v8_util::js::pending::resolve(
            scope,
            resolver,
            v8::Boolean::new(scope, false).into(),
        );
        rv.set(resolver.get_promise(scope).into());
    }
}

fn payment_request_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let reason =
        new_dom_exception_value(scope, "No payment request is showing.", "InvalidStateError");
    set_rejected_promise(scope, &mut rv, reason);
}
