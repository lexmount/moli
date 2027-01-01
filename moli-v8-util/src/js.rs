//! Host calls into V8. The caller still owns Realm entry, microtask policy,
//! and whether to report, reject with, or propagate an ordinary exception.
//! Capture at the call site, before a TryCatch can clear a termination.

use std::{cell::Cell, pin::pin, rc::Rc};
use v8::{Context, Function, Local, Object, PinScope, Promise, Value};

#[derive(Debug, PartialEq, Eq)]
pub enum JsFailure<E> {
    Exception(E),
    Terminated,
}

impl<E> JsFailure<E> {
    /// Convert only ordinary exceptions, leaving termination untouched.
    pub fn map_exception<F>(self, convert: impl FnOnce(E) -> F) -> JsFailure<F> {
        match self {
            Self::Exception(error) => JsFailure::Exception(convert(error)),
            Self::Terminated => JsFailure::Terminated,
        }
    }
}

/// The only failure left after handling a catchable JavaScript exception.
/// The `?` operator carries it through any caller's exception type.
#[derive(Debug, PartialEq, Eq)]
pub struct Termination;

impl<E> From<Termination> for JsFailure<E> {
    fn from(_: Termination) -> Self {
        Self::Terminated
    }
}

/// Open an exception handler without catching termination. Use `result?`
/// to propagate both failures, or `match js::catch(result)?` when the
/// algorithm must turn a throw into a rejection, report or fallback.
#[inline]
pub fn catch<T, E>(result: Result<T, JsFailure<E>>) -> Result<Result<T, E>, Termination> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(JsFailure::Exception(error)) => Ok(Err(error)),
        Err(JsFailure::Terminated) => Err(Termination),
    }
}

pub type JsResult<'s, T> = Result<T, JsFailure<Local<'s, Value>>>;

/// An abrupt completion whose exception (if any) belongs to V8's current
/// handler. The unit payload carries no JS handle across a Realm boundary.
/// A legitimate absence is represented by PendingResult<Option<T>>.
pub type PendingResult<T> = Result<T, JsFailure<()>>;

/// For native operations that cross several calls without owning a TryCatch.
#[inline]
pub fn check<E>(scope: &PinScope<'_, '_>) -> Result<(), JsFailure<E>> {
    if is_stopping(scope) {
        Err(JsFailure::Terminated)
    } else {
        Ok(())
    }
}

/// Classify a failed native operation with no result. The owning handler
/// decides how to report a non-terminating failure, with or without a JS value.
#[inline]
pub fn failed<T>(scope: &PinScope<'_, '_>) -> PendingResult<T> {
    check(scope)?;
    Err(JsFailure::Exception(()))
}

/// Hand the exception back to V8 while preserving the kind of failure for
/// Rust callers. Use this at the point that owns JS exception propagation.
pub fn forward<'s, T>(scope: &mut PinScope<'s, '_>, result: JsResult<'s, T>) -> PendingResult<T> {
    result.map_err(|failure| {
        failure.map_exception(|error| {
            scope.throw_exception(error);
        })
    })
}

impl JsFailure<Local<'_, Value>> {
    /// Return a captured exception to the caller's V8 handler. Termination
    /// has no JavaScript value and must continue unwinding on its own.
    pub fn propagate(self, scope: &mut PinScope<'_, '_>) {
        if let Self::Exception(error) = self {
            scope.throw_exception(error);
        }
    }

    /// For callbacks where V8 requires a pending exception on an empty return.
    /// An owner can stop before V8 installs its termination exception. In that
    /// gap, supply an existing value without entering JS or allocating an error.
    pub fn propagate_required_exception(self, scope: &mut PinScope<'_, '_>) {
        if matches!(self, Self::Terminated) && !scope.is_execution_terminating() {
            scope.throw_exception(v8::undefined(scope).into());
        } else {
            self.propagate(scope);
        }
    }
}

