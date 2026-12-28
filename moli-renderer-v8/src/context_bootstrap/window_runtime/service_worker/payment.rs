//! Window-side settings for a live service worker registration.

use super::{Registration, registration_record};
use crate::{
    context_bootstrap::service_worker_interfaces::PAYMENT_REGISTRATION,
    util::{get_private_object, v8_string_from_utf16_units},
    web_api_interfaces, webidl,
};
use moli_webapi_declare::WebApiFunctionTemplate;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Settings {
    user_hint: Vec<u16>,
    delegations: Vec<PaymentDelegation>,
}

#[derive(webidl::WebIdlEnum)]
#[webidl(name = "PaymentDelegation", rename_all = "camelCase")]
enum PaymentDelegation {
    ShippingAddress,
    PayerName,
    PayerPhone,
    PayerEmail,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentManager.userHint")]
struct Hint {
    #[webidl(required, converter = "dom_string16")]
    value: Vec<u16>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PaymentManager.enableDelegations")]
struct EnableDelegations {
    #[webidl(required, sequence, converter = "enum")]
    delegations: Vec<PaymentDelegation>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PaymentManager, enumerable)]
pub(super) struct Prototype {
    #[webapi(accessor_property, getter = user_hint, setter = set_user_hint)]
    user_hint: (),
    #[webapi(method, returns_promise, length = 1, callback = enable_delegations)]
    enable_delegations: (),
}

fn registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<Rc<Registration>> {
    let owner = get_private_object(scope, manager, PAYMENT_REGISTRATION)?;
    registration_record(scope, owner)
}

fn user_hint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(record) = registration(scope, args.this())
        && let Some(hint) = v8_string_from_utf16_units(scope, &record.payment.borrow().user_hint)
    {
        rv.set(hint.into());
    }
}

fn set_user_hint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(hint) = webidl::parse_args::<Hint>(scope, &args)
        && let Some(record) = registration(scope, args.this())
    {
        record.payment.borrow_mut().user_hint = hint.value;
    }
}

fn enable_delegations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(input) = webidl::parse_args::<EnableDelegations>(scope, &args) else {
        return;
    };
    let Some(record) = registration(scope, args.this()) else {
        crate::util::throw_type_error(scope, "Payment registration is unavailable");
        return;
    };
    // Iteration and enum conversion can run script. Commit the new list only
    // after both have succeeded.
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    record.payment.borrow_mut().delegations = input.delegations;
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    rv.set(resolver.get_promise(scope).into());
}
