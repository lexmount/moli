use super::super::fetch_surface::{REQUEST_BODY_USED_SLOT, RESPONSE_BODY_USED_SLOT};
use super::*;
use crate::web_api_interfaces;
use moli_v8_util::set_resolved_promise;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

// The same Body method can be borrowed across Request and Response.
// The generated adapter rejects incompatible receivers in the callee realm.
macro_rules! body_methods {
    ($($method:ident => $kind:ident),+ $(,)?) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(name = "Body", enumerable, receiver = [web_api_interfaces::Request, web_api_interfaces::Response])]
        struct BodyTemplateMethodsDeclaration {
            $(
                #[webapi(method, length = 0, returns_promise, resolved_callback = $method)]
                $method: (),
            )+
        }

        $(
            fn $method<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                receiver: WebApiInstance<'s>,
                _args: v8::FunctionCallbackArguments<'s>,
                rv: v8::ReturnValue<'_, v8::Value>,
            ) {
                consume_body(scope, receiver, NetworkBodyConsumptionKind::$kind, rv);
            }
        )+
    };
}

body_methods! {
    text => Text,
    json => Json,
    array_buffer => ArrayBuffer,
    blob => Blob,
    form_data => FormData,
    bytes => Bytes,
}

pub(in crate::network_host) fn install_response_body_methods<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    BodyTemplateMethodsDeclaration::initialize_prototype_template(scope, prototype);
}

fn consume_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    kind: NetworkBodyConsumptionKind,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !begin_body_consumption(scope, receiver) {
        throw_type_error(
            scope,
            "Failed to execute body consumption: body stream already used",
        );
        return;
    }
    // The binding converts exceptions to rejections. An asynchronous read
    // already owns a promise, so only a ready value needs a new one here.
    match consume_fetch_body_value_from_object(scope, receiver.target(), kind) {
        NetworkBodyConsumption::Ready(value) => set_resolved_promise(scope, &mut rv, value),
        NetworkBodyConsumption::Pending(promise) => rv.set(promise.into()),
        NetworkBodyConsumption::Rejected(error) => {
            scope.throw_exception(error);
        }
        NetworkBodyConsumption::Failed => {
            throw_type_error(scope, "Failed to materialize response body")
        }
    }
}

fn begin_body_consumption<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
) -> bool {
    let object = receiver.target();
    let response = receiver.implements(scope, web_api_interfaces::Response::DESCRIPTOR);
    let stream = if response {
        response_slot_object(scope, object, RESPONSE_BODY_SLOT)
    } else {
        request_slot_object(scope, object, REQUEST_BODY_SLOT)
    };
    let Some(stream) = stream else {
        // A null body is reusable and never becomes disturbed.
        return true;
    };
    if readable_body_stream_unusable(scope, stream) {
        return false;
    }
    if response {
        if response_slot_bool(scope, object, RESPONSE_BODY_USED_SLOT) {
            return false;
        }
        set_response_slot_bool(scope, object, RESPONSE_BODY_USED_SLOT, true);
    } else {
        if request_slot_bool(scope, object, REQUEST_BODY_USED_SLOT) {
            return false;
        }
        set_request_slot_bool(scope, object, REQUEST_BODY_USED_SLOT, true);
    }
    true
}
