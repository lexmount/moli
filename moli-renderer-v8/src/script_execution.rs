//! Host entry points into JavaScript. Keep the microtask nesting boundary at
//! the actual V8 invocation; entering a context alone does not execute script.

use crate::v8_execution_watchdog::V8ExecutionWatchdog;

pub(crate) fn execute_compiled_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    script: v8::Local<'_, v8::Script>,
) -> Option<v8::Local<'s, v8::Value>> {
    run(scope, |scope| script.run(scope))
}

pub(crate) fn evaluate_module<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    module: v8::Local<'_, v8::Module>,
) -> Option<v8::Local<'s, v8::Value>> {
    run(scope, |scope| module.evaluate(scope))
}

pub(crate) fn call_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    function: v8::Local<'_, v8::Function>,
    receiver: v8::Local<'_, v8::Value>,
    arguments: &[v8::Local<'_, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
        return None;
    }
    run(scope, |scope| function.call(scope, receiver, arguments))
}

pub(crate) fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'_, v8::Function>,
    arguments: &[v8::Local<'_, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    run(scope, |scope| constructor.new_instance(scope, arguments))
}

pub(crate) fn can_perform_script_cleanup_microtask_checkpoint(
    scope: &v8::PinScope<'_, '_>,
) -> bool {
    !scope.is_execution_terminating()
        && scope
            .get_current_context()
            .get_microtask_queue()
            .is_some_and(|queue| {
                queue.get_microtasks_scope_depth() == 0 && !queue.is_running_microtasks()
            })
}

/// Clean up after a callback has exited its script and incumbent scopes.
pub(crate) fn perform_callback_cleanup_microtask_checkpoint(scope: &mut v8::PinScope<'_, '_>) {
    if scope.get_microtasks_policy() != v8::MicrotasksPolicy::Explicit
        || !can_perform_script_cleanup_microtask_checkpoint(scope)
        || V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
        || crate::worker::worker_termination_requested(scope)
    {
        return;
    }
    if !crate::worker::perform_callback_cleanup_checkpoint_if_worker(scope) {
        crate::script_vm::perform_window_microtask_checkpoint(scope);
    }
}

// Page and worker isolates use Explicit policy: this records native nesting,
// while the script owner still chooses when to checkpoint. Inspector's Scoped
// policy checkpoints on the outermost scope exit. Auto keeps V8's API behavior.
fn run<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    execute: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    moli_v8_util::with_microtasks_scope(scope, execute)
}
