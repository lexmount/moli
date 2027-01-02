use super::new_dom_exception_value;
use crate::util::throw_type_error;
use moli_webapi::events::state::EventState;

pub(crate) fn prepare_script_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(EventState<'s>, v8::Local<'s, v8::String>)> {
    let event = v8::Local::<v8::Object>::try_from(value).ok();
    let Some((state, initialized)) = event.and_then(|event| {
        let state = EventState::from_local(scope, event);
        state.initialized(scope).map(|flag| (state, flag))
    }) else {
        throw_type_error(scope, "EventTarget.dispatchEvent requires an Event.");
        return None;
    };
    if !initialized || state.flags(scope).dispatching() {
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

// Even a pre-stopped event needs finish(), but its listeners must not run.
pub(crate) fn begin_at_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    current_target: v8::Local<'s, v8::Object>,
    state: EventState<'s>,
) -> bool {
    let stopped = state.begin(scope);
    state.set_target(scope, target.into());
    state.set_current_target(scope, current_target.into(), 2);
    let path = v8::Array::new_with_elements(scope, &[current_target.into()]);
    state.set_path(scope, path);
    !stopped
}
