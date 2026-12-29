//! Host entry points into JavaScript. Keep the microtask nesting boundary at
//! the actual V8 invocation; entering a context alone does not execute script.

use std::rc::Rc;

use crate::{v8_execution_watchdog::V8ExecutionWatchdog, v8_heap_limit::V8HeapLimit};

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

/// Keep a Web IDL callback and synchronous exception reporting inside one
/// script entry. The relevant and incumbent scopes can unwind before the
/// report, but a Scoped checkpoint must wait for the error handler too.
pub(crate) fn with_callback_scope<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    invoke_and_report: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    if scope.get_microtasks_policy() == v8::MicrotasksPolicy::Scoped {
        let result = run(scope, invoke_and_report);
        crate::script_vm::finish_scoped_window_callback(scope);
        result
    } else {
        invoke_and_report(scope)
    }
}

pub(crate) fn freeze_animation_time(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::animation_clock::AnimationScriptTimeGuard> {
    let (binding, crate::common_runtime::RuntimeExecutionContext::Window(_)) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)?
    else {
        return None;
    };
    Some(
        binding
            .runtime()?
            .animation_clock
            .enter_script_time(std::time::Instant::now()),
    )
}

pub(crate) fn perform_animation_microtask_checkpoint(scope: &mut v8::PinScope<'_, '_>) {
    // V8 forgets a termination once the callback before this checkpoint has
    // unwound. Terminated again, it drops the microtasks instead of running them.
    if let Some(heap_limit) = scope.get_slot::<Rc<V8HeapLimit>>() {
        heap_limit.stop_script_if_exhausted();
    }

    let _sample = freeze_animation_time(scope);
    scope.perform_microtask_checkpoint();
}

// Page and worker isolates use Explicit policy: this records native nesting,
// while the script owner still chooses when to checkpoint. Inspector's Scoped
// policy checkpoints on the outermost scope exit. Auto keeps V8's API behavior.
fn run<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    execute: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let _sample = freeze_animation_time(scope);
    moli_v8_util::with_microtasks_scope(scope, execute)
}