type IsolateStopCallback = fn(&PinScope<'_, '_>) -> bool;
type ContextStopCallback = dyn Fn(&PinScope<'_, '_>, Local<'_, Context>) -> bool;
struct ContextTerminationCheck(Rc<ContextStopCallback>);

/// Cache a weak lookup hint only. Each call still resolves the active realm.
pub fn remember_termination_check(isolate: &mut v8::Isolate, context: Local<'_, Context>) {
    crate::context_slots::WeakSlot::<ContextTerminationCheck>::remember(isolate, context);
}

/// The embedder knows the current owner's state even if a nested handler
/// cleared V8's exception. Never carry a stop over to another Realm.
/// Capture the owner weakly so retaining a Context cannot root its host.
///
/// The check must be a read-only predicate. Callers may skip it whenever
/// the answer cannot change the outcome, including on a clean native return.
pub fn install_termination_check(
    context: Local<'_, Context>,
    check: impl Fn(&PinScope<'_, '_>) -> bool + 'static,
) {
    install_termination_check_with_context(context, move |scope, _| check(scope));
}

/// Like [`install_termination_check`], this requires a read-only predicate.
/// Each invocation passes the current Context, including after reentry.
pub fn install_termination_check_with_context(
    context: Local<'_, Context>,
    check: impl Fn(&PinScope<'_, '_>, Local<'_, Context>) -> bool + 'static,
) {
    context.set_slot(Rc::new(ContextTerminationCheck(Rc::new(check))));
}

/// A task budget belongs to the entered isolate. A nested callback can
/// switch contexts, including to a context with no renderer binding.
/// As with [`install_termination_check`], the check must only read state.
pub fn install_isolate_termination_check(
    scope: &mut PinScope<'_, '_>,
    check: fn(&PinScope<'_, '_>) -> bool,
) {
    entry_state(scope).check.set(Some(check));
}

/// Check a dispatch budget only for the duration of its owner. Outside a
/// dispatch, ordinary native calls need not consult an empty watchdog stack.
pub fn with_isolate_termination_check<'s, 'i, T>(
    scope: &mut PinScope<'s, 'i>,
    check: IsolateStopCallback,
    dispatch: impl FnOnce(&mut PinScope<'s, 'i>) -> T,
) -> T {
    struct Restore(Rc<EntryState>, Option<IsolateStopCallback>);
    impl Drop for Restore {
        fn drop(&mut self) {
            self.0.check.set(self.1);
        }
    }

    let state = entry_state(scope);
    let previous = state.check.replace(Some(check));
    let _restore = Restore(state, previous);
    dispatch(scope)
}

/// V8 can also terminate without a page close or an expired deadline.
/// Retain that fact across nested handlers and native cleanup until the
/// outer entry returns. The next independent entry starts clean.
#[derive(Default)]
struct EntryState {
    depth: Cell<usize>,
    interrupted: Cell<bool>,
    // Keep isolate-wide state in one slot. The stop predicate outlives each
    // entry. Consult it whenever the result affects a native completion.
    check: Cell<Option<IsolateStopCallback>>,
}

fn entry_state(isolate: &mut v8::Isolate) -> Rc<EntryState> {
    isolate
        .get_slot::<Rc<EntryState>>()
        .cloned()
        .unwrap_or_else(|| {
            let state = Rc::new(EntryState::default());
            isolate.set_slot(state.clone());
            state
        })
}

#[must_use]
pub struct ExecutionScope(Rc<EntryState>);

impl ExecutionScope {
    pub fn enter(isolate: &mut v8::Isolate) -> Self {
        let state = entry_state(isolate);
        state.depth.set(state.depth.get() + 1);
        Self(state)
    }
}

impl Drop for ExecutionScope {
    fn drop(&mut self) {
        let depth = self.0.depth.get() - 1;
        self.0.depth.set(depth);
        if depth == 0 {
            self.0.interrupted.set(false);
        }
    }
}

#[inline]
fn owner_stopping(scope: &PinScope<'_, '_>, state: Option<&EntryState>) -> bool {
    if state
        .and_then(|state| state.check.get())
        .is_some_and(|check| check(scope))
    {
        return true;
    }
    let context = scope.get_current_context();
    // Release the slot before calling its predicate. A replacement must
    // invalidate the weak hint before a nested native entry can see it.
    crate::context_slots::WeakSlot::<ContextTerminationCheck>::get(scope, context)
        .map(|slot| Rc::clone(&slot.0))
        .is_some_and(|check| check(scope, context))
}

#[inline]
pub fn is_stopping(scope: &PinScope<'_, '_>) -> bool {
    scope.is_execution_terminating() || host_stopping(scope)
}

// Thousands of V8 callback adapters share this path. Inlining a slot-table
// probe into each one increases code size and first-call instruction faults.
#[inline(never)]
fn host_stopping(scope: &PinScope<'_, '_>) -> bool {
    let state = scope.get_slot::<Rc<EntryState>>().map(Rc::as_ref);
    state.is_some_and(|state| state.interrupted.get()) || owner_stopping(scope, state)
}

/// Forward an actual V8 termination through this native handler. Merely
/// returning from Rust can resume the calling JS frame after a nested getter.
/// Only the owner may request or cancel termination. If it has already been
/// cleared, the owner's stop still blocks further calls.
#[inline]
pub fn propagate_termination(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> bool {
    propagate_v8_termination(scope) || host_stopping(scope)
}

/// Propagate V8 termination even if cleanup cleared the isolate's stop bit.
#[inline]
fn propagate_v8_termination(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> bool {
    let terminated = scope.has_terminated();
    if terminated || !scope.can_continue() || scope.is_execution_terminating() {
        // A budget or Page already owns the stop until its own boundary.
        // Do not extend a recoverable timeout into the owner's next task.
        if let Some(state) = scope.get_slot::<Rc<EntryState>>()
            && state.depth.get() > 0
            && !owner_stopping(scope, Some(state))
        {
            state.interrupted.set(true);
        }
        if terminated {
            let _ = scope.rethrow();
        }
        return true;
    }
    false
}

/// JS -> native -> JS. Hold a handler until native cleanup is complete.
/// Even a successful property read during cleanup can clear the isolate's
/// terminating bit. The handler retains the termination and can forward it
/// to the suspended JS frame as the very last action of the native callback.
pub fn invoke_native<'s>(
    scope: &mut PinScope<'s, '_>,
    callback: impl FnOnce(&mut PinScope<'s, '_>),
) {
    if is_stopping(scope) {
        return;
    }
    let handler = pin!(v8::TryCatch::new(scope));
    let scope = &mut handler.init();
    callback(scope);
    // Ordinary members have already written their return value. After V8
    // termination is handled, the host check can only affect a rethrow.
    if propagate_v8_termination(scope) {
        return;
    }
    if scope.has_caught() && !host_stopping(scope) {
        let _ = scope.rethrow();
    }
}

/// Capture an operation that needs an explicit failure result. In particular
/// Ok(None), throwing undefined and termination are three different outcomes.
/// Never inspect an exception value or construct an error on the stopping path.
#[inline]
pub fn capture<'s, T>(
    scope: &mut PinScope<'s, '_>,
    operation: impl FnOnce(&mut PinScope<'s, '_>) -> T,
) -> JsResult<'s, T> {
    if is_stopping(scope) {
        return Err(JsFailure::Terminated);
    }
    let handler = pin!(v8::TryCatch::new(scope));
    let scope = &mut handler.init();
    let result = operation(scope);
    if propagate_termination(scope) {
        return Err(JsFailure::Terminated);
    }
    match scope.exception() {
        Some(error) => Err(JsFailure::Exception(error)),
        None => Ok(result),
    }
}

/// Own the exception boundary for a native operation that leaves ordinary
/// throws in V8. Preserve the original value (even undefined). A missing
/// handle with no pending throw still needs a reason for rejection.
pub fn capture_pending<'s, T>(
    scope: &mut PinScope<'s, '_>,
    operation: impl FnOnce(&mut PinScope<'s, '_>) -> PendingResult<T>,
    fallback: &'static str,
) -> JsResult<'s, T> {
    capture(scope, operation)?.map_err(|failure| {
        failure.map_exception(|()| {
            let message = v8::String::new(scope, fallback).expect("static error message");
            v8::Exception::type_error(scope, message)
        })
    })
}

