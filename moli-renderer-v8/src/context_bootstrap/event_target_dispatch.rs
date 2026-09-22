use super::{
    EVENT_PASSIVE_SLOT, EVENT_STOP_IMMEDIATE_PROPAGATION_SLOT, EVENT_STOP_PROPAGATION_SLOT,
    clear_event_composed_path, event_initialized, event_internal_bool_flag, event_is_dispatching,
    new_dom_exception_value, set_event_composed_path, set_event_internal_flag, set_event_trusted,
};
use crate::event_listener_args::EventType;
use crate::util::{throw_type_error, v8str};
use moli_webapi::events::state::{
    clear_event_dispatch_fields, set_event_dispatch_fields_for_targets,
};

pub(crate) fn prepare_script_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(v8::Local<'s, v8::Object>, EventType)> {
    let event = v8::Local::<v8::Object>::try_from(value).ok();
    let Some((event, initialized)) =
        event.and_then(|event| event_initialized(scope, event).map(|flag| (event, flag)))
    else {
        throw_type_error(scope, "EventTarget.dispatchEvent requires an Event.");
        return None;
    };
    if !initialized || event_is_dispatching(scope, event) {
        let error = new_dom_exception_value(
            scope,
            "The event is uninitialized or already being dispatched.",
            "InvalidStateError",
        );
        scope.throw_exception(error);
        return None;
    }
    // Retaining a target keeps synthetic dispatch available. Each listener's
    // relevant realm is checked separately by CallbackInvoker before invocation.
    set_event_trusted(scope, event, false);
    let event_type = crate::context_bootstrap::event_backing(scope, event)
        .get(scope, v8str(scope, "type").into())?
        .to_string(scope)?;
    let event_type = EventType::from_v8(scope, event_type);
    Some((event, event_type))
}

// Even a pre-stopped event needs finish_dispatch, but its listeners must not run.
pub(crate) fn begin_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    begin_dispatch_with_original_target(scope, target, target, event)
}

pub(crate) fn begin_dispatch_with_original_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    original_target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    let backing = super::events::event_backing(scope, event);
    let target = backing
        .get_creation_context(scope)
        .map(|context| super::shared_event_targets::target_in_realm(scope, target, context))
        .unwrap_or(target);
    let original_target = backing
        .get_creation_context(scope)
        .map(|context| {
            super::shared_event_targets::target_in_realm(scope, original_target, context)
        })
        .unwrap_or(original_target);
    begin_at_target_dispatch(scope, original_target, target, event)
}

pub(crate) fn begin_at_target_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    current_target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    set_event_dispatch_fields_for_targets(scope, target, current_target, event);
    let path = v8::Array::new_with_elements(scope, &[current_target.into()]);
    set_event_composed_path(scope, event, path);
    !event_internal_bool_flag(scope, event, EVENT_STOP_PROPAGATION_SLOT)
}

pub(crate) fn finish_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    clear_event_dispatch_fields(scope, event);
    clear_event_composed_path(scope, event);
    for flag in [
        EVENT_STOP_PROPAGATION_SLOT,
        EVENT_STOP_IMMEDIATE_PROPAGATION_SLOT,
        EVENT_PASSIVE_SLOT,
    ] {
        set_event_internal_flag(scope, event, flag, false);
    }
}
