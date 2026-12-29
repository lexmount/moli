use super::*;

pub(super) fn xhr_abort_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let xhr = instance.target();
    if crate::worker::try_worker_xhr_abort_callback(scope, xhr) {
        return;
    }

    super::super::delivery::clear_xhr_request_timers(scope, xhr);
    terminate_window_xhr_fetch(scope, xhr);

    super::super::delivery::finish_xhr_abort(scope, xhr);
}