pub fn call<'s>(
    scope: &mut PinScope<'s, '_>,
    function: Local<'_, Function>,
    receiver: Local<'_, Value>,
    arguments: &[Local<'_, Value>],
) -> JsResult<'s, Option<Local<'s, Value>>> {
    capture(scope, |scope| function.call(scope, receiver, arguments))
}

pub fn get<'s>(
    scope: &mut PinScope<'s, '_>,
    object: Local<'_, Object>,
    key: Local<'_, Value>,
) -> JsResult<'s, Option<Local<'s, Value>>> {
    capture(scope, |scope| object.get(scope, key))
}

pub fn then2<'s>(
    scope: &mut PinScope<'s, '_>,
    promise: Local<'_, Promise>,
    fulfilled: Local<'_, Function>,
    rejected: Local<'_, Function>,
) -> JsResult<'s, Option<Local<'s, Promise>>> {
    capture(scope, |scope| promise.then2(scope, fulfilled, rejected))
}

/// Web IDL Promise<T> return conversion. A fresh capability observes
/// thenables and adopts even an existing promise from the callback Realm.
/// Only an ordinary throw can produce a rejected promise here.
pub fn promise_from_result<'s>(
    scope: &mut PinScope<'s, '_>,
    result: JsResult<'s, Option<Local<'s, Value>>>,
) -> JsResult<'s, Local<'s, Promise>> {
    let completion =
        catch(result)?.map(|value| value.unwrap_or_else(|| v8::undefined(scope).into()));
    let promise = capture(scope, |scope| pending::new_promise(scope, completion))?;
    promise.map_err(|failure| {
        failure.map_exception(|()| {
            completion
                .err()
                .unwrap_or_else(|| v8::undefined(scope).into())
        })
    })
}

