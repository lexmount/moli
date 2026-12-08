//! Host entry points into JavaScript. Keep the microtask nesting boundary at
//! the actual V8 invocation; entering a context alone does not execute script.

use moli_v8_util::js::{PendingResult, pending};

pub(crate) fn can_perform_script_cleanup_checkpoint(scope: &v8::PinScope<'_, '_>) -> bool {
    !moli_v8_util::js::is_stopping(scope)
        && scope
            .get_current_context()
            .get_microtask_queue()
            .is_some_and(|queue| {
                queue.get_microtasks_scope_depth() == 0 && !queue.is_running_microtasks()
            })
}

pub(crate) fn execute_compiled_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    script: v8::Local<'_, v8::Script>,
) -> PendingResult<v8::Local<'s, v8::Value>> {
    run(scope, |scope| pending::run(scope, script))
}

pub(crate) fn evaluate_module<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    module: v8::Local<'_, v8::Module>,
) -> PendingResult<v8::Local<'s, v8::Value>> {
    run(scope, |scope| pending::evaluate(scope, module))
}

pub(crate) fn call_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    function: v8::Local<'_, v8::Function>,
    receiver: v8::Local<'_, v8::Value>,
    arguments: &[v8::Local<'_, v8::Value>],
) -> PendingResult<v8::Local<'s, v8::Value>> {
    run(scope, |scope| {
        pending::call(scope, function, receiver, arguments)
    })
}

pub(crate) fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'_, v8::Function>,
    arguments: &[v8::Local<'_, v8::Value>],
) -> PendingResult<v8::Local<'s, v8::Object>> {
    run(scope, |scope| {
        pending::construct(scope, constructor, arguments)
    })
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

pub(crate) fn perform_animation_microtask_checkpoint(
    scope: &mut v8::PinScope<'_, '_>,
) -> moli_v8_util::js::PendingResult<()> {
    let _sample = freeze_animation_time(scope);
    moli_v8_util::js::pending::checkpoint(scope)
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
