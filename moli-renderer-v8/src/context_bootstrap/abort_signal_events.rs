use super::{
    construct_original_event, dispatch_simple_event_target_event, initialize_simple_event_target,
    simple_object_event_set_handler,
};
use crate::util::{get_private_value, set_private_value};
use moli_webapi_declare::WebApiInstance;

const ONABORT_SLOT: &str = "__moliAbortSignalOnabort";
const ONPRIORITYCHANGE_SLOT: &str = "__moliTaskSignalOnprioritychange";

// Abort state and algorithms remain in their Window/worker owner. The signal's
// EventTarget state uses the same registry for inherited methods and native abort.
pub(crate) fn initialize<'s>(scope: &mut v8::PinScope<'s, '_>, signal: v8::Local<'s, v8::Object>) {
    initialize_simple_event_target(scope, signal);

    set_private_value(scope, signal, ONABORT_SLOT, v8::null(scope).into());
}

pub(crate) fn dispatch_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: v8::Local<'s, v8::Object>,
) {
    let context = signal
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(event) = construct_original_event(scope, "abort") {
        super::mark_event_trusted(scope, event);
        dispatch_simple_event_target_event(scope, signal, "abort", event);
    }
}

pub(crate) fn onabort_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    signal_handler_getter(scope, instance, rv, ONABORT_SLOT);
}

pub(crate) fn onprioritychange_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    signal_handler_getter(scope, instance, rv, ONPRIORITYCHANGE_SLOT);
}

fn signal_handler_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: WebApiInstance<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    slot: &'static str,
) {
    rv.set(
        get_private_value(scope, signal.target(), slot).unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(crate) fn onabort_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    simple_object_event_set_handler(scope, instance.target(), "abort", ONABORT_SLOT, args.get(0));
}

pub(crate) fn onprioritychange_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    simple_object_event_set_handler(
        scope,
        instance.target(),
        "prioritychange",
        ONPRIORITYCHANGE_SLOT,
        args.get(0),
    );
}