/// Entry points for callers that already own exception handling. Leave the
/// exception pending for their TryCatch, including its message and stack.
pub mod pending {
    use super::*;

    // An empty V8 handle here is an abrupt completion. Only the owning
    // handler can inspect the pending exception and its original stack.
    #[inline]
    fn enter<T>(
        scope: &PinScope<'_, '_>,
        operation: impl FnOnce() -> Option<T>,
    ) -> PendingResult<T> {
        check(scope)?;
        let value = operation();
        check(scope)?;
        value.ok_or(JsFailure::Exception(()))
    }

    /// A native algorithm can re-enter JS more than once, including through
    /// nested callbacks with no return value. Its result is usable only if
    /// the owner is still running when the algorithm returns.
    #[inline]
    pub fn invoke<'s, T>(
        scope: &mut PinScope<'s, '_>,
        operation: impl FnOnce(&mut PinScope<'s, '_>) -> PendingResult<T>,
    ) -> PendingResult<T> {
        check(scope)?;
        let result = operation(scope);
        check(scope)?;
        result
    }

    pub fn get<'s>(
        scope: &PinScope<'s, '_>,
        object: Local<'_, Object>,
        key: Local<'_, Value>,
    ) -> PendingResult<Local<'s, Value>> {
        enter(scope, || object.get(scope, key))
    }

    pub fn set(
        scope: &PinScope<'_, '_>,
        object: Local<'_, Object>,
        key: Local<'_, Value>,
        value: Local<'_, Value>,
    ) -> PendingResult<bool> {
        enter(scope, || object.set(scope, key, value))
    }

    #[inline]
    pub fn call<'s>(
        scope: &PinScope<'s, '_>,
        function: Local<'_, Function>,
        receiver: Local<'_, Value>,
        arguments: &[Local<'_, Value>],
    ) -> PendingResult<Local<'s, Value>> {
        enter(scope, || function.call(scope, receiver, arguments))
    }

    /// A checkpoint can reenter author code and consume a termination
    /// inside a nested promise reaction. Check the owner on both sides.
    pub fn checkpoint(scope: &mut PinScope<'_, '_>) -> PendingResult<()> {
        invoke(scope, |scope| {
            scope.perform_microtask_checkpoint();
            Ok(())
        })
    }

    pub fn run<'s>(
        scope: &PinScope<'s, '_>,
        script: Local<'_, v8::Script>,
    ) -> PendingResult<Local<'s, Value>> {
        enter(scope, || script.run(scope))
    }

    pub fn evaluate<'s>(
        scope: &PinScope<'s, '_>,
        module: Local<'_, v8::Module>,
    ) -> PendingResult<Local<'s, Value>> {
        enter(scope, || module.evaluate(scope))
    }

    pub fn construct<'s>(
        scope: &PinScope<'s, '_>,
        constructor: Local<'_, Function>,
        arguments: &[Local<'_, Value>],
    ) -> PendingResult<Local<'s, Object>> {
        enter(scope, || constructor.new_instance(scope, arguments))
    }

    pub fn then<'s>(
        scope: &PinScope<'s, '_>,
        promise: Local<'_, Promise>,
        fulfilled: Local<'_, Function>,
    ) -> PendingResult<Local<'s, Promise>> {
        enter(scope, || promise.then(scope, fulfilled))
    }

    pub fn then2<'s>(
        scope: &PinScope<'s, '_>,
        promise: Local<'_, Promise>,
        fulfilled: Local<'_, Function>,
        rejected: Local<'_, Function>,
    ) -> PendingResult<Local<'s, Promise>> {
        enter(scope, || promise.then2(scope, fulfilled, rejected))
    }

    /// Allocate and settle a fresh promise in the entered Realm.
    pub fn new_promise<'s>(
        scope: &PinScope<'s, '_>,
        result: Result<Local<'_, Value>, Local<'_, Value>>,
    ) -> PendingResult<Local<'s, Promise>> {
        let resolver = enter(scope, || v8::PromiseResolver::new(scope))?;
        let settled = match result {
            Ok(value) => resolve(scope, resolver, value)?,
            Err(reason) => reject(scope, resolver, reason)?,
        };
        if !settled {
            return failed(scope);
        }
        Ok(resolver.get_promise(scope))
    }

    pub fn resolve(
        scope: &PinScope<'_, '_>,
        resolver: Local<'_, v8::PromiseResolver>,
        value: Local<'_, Value>,
    ) -> PendingResult<bool> {
        enter(scope, || resolver.resolve(scope, value))
    }

    pub fn reject(
        scope: &PinScope<'_, '_>,
        resolver: Local<'_, v8::PromiseResolver>,
        reason: Local<'_, Value>,
    ) -> PendingResult<bool> {
        enter(scope, || resolver.reject(scope, reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval<'s>(scope: &mut PinScope<'s, '_>, source: &str) -> Local<'s, Value> {
        let source = v8::String::new(scope, source).unwrap();
        v8::Script::compile(scope, source, None)
            .unwrap()
            .run(scope)
            .unwrap()
    }

    #[test]
    fn catching_an_exception_never_runs_the_handler_for_termination() {
        fn recover(result: Result<Option<i32>, JsFailure<i32>>) -> PendingResult<Option<i32>> {
            Ok(catch(result)?.unwrap_or_else(Some))
        }

        assert_eq!(recover(Ok(None)), Ok(None));
        assert_eq!(recover(Err(JsFailure::Exception(42))), Ok(Some(42)));
        assert_eq!(
            recover(Err(JsFailure::Terminated)),
            Err(JsFailure::Terminated)
        );
    }

    #[test]
    fn distinguishes_absence_throwing_undefined_and_a_getter_exception() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        assert!(matches!(capture(scope, |_| None::<()>), Ok(None)));
        let function =
            Local::<Function>::try_from(eval(scope, "(() => { throw undefined })")).unwrap();
        let receiver = v8::undefined(scope).into();
        assert!(matches!(call(scope, function, receiver, &[]),
            Err(JsFailure::Exception(error)) if error.is_undefined()));
        let object = Local::<Object>::try_from(eval(
            scope,
            "({ get x() { throw this }, valueOf() { throw this } })",
        ))
        .unwrap();
        let key = v8::String::new(scope, "x").unwrap();
        assert!(matches!(get(scope, object, key.into()),
            Err(JsFailure::Exception(error)) if error.strict_equals(object.into())));
        assert!(matches!(capture(scope, |scope| object.number_value(scope)),
            Err(JsFailure::Exception(error)) if error.strict_equals(object.into())));
    }

    fn stop_owner<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        scope.terminate_execution();
    }

    #[test]
    fn native_success_defers_a_host_only_stop_until_the_next_entry() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let calls = Rc::new(Cell::new(0));
        install_termination_check(context, {
            let calls = calls.clone();
            move |_| {
                calls.set(calls.get() + 1);
                false
            }
        });
        invoke_native(scope, |_| {});
        assert_eq!(calls.replace(0), 1);

        let _entry = ExecutionScope::enter(scope);
        invoke_native(scope, |_| {});
        assert_eq!(calls.get(), 1);
        invoke_native(scope, |_| install_termination_check(context, |_| true));
        invoke_native(scope, |_| panic!("the next native entry must see the stop"));
        install_termination_check(context, |_| false);
        // Operations that consume a completion must still reject the result.
        let result = capture(scope, |_| install_termination_check(context, |_| true));
        assert!(matches!(result, Err(JsFailure::Terminated)));
    }

    #[test]
    fn native_exception_uses_the_current_owner_at_exit() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let _entry = ExecutionScope::enter(scope);
        for stop in [false, true] {
            install_termination_check(context, |_| false);
            v8::tc_scope!(let scope, scope);
            let error = Object::new(scope);
            invoke_native(scope, |inner| {
                install_termination_check(context, move |_| stop);
                inner.throw_exception(error.into());
            });
            assert_eq!(scope.has_caught(), !stop);
            if !stop {
                assert!(scope.exception().unwrap().strict_equals(error.into()));
            }
        }
    }

    #[test]
    fn getter_termination_unwinds_the_calling_js_frame() {
        fn read<'s>(
            scope: &mut PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _: v8::ReturnValue<'s>,
        ) {
            let object = Local::<Object>::try_from(args.get(0)).unwrap();
            let key = v8::String::new(scope, "x").unwrap();
            let cleanup_key = v8::String::new(scope, "y").unwrap();
            invoke_native(scope, |scope| {
                let _ = get(scope, object, key.into());
                // Model cleanup that uses V8 after the nested call unwinds.
                let _ = object.get(scope, cleanup_key.into());
            });
        }
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let stop = Function::new(scope, stop_owner).unwrap();
        let read = Function::new(scope, read).unwrap();
        let caller = Local::<Function>::try_from(eval(
            scope,
            r#"
            ((stop, read) => {
                globalThis.continued = false;
                read({ get x() { stop(); for (let i=0; i<100000; i++) {} } });
                globalThis.continued = true;
            })
        "#,
        ))
        .unwrap();
        let receiver = v8::undefined(scope).into();
        let result = call(scope, caller, receiver, &[stop.into(), read.into()]);
        scope.cancel_terminate_execution();
        assert!(eval(scope, "continued").is_false());
        assert!(matches!(result, Err(JsFailure::Terminated)));
    }

    #[test]
    fn required_exception_preserves_v8_termination() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let stop = Function::new(scope, stop_owner).unwrap();
        let caller = Local::<Function>::try_from(eval(
            scope,
            "(stop => { stop(); for (let i = 0; i < 100000; i++) {} })",
        ))
        .unwrap();
        let receiver = v8::undefined(scope).into();
        let handler = pin!(v8::TryCatch::new(scope));
        let scope = &mut handler.init();
        let failure = call(scope, caller, receiver, &[stop.into()]).unwrap_err();
        assert!(matches!(failure, JsFailure::Terminated));
        failure.propagate_required_exception(scope);
        assert!(scope.has_terminated());
        scope.cancel_terminate_execution();
    }

    #[test]
    fn termination_during_a_call_is_not_a_js_exception() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let stop = v8::Function::new(scope, stop_owner).unwrap();
        let function = Local::<Function>::try_from(eval(
            scope,
            "(stop => { stop(); for (let i = 0; i < 100000; i++) {} return 1 })",
        ))
        .unwrap();
        let receiver = v8::undefined(scope).into();
        {
            let _entry = ExecutionScope::enter(scope);
            {
                let _nested = ExecutionScope::enter(scope);
                assert!(matches!(
                    call(scope, function, receiver, &[stop.into()]),
                    Err(JsFailure::Terminated)
                ));
            }
            scope.cancel_terminate_execution();
            // Installing a budget mid-entry must not clear an earlier interruption.
            install_isolate_termination_check(scope, |_| false);
            assert!(is_stopping(scope));
            assert_eq!(pending::checkpoint(scope), Err(JsFailure::Terminated));
        }
        assert!(!is_stopping(scope));
        assert_eq!(eval(scope, "6 * 7").integer_value(scope), Some(42));
    }

    #[test]
    fn isolate_stop_is_live_across_entries_and_realms() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let peer = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        install_isolate_termination_check(scope, |_| false);
        {
            let _entry = ExecutionScope::enter(scope);
            let result = capture(scope, |scope| {
                let _nested = ExecutionScope::enter(scope);
                install_isolate_termination_check(scope, |_| true);
            });
            assert!(matches!(result, Err(JsFailure::Terminated)));
        }
        let _entry = ExecutionScope::enter(scope);
        let scope = &mut v8::ContextScope::new(scope, peer);
        assert!(is_stopping(scope));
        install_isolate_termination_check(scope, |_| false);
        assert!(!is_stopping(scope));
        install_termination_check_with_context(peer, |scope, realm| {
            assert_eq!(realm, scope.get_current_context());
            true
        });
        assert!(is_stopping(scope));
    }

    #[test]
    fn owner_stop_survives_v8_reset_and_stays_in_its_realm() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let peer = Context::new(scope, Default::default());
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            let function =
                Local::<Function>::try_from(eval(scope, "(function f() { return 1 })")).unwrap();
            let resolver = v8::PromiseResolver::new(scope).unwrap();
            let promise = resolver.get_promise(scope);
            let thenable = eval(
                scope,
                "({get then() { throw new Error('unexpected reentry') }})",
            );
            let receiver = v8::undefined(scope).into();
            let result = capture(scope, |scope| {
                install_termination_check(context, |_| true);
                scope.terminate_execution();
                scope.cancel_terminate_execution();
                Some(42)
            });
            assert!(matches!(result, Err(JsFailure::Terminated)));
            assert!(matches!(
                capture(scope, |_| panic!("unexpected reentry")),
                Err(JsFailure::Terminated)
            ));
            assert!(matches!(
                pending::call(scope, function, receiver, &[]),
                Err(JsFailure::Terminated)
            ));
            assert!(matches!(
                pending::construct(scope, function, &[]),
                Err(JsFailure::Terminated)
            ));
            assert!(matches!(
                then2(scope, promise, function, function),
                Err(JsFailure::Terminated)
            ));
            assert!(!promise.has_handler());
            assert_eq!(
                pending::resolve(scope, resolver, thenable),
                Err(JsFailure::Terminated)
            );
            assert_eq!(
                pending::reject(scope, resolver, receiver),
                Err(JsFailure::Terminated)
            );
            assert_eq!(promise.state(), v8::PromiseState::Pending);
            assert_eq!(pending::checkpoint(scope), Err(JsFailure::Terminated));
        }
        let scope = &mut v8::ContextScope::new(scope, peer);
        let function = Local::<Function>::try_from(eval(scope, "(() => 42)")).unwrap();
        let receiver = v8::undefined(scope).into();
        assert_eq!(
            call(scope, function, receiver, &[])
                .unwrap()
                .unwrap()
                .integer_value(scope),
            Some(42)
        );
    }

    #[test]
    fn isolate_budget_installed_during_a_call_is_checked_across_realms_and_entries() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first = Context::new(scope, Default::default());
        let second = Context::new(scope, Default::default());
        {
            let scope = &mut v8::ContextScope::new(scope, first);
            let _entry = ExecutionScope::enter(scope);
            let result = capture(scope, |scope| {
                install_isolate_termination_check(scope, |_| true);
            });
            assert!(matches!(result, Err(JsFailure::Terminated)));
        }
        let scope = &mut v8::ContextScope::new(scope, second);
        let _entry = ExecutionScope::enter(scope);
        assert!(is_stopping(scope));
        install_isolate_termination_check(scope, |_| false);
        assert!(!is_stopping(scope));
    }

    #[test]
    fn native_callback_only_rethrows_an_ordinary_exception_for_a_running_owner() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let handler = pin!(v8::TryCatch::new(scope));
        let scope = &mut handler.init();
        invoke_native(scope, |scope| {
            let error = v8::undefined(scope);
            scope.throw_exception(error.into());
        });
        assert!(scope.exception().unwrap().is_undefined());
        scope.reset();
        invoke_native(scope, |scope| {
            install_termination_check(context, |_| true);
            let error = v8::undefined(scope);
            scope.throw_exception(error.into());
        });
        assert!(!scope.has_caught());
        invoke_native(scope, |_| {
            panic!("stopped owner must reject the next callback")
        });
    }

    #[test]
    fn scoped_budget_restores_the_outer_check_after_dispatch() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        with_isolate_termination_check(
            scope,
            |_| false,
            |scope| {
                assert!(!is_stopping(scope));
                with_isolate_termination_check(
                    scope,
                    |_| true,
                    |scope| {
                        assert!(is_stopping(scope));
                    },
                );
                assert!(!is_stopping(scope));
            },
        );
        assert!(!is_stopping(scope));
    }

    #[test]
    fn remembered_check_follows_realm_state_and_replacement() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first = Context::new(scope, Default::default());
        let second = Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, first);
        let stopped = Rc::new(Cell::new(false));
        let signal = stopped.clone();
        install_termination_check(first, move |_| signal.get());
        remember_termination_check(scope, first);
        assert!(!is_stopping(scope));
        stopped.set(true);
        assert!(is_stopping(scope));
        {
            let scope = &mut v8::ContextScope::new(scope, second);
            assert!(!is_stopping(scope));
            install_termination_check(second, |_| true);
            assert!(is_stopping(scope));
        }
        stopped.set(false);
        assert!(!is_stopping(scope));
        let entered = Cell::new(false);
        install_termination_check(first, move |scope| {
            assert!(!entered.replace(true), "nested entry used a stale check");
            install_termination_check(scope.get_current_context(), |_| true);
            is_stopping(scope)
        });
        remember_termination_check(scope, first);
        assert!(is_stopping(scope));
        install_termination_check(first, |_| false);
        assert!(!is_stopping(scope));
    }
}
