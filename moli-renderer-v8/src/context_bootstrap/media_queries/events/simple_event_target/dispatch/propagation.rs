use super::*;

/// Dispatch a non-DOM target's explicit parent chain using the same listener
/// snapshots, callback invocation and exception reporting as standalone targets.
pub(crate) fn dispatch_simple_event_target_event_with_ancestors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event_type: &(impl EventTypeKey + ?Sized),
    event: v8::Local<'s, v8::Object>,
    ancestors: &[v8::Local<'s, v8::Object>],
) -> SimpleEventDispatchResult {
    let Some(target) = resolve_event_target(scope, target) else {
        return SimpleEventDispatchResult {
            uncanceled: true,
            ..Default::default()
        };
    };
    // Keep the registry owner alongside each path entry's logical target.
    // Neither the source wrapper nor another target's registry can substitute
    // for these identities when a native receiver has a fixed dispatch target.
    let mut path = Vec::with_capacity(1 + ancestors.len());
    path.push(target);
    for ancestor in ancestors {
        if let Some(ancestor) = resolve_event_target(scope, *ancestor) {
            path.push(ancestor);
        }
    }
    let state = EventState::new(scope, event);
    let projected =
        event_target_dispatch::target_in_event_realm(scope, state, target.dispatch_target());
    let stopped = state.begin(scope);
    state.set_target(scope, projected.into());
    let values = path
        .iter()
        .map(|target| target.dispatch_target().into())
        .collect::<Vec<_>>();
    let composed_path = v8::Array::new_with_elements(scope, &values);
    state.set_path(scope, composed_path);
    let mut result = SimpleEventDispatchResult::default();
    if !stopped {
        for capture in [true, false] {
            for position in 0..path.len() {
                let index = if capture {
                    path.len() - 1 - position
                } else {
                    position
                };
                if !capture && index != 0 && !state.boolean(scope, "bubbles") {
                    continue;
                }
                if state.flags(scope).propagation_stopped() {
                    break;
                }
                let target = path[index];
                let current = event_target_dispatch::target_in_event_realm(
                    scope,
                    state,
                    target.dispatch_target(),
                );
                let phase = if index == 0 {
                    2
                } else if capture {
                    1
                } else {
                    3
                };
                state.set_current_target(scope, current.into(), phase);
                let Some(target) = ResolvedSimpleEventTarget::from_identity(scope, target) else {
                    continue;
                };
                let invoked =
                    invoke_simple_event_listeners(scope, &target, event_type, state, capture, None);
                result.dispatched |= invoked.dispatched;
                result.did_listeners_throw |= invoked.did_listeners_throw;
            }
        }
    }
    result.uncanceled = finish_event_state(scope, state, None);
    result
}
