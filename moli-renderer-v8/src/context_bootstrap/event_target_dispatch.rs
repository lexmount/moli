use super::{EVENT_DISPATCHING_SLOT, new_dom_exception_value};
use crate::event_listener_args::EventType;
use crate::util::throw_type_error;
use moli_webapi::events::state::EventState;

pub(crate) fn prepare_script_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(EventState<'s>, v8::Local<'s, v8::String>)> {
    let event = v8::Local::<v8::Object>::try_from(value).ok();
    let Some((state, initialized)) = event.and_then(|event| {
        let state = EventState::new(scope, event);
        state.initialized(scope).map(|flag| (state, flag))
    }) else {
        throw_type_error(scope, "EventTarget.dispatchEvent requires an Event.");
        return None;
    };
    if !initialized || state.flag(scope, EVENT_DISPATCHING_SLOT) {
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
    state.set_trusted(scope, false);
    let event_type = state.get(scope, "type")?.to_string(scope)?;
    Some((state, event_type))
}

pub(crate) fn prepare_script_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(v8::Local<'s, v8::Object>, EventType)> {
    let (state, event_type) = prepare_script_event(scope, value)?;
    Some((state.event, EventType::from_v8(scope, event_type)))
}

pub(crate) fn target_in_event_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: EventState<'s>,
    target: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    state
        .backing()
        .get_creation_context(scope)
        .map(|context| super::shared_event_targets::target_in_realm(scope, target, context))
        .unwrap_or(target)
}

// Even a pre-stopped event needs finish_dispatch, but its listeners must not run.
pub(crate) fn begin_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    let state = EventState::new(scope, event);
    let target = target_in_event_realm(scope, state, target);
    begin_at_target(scope, target, target, state)
}

pub(crate) fn begin_at_target_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    current_target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    let state = EventState::new(scope, event);
    begin_at_target(scope, target, current_target, state)
}

pub(crate) fn begin_at_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    current_target: v8::Local<'s, v8::Object>,
    state: EventState<'s>,
) -> bool {
    state.set_target(scope, target.into());
    state.set(scope, "currentTarget", current_target.into());
    state.set(scope, "eventPhase", v8::Integer::new(scope, 2).into());
    let stopped = state.begin(scope);
    let path = v8::Array::new_with_elements(scope, &[current_target.into()]);
    state.set_path(scope, path);
    !stopped
}

pub(crate) fn finish_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    EventState::new(scope, event).finish(scope);
}
