use crate::{
    util::{get_private_object, set_private_value},
    web_api_interfaces,
};
use moli_webapi_declare::WebApiObject;

const REGISTRATION_PAYMENT_MANAGER: &str = "__moliServiceWorkerRegistrationPaymentManager";
pub(super) const PAYMENT_REGISTRATION: &str = "__moliPaymentManagerRegistration";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PaymentManager)]
struct PaymentManagerObject<'s> {
    #[webapi(slot = PAYMENT_REGISTRATION)]
    registration: v8::Local<'s, v8::Object>,
}

pub(crate) fn payment_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let registration = args.this();
    if let Some(manager) = get_private_object(scope, registration, REGISTRATION_PAYMENT_MANAGER) {
        rv.set(manager.into());
        return;
    }
    let Some(context) = registration.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let declaration = PaymentManagerObject::new(registration);
    let manager = if crate::worker::get_worker_state(scope).is_some() {
        // Workers expose the registration attribute without a global
        // PaymentManager constructor or the Window management methods.
        let prototype = worker_payment_manager_prototype(scope);
        let manager = v8::Object::new(scope);
        if manager.set_prototype(scope, prototype.into()) != Some(true)
            || declaration.initialize(scope, manager).is_err()
        {
            return;
        }
        manager
    } else {
        let Ok(manager) = declaration.bind(scope) else {
            return;
        };
        manager
    };
    set_private_value(
        scope,
        registration,
        REGISTRATION_PAYMENT_MANAGER,
        manager.into(),
    );
    rv.set(manager.into());
}

fn worker_payment_manager_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    const SLOT: &str = "__moliWorkerPaymentManagerPrototype";
    let global = scope.get_current_context().global(scope);
    if let Some(prototype) = get_private_object(scope, global, SLOT) {
        return prototype;
    }
    let prototype = v8::Object::new(scope);
    moli_webapi_declare::define_to_string_tag_with_attributes(
        scope,
        prototype,
        web_api_interfaces::PaymentManager::DESCRIPTOR.name(),
        v8::PropertyAttribute::DONT_ENUM | v8::PropertyAttribute::READ_ONLY,
    );
    set_private_value(scope, global, SLOT, prototype.into());
    prototype
}
