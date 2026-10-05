use moli_v8_util::v8str;

type MemberCallback<'s> =
    for<'i> fn(&mut v8::PinScope<'s, 'i>, v8::FunctionCallbackArguments<'s>, v8::ReturnValue<'s>);

/// Keep the V8 exception and termination boundary shared across ordinary
/// methods and accessors. V8 still gets a distinct native entry per member.
#[inline(never)]
pub fn invoke_member_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
    callback: MemberCallback<'s>,
) {
    moli_v8_util::js::invoke_native(scope, |scope| callback(scope, args, rv));
}

/// Validate the receiver inside the native exception boundary. Plain checks
/// return the unit value. Resolved checks pass the native instance on once.
#[inline(never)]
pub fn invoke_checked_member_callback<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
    resolve: for<'i> fn(&mut v8::PinScope<'s, 'i>, v8::Local<'s, v8::Object>) -> Option<T>,
    callback: for<'i> fn(
        &mut v8::PinScope<'s, 'i>,
        T,
        v8::FunctionCallbackArguments<'s>,
        v8::ReturnValue<'s>,
    ),
) {
    moli_v8_util::js::invoke_native(scope, |scope| {
        if let Some(receiver) = resolve(scope, args.this()) {
            callback(scope, receiver, args, rv);
        } else {
            throw_illegal_invocation(scope);
        }
    });
}

/// Completes native constructor identity only after a successful callback.
/// Callback data, subclass receivers, and replacement return objects retain
/// their original V8 semantics.
#[doc(hidden)]
pub fn invoke_web_api_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
    interface: crate::WebApiInterfaceDescriptor,
    callback: MemberCallback<'s>,
) {
    if moli_v8_util::js::is_stopping(scope) {
        return;
    }
    let receiver = args.this();
    let construct = args.is_construct_call();
    v8::tc_scope!(let scope, scope);
    let Some((args, deferred)) = crate::constructor::restore_constructor_new_target(scope, args)
    else {
        return;
    };
    callback(scope, args, rv);
    if deferred && scope.can_continue() {
        crate::constructor::clear_constructor_invocation(scope, receiver);
    }
    if moli_v8_util::js::propagate_termination(scope) {
        return;
    }
    if scope.has_caught() {
        scope.rethrow();
        return;
    }
    let result = rv.get(scope);
    let object = match v8::Local::<v8::Object>::try_from(result) {
        Ok(object) => object,
        Err(_) if construct => receiver,
        Err(_) => return,
    };
    if let Err(error) = interface.initialize(scope, object) {
        let message =
            v8::String::new(scope, &error.to_string()).expect("constructor identity error");
        let exception = v8::Exception::type_error(scope, message);
        scope.throw_exception(exception);
        scope.rethrow();
    }
}

pub fn throw_illegal_invocation(scope: &mut v8::PinScope<'_, '_>) {
    let message = v8str(scope, "Illegal invocation");
    let exception = v8::Exception::type_error(scope, message);
    scope.throw_exception(exception);
}

/// Like Blink's ExceptionToRejectPromiseScope, this covers both receiver checks
/// and exceptions thrown by the implementation (including argument conversion).
/// It does not wrap successful results, preserving cached Promise identity.
pub fn invoke_promise_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
    callback: MemberCallback<'s>,
) {
    if moli_v8_util::js::is_stopping(scope) {
        return;
    }
    v8::tc_scope!(let scope, scope);
    callback(scope, args, rv);
    // Termination is not a catchable WebIDL exception. Leave it to V8.
    if moli_v8_util::js::propagate_termination(scope) {
        return;
    }
    let Some(exception) = scope.exception() else {
        return;
    };
    scope.reset();
    // The callback's current realm supplies both TypeError and Promise, even
    // when its receiver or caller belongs to a different realm.
    if let Ok(promise) = moli_v8_util::js::pending::new_promise(scope, Err(exception)) {
        rv.set(promise.into());
    }
}
