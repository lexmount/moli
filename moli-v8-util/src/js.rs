//! Host calls into V8. The caller still owns Realm entry, microtask policy,
//! and whether to report, reject with, or propagate an ordinary exception.
//! Capture at the call site, before a TryCatch can clear a termination.

use std::{pin::pin, rc::Rc};
use v8::{Context, Function, Local, Object, PinScope, Promise, Value};

#[derive(Debug)]
pub enum JsFailure<E> {
    Exception(E),
    Terminated,
}

pub type JsResult<'s, T> = Result<T, JsFailure<Local<'s, Value>>>;

impl JsFailure<Local<'_, Value>> {
    /// Return a captured exception to the caller's V8 handler. Termination
    /// has no JavaScript value and must continue unwinding on its own.
    pub fn propagate(self, scope: &mut PinScope<'_, '_>) {
        if let Self::Exception(error) = self {
            scope.throw_exception(error);
        }
    }
}

struct TerminationCheck(fn(&PinScope<'_, '_>) -> bool);

/// The embedder knows the current owner's state even if a nested handler
/// cleared V8's exception. Never carry a stop over to another Realm.
pub fn install_termination_check(
    context: Local<'_, Context>,
    check: fn(&PinScope<'_, '_>) -> bool,
) {
    context.set_slot(Rc::new(TerminationCheck(check)));
}

/// A task budget belongs to the entered isolate. A nested callback can
/// switch contexts, including to a context with no renderer binding.
pub fn install_isolate_termination_check(
    scope: &mut PinScope<'_, '_>,
    check: fn(&PinScope<'_, '_>) -> bool,
) {
    scope.set_slot(TerminationCheck(check));
}

#[inline]
pub fn is_stopping(scope: &PinScope<'_, '_>) -> bool {
    scope.is_execution_terminating()
        || scope
            .get_slot::<TerminationCheck>()
            .is_some_and(|check| (check.0)(scope))
        || scope
            .get_current_context()
            .get_slot::<TerminationCheck>()
            .is_some_and(|check| (check.0)(scope))
}

/// Forward an actual V8 termination through this native handler. Merely
/// returning from Rust can resume the calling JS frame after a nested getter.
/// Only the owner may request or cancel termination. If it has already been
/// cleared, the owner's stop still blocks further calls.
#[inline]
pub fn propagate_termination(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> bool {
    if scope.has_terminated() {
        let _ = scope.rethrow();
        return true;
    }
    !scope.can_continue() || is_stopping(scope)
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
    if !propagate_termination(scope) && scope.has_caught() {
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

/// Entry points for callers that already own exception handling. Leave the
/// exception pending for their TryCatch, including its message and stack.
pub mod pending {
    use super::*;

    #[inline]
    fn enter<T>(scope: &PinScope<'_, '_>, operation: impl FnOnce() -> Option<T>) -> Option<T> {
        if is_stopping(scope) {
            return None;
        }
        let value = operation()?;
        (!is_stopping(scope)).then_some(value)
    }

    pub fn get<'s>(
        scope: &PinScope<'s, '_>,
        object: Local<'_, Object>,
        key: Local<'_, Value>,
    ) -> Option<Local<'s, Value>> {
        enter(scope, || object.get(scope, key))
    }

    pub fn set(
        scope: &PinScope<'_, '_>,
        object: Local<'_, Object>,
        key: Local<'_, Value>,
        value: Local<'_, Value>,
    ) -> Option<bool> {
        enter(scope, || object.set(scope, key, value))
    }

    #[inline]
    pub fn call<'s>(
        scope: &PinScope<'s, '_>,
        function: Local<'_, Function>,
        receiver: Local<'_, Value>,
        arguments: &[Local<'_, Value>],
    ) -> Option<Local<'s, Value>> {
        enter(scope, || function.call(scope, receiver, arguments))
    }

    pub fn run<'s>(
        scope: &PinScope<'s, '_>,
        script: Local<'_, v8::Script>,
    ) -> Option<Local<'s, Value>> {
        enter(scope, || script.run(scope))
    }

    pub fn evaluate<'s>(
        scope: &PinScope<'s, '_>,
        module: Local<'_, v8::Module>,
    ) -> Option<Local<'s, Value>> {
        enter(scope, || module.evaluate(scope))
    }

    pub fn construct<'s>(
        scope: &PinScope<'s, '_>,
        constructor: Local<'_, Function>,
        arguments: &[Local<'_, Value>],
    ) -> Option<Local<'s, Object>> {
        enter(scope, || constructor.new_instance(scope, arguments))
    }

    pub fn then<'s>(
        scope: &PinScope<'s, '_>,
        promise: Local<'_, Promise>,
        fulfilled: Local<'_, Function>,
    ) -> Option<Local<'s, Promise>> {
        enter(scope, || promise.then(scope, fulfilled))
    }

    pub fn then2<'s>(
        scope: &PinScope<'s, '_>,
        promise: Local<'_, Promise>,
        fulfilled: Local<'_, Function>,
        rejected: Local<'_, Function>,
    ) -> Option<Local<'s, Promise>> {
        enter(scope, || promise.then2(scope, fulfilled, rejected))
    }

    pub fn resolve(
        scope: &PinScope<'_, '_>,
        resolver: Local<'_, v8::PromiseResolver>,
        value: Local<'_, Value>,
    ) -> Option<bool> {
        enter(scope, || resolver.resolve(scope, value))
    }

    pub fn reject(
        scope: &PinScope<'_, '_>,
        resolver: Local<'_, v8::PromiseResolver>,
        reason: Local<'_, Value>,
    ) -> Option<bool> {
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
        assert!(matches!(
            call(scope, function, receiver, &[stop.into()]),
            Err(JsFailure::Terminated)
        ));
        scope.cancel_terminate_execution();
        assert_eq!(eval(scope, "6 * 7").integer_value(scope), Some(42));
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
            let promise = v8::PromiseResolver::new(scope).unwrap().get_promise(scope);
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
            assert!(pending::call(scope, function, receiver, &[]).is_none());
            assert!(pending::construct(scope, function, &[]).is_none());
            assert!(matches!(
                then2(scope, promise, function, function),
                Err(JsFailure::Terminated)
            ));
            assert!(!promise.has_handler());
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
}
