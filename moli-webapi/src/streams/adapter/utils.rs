use super::*;
pub(in crate::streams) use moli_v8_util::buffer_source_bytes_from_value as value_buffer_source_bytes;
use moli_webapi_declare::WebApiObject;

const DELAYED_PENDING_READ_ENTRY_SLOT: &str = "__moliReadableStreamDelayedEntry";
const DELAYED_PENDING_READ_REASON_SLOT: &str = "__moliReadableStreamDelayedReason";

#[derive(WebApiObject)]
#[webapi(plain)]
struct StreamIteratorResultDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    value: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    done: bool,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct PendingReadPromiseDeclaration<'scope> {
    #[webapi(slot = READABLE_STREAM_PENDING_READ_PROMISE_SLOT)]
    promise: v8::Local<'scope, v8::Promise>,
    #[webapi(slot = READABLE_STREAM_PENDING_READ_RESOLVER_SLOT)]
    resolver: v8::Local<'scope, v8::PromiseResolver>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct DelayedPendingReadRejectDeclaration<'scope> {
    #[webapi(slot = DELAYED_PENDING_READ_ENTRY_SLOT)]
    entry: v8::Local<'scope, v8::Object>,
    #[webapi(slot = DELAYED_PENDING_READ_REASON_SLOT)]
    reason: v8::Local<'scope, v8::Value>,
}

/// Materialize a native callback required to complete a Streams state-machine
/// transition. Building the function does not invoke author JavaScript, and
/// there is no Web Streams recovery semantics for a missing internal callback.
/// Continuing would leave an in-flight operation permanently unsettled, so a
/// live process must fail fast instead of silently returning.
pub fn build_required_stream_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    builder: v8::FunctionBuilder<'s, v8::Function>,
    role: &'static str,
) -> StreamOwnerPublication<v8::Local<'s, v8::Function>> {
    let callback = js::capture(scope, |scope| builder.build(scope));
    publish_required_stream_result(scope, callback, "callback creation", role)
}

/// Result of publishing required V8 machinery for an internal Streams
/// operation into its realm owner.
///
/// V8 returns an empty `MaybeLocal` when execution is terminating: page close,
/// the execution watchdog and `Worker.terminate()` interrupt the publication
/// the same way. That is not an allocation failure. The interrupted turn
/// cannot run a continuation, so its owner abandons every operation still in
/// flight. In particular, a terminated transferred-stream worker must not
/// surface a stream error to its peer.
#[must_use = "Streams publication must distinguish live machinery from realm teardown"]
pub enum StreamOwnerPublication<T> {
    Published(T),
    OwnerTerminating,
    ExceptionPending,
}

impl<T> StreamOwnerPublication<T> {
    /// Consume a publication at a call boundary that has no later local
    /// effects. A live operation continues through its published machinery.
    /// Otherwise the owner unwinds with termination or a pending exception.
    pub(in crate::streams) fn finish_at_owner_boundary(self) {
        match self {
            Self::Published(_) | Self::OwnerTerminating | Self::ExceptionPending => {}
        }
    }
}

/// A required write/cancel can itself call JS (for example a size
/// algorithm). Check its completion before treating a missing promise as a
/// violated invariant or continuing with the next operation.
pub(in crate::streams) fn require_stream_operation_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    role: &'static str,
    operation: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>>,
) -> StreamOwnerPublication<v8::Local<'s, v8::Value>> {
    let result = js::capture(scope, operation);
    publish_required_stream_result(scope, result, "promise creation", role)
}

/// Build and publish both terminal reactions required by an in-flight Streams
/// operation as one transaction. Native `Promise::then2` does not invoke either
/// reaction synchronously. An empty result in a live realm is therefore an
/// internal machinery failure and must fail fast. Terminating execution is an
/// explicit abandonment outcome owned by the interrupted turn rather than by
/// the stream state machine, regardless of whether it interrupts callback
/// creation or the final `then2()` attachment.
pub fn publish_required_stream_promise_reactions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    promise: v8::Local<'s, v8::Promise>,
    on_fulfilled: v8::FunctionBuilder<'s, v8::Function>,
    fulfillment_role: &'static str,
    on_rejected: v8::FunctionBuilder<'s, v8::Function>,
    rejection_role: &'static str,
    role: &'static str,
) -> StreamOwnerPublication<v8::Local<'s, v8::Promise>> {
    let on_fulfilled = match build_required_stream_callback(scope, on_fulfilled, fulfillment_role) {
        StreamOwnerPublication::Published(callback) => callback,
        StreamOwnerPublication::OwnerTerminating => {
            return StreamOwnerPublication::OwnerTerminating;
        }
        StreamOwnerPublication::ExceptionPending => {
            return StreamOwnerPublication::ExceptionPending;
        }
    };
    let on_rejected = match build_required_stream_callback(scope, on_rejected, rejection_role) {
        StreamOwnerPublication::Published(callback) => callback,
        StreamOwnerPublication::OwnerTerminating => {
            return StreamOwnerPublication::OwnerTerminating;
        }
        StreamOwnerPublication::ExceptionPending => {
            return StreamOwnerPublication::ExceptionPending;
        }
    };
    let attached = js::then2(scope, promise, on_fulfilled, on_rejected);
    publish_required_stream_result(scope, attached, "promise reaction attachment", role)
}

pub(super) fn publish_required_stream_result<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    result: JsResult<'s, Option<T>>,
    operation: &'static str,
    role: &'static str,
) -> StreamOwnerPublication<T> {
    match result {
        Ok(value) => publish_required_stream_value(scope, value, operation, role),
        Err(JsFailure::Terminated) => StreamOwnerPublication::OwnerTerminating,
        Err(error) => {
            error.propagate(scope);
            StreamOwnerPublication::ExceptionPending
        }
    }
}

pub(in crate::streams::adapter) fn publish_required_stream_value<T>(
    scope: &mut v8::PinScope<'_, '_>,
    value: Option<T>,
    operation: &'static str,
    role: &'static str,
) -> StreamOwnerPublication<T> {
    match value {
        Some(value) => StreamOwnerPublication::Published(value),
        None if js::is_stopping(scope) => StreamOwnerPublication::OwnerTerminating,
        None => fail_internal_stream_operation(operation, role),
    }
}

#[track_caller]
pub fn require_internal_stream_value<T>(
    value: Option<T>,
    operation: &'static str,
    role: &'static str,
) -> T {
    value.unwrap_or_else(|| fail_internal_stream_operation(operation, role))
}

#[track_caller]
fn fail_internal_stream_operation(operation: &'static str, role: &'static str) -> ! {
    panic!("required internal Streams {operation} for `{role}` must not fail silently")
}

pub(in crate::streams) fn iter_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    done: bool,
) -> v8::Local<'s, v8::Object> {
    StreamIteratorResultDeclaration::new(value, done)
        .bind(scope)
        .expect("stream iterator result declaration should bind")
}

pub(in crate::streams) fn done_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    iter_result(scope, v8::undefined(scope).into(), true)
}

pub(super) fn validate_stream_chunk_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    size: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let size = match js::capture(scope, |scope| size.to_number(scope))? {
        Some(size) => size.value(),
        None => {
            return Err(JsFailure::Exception(v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "The return value of a queuing strategy's size function could not be converted to a number",
                ),
            )));
        }
    };
    if moli_streams::numeric::validate_queue_size(size).is_err() {
        return Err(JsFailure::Exception(v8::Exception::range_error(
            scope,
            v8str(
                scope,
                "The return value of a queuing strategy's size function must be a finite, non-NaN, non-negative number",
            ),
        )));
    }
    Ok(size)
}

pub fn new_pending_read_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Promise>, v8::Local<'s, v8::Object>)> {
    // Internal Streams promises belong to the current realm's intrinsic
    // Promise. Its public constructor can be absent or replaced by author
    // code, including while the realm's exposed interfaces are bootstrapping.
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    let entry = PendingReadPromiseDeclaration::new(promise, resolver)
        .bind(scope)
        .ok()?;
    Some((promise, entry))
}

fn take_pending_read_promise_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = get_private_value(scope, entry, READABLE_STREAM_PENDING_READ_RESOLVER_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    // Claim settlement before resolving a thenable can re-enter author code.
    // A native resolver only ignores subsequent calls after the promise leaves
    // Pending; consuming this slot also preserves the resolving functions'
    // [[AlreadyResolved]] semantics during adoption of a pending promise.
    set_private_value(
        scope,
        entry,
        READABLE_STREAM_PENDING_READ_RESOLVER_SLOT,
        v8::undefined(scope).into(),
    );
    // Only PendingReadPromiseDeclaration publishes this private slot, and it
    // always contains the native resolver returned by PromiseResolver::new.
    Some(unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(resolver) })
}

pub fn resolve_pending_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let Some(resolver) = take_pending_read_promise_resolver(scope, entry) else {
        return;
    };
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
}

pub fn reject_pending_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    let Some(resolver) = take_pending_read_promise_resolver(scope, entry) else {
        return;
    };
    let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
}

pub(in crate::streams::adapter) fn reject_pending_read_after_timeout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) -> bool {
    if get_private_value(scope, entry, READABLE_STREAM_PENDING_READ_RESOLVER_SLOT).is_none() {
        return false;
    }
    let data = DelayedPendingReadRejectDeclaration::new(entry, reason)
        .bind(scope)
        .expect("delayed pending read rejection declaration should bind");
    let Some(callback) = v8::Function::builder(delayed_pending_read_reject_callback)
        .data(data.into())
        .build(scope)
    else {
        return false;
    };
    let global = scope.get_current_context().global(scope);
    let Some(set_timeout) = global
        .get(scope, v8str(scope, "setTimeout").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return false;
    };
    let delay = v8::Number::new(scope, 0.0);
    js::pending::call(
        scope,
        set_timeout,
        global.into(),
        &[callback.into(), delay.into()],
    )
    .is_some()
}

fn delayed_pending_read_reject_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::Object>::try_from(args.data()) else {
        rv.set_undefined();
        return;
    };
    let Some(entry) = get_private_value(scope, data, DELAYED_PENDING_READ_ENTRY_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        rv.set_undefined();
        return;
    };
    let reason = get_private_value(scope, data, DELAYED_PENDING_READ_REASON_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    reject_pending_read(scope, entry, reason);
    rv.set_undefined();
}

pub(in crate::streams) fn suppress_pending_read_unhandled_rejection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
) {
    let Some(promise) = get_private_value(scope, entry, READABLE_STREAM_PENDING_READ_PROMISE_SLOT)
        .and_then(|value| v8::Local::<v8::Promise>::try_from(value).ok())
    else {
        return;
    };
    suppress_promise_unhandled_rejection(scope, promise.into());
}

pub fn suppress_promise_unhandled_rejection<'s>(
    _: &mut v8::PinScope<'s, '_>,
    promise: v8::Local<'s, v8::Value>,
) {
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(promise) else {
        return;
    };
    // Streams algorithms mark their internal promises handled directly. An
    // author can replace catch, its getter, or the Promise species constructor.
    // Looking them up here would add observable script to the native algorithm.
    promise.mark_as_handled();
}

pub(in crate::streams) fn call_named_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    argv: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let value = object.get(scope, v8_string(scope, name)?.into())?;
    let function = v8::Local::<v8::Function>::try_from(value).ok()?;
    js::pending::call(scope, function, object.into(), argv)
}

pub(in crate::streams) fn call_named_method_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    argv: &[v8::Local<'s, v8::Value>],
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let Some(key) = v8_string(scope, name) else {
        return Ok(None);
    };
    let Some(value) = js::get(scope, object, key.into())? else {
        return Ok(None);
    };
    let Ok(function) = v8::Local::<v8::Function>::try_from(value) else {
        return Ok(None);
    };
    js::call(scope, function, object.into(), argv)
}

pub(in crate::streams) fn resolve_callable_property_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
) -> JsResult<'s, Option<v8::Local<'s, v8::Function>>> {
    let Some(key) = v8_string(scope, name) else {
        return Ok(None);
    };
    let Some(value) = js::get(scope, object, key.into())? else {
        return Ok(None);
    };
    if value.is_undefined() {
        return Ok(None);
    }
    let Ok(function) = v8::Local::<v8::Function>::try_from(value) else {
        let message = match name {
            "cancel" => "underlyingSource.cancel must be a function or undefined",
            "pull" => "underlyingSource.pull must be a function or undefined",
            _ => "underlyingSource method must be a function or undefined",
        };
        return Err(JsFailure::Exception(v8::Exception::type_error(
            scope,
            v8str(scope, message),
        )));
    };
    Ok(Some(function))
}

pub use moli_v8_util::set_resolved_promise;

pub(in crate::streams) fn resolved_promise_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
    Some(promise.into())
}

pub fn rejected_promise_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
    Some(promise.into())
}

pub(in crate::streams) fn promise_return_undefined_callback<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_undefined();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_stream_promise_is_intrinsic_before_interface_bootstrap() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        let constructor = global
            .get(scope, v8str(scope, "Promise").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .expect("intrinsic Promise constructor");
        let prototype = constructor
            .get(scope, v8str(scope, "prototype").into())
            .expect("intrinsic Promise prototype");
        assert_eq!(
            global.delete(scope, v8str(scope, "Promise").into()),
            Some(true)
        );

        let (promise, entry) = new_pending_read_promise(scope)
            .expect("a bare realm must allocate Streams promises without a public Promise");
        assert_eq!(promise.state(), v8::PromiseState::Pending);
        assert!(
            promise
                .get_prototype(scope)
                .expect("Streams promise prototype")
                .strict_equals(prototype)
        );
        let value = v8::Object::new(scope);
        resolve_pending_promise(scope, entry, value.into());
        let late_reason = v8str(scope, "too late");
        reject_pending_read(scope, entry, late_reason.into());
        assert_eq!(promise.state(), v8::PromiseState::Fulfilled);
        assert!(promise.result(scope).strict_equals(value.into()));
    }

    #[test]
    fn pending_stream_promise_keeps_first_settlement_during_promise_adoption() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let (promise, entry) = new_pending_read_promise(scope).expect("Streams promise");
        let adopted = v8::PromiseResolver::new(scope).expect("adopted promise resolver");
        let adopted_promise = adopted.get_promise(scope);

        resolve_pending_promise(scope, entry, adopted_promise.into());
        assert_eq!(promise.state(), v8::PromiseState::Pending);
        let late_reason = v8str(scope, "too late");
        reject_pending_read(scope, entry, late_reason.into());
        let undefined = v8::undefined(scope);
        resolve_pending_promise(scope, entry, undefined.into());
        assert_eq!(promise.state(), v8::PromiseState::Pending);

        let value = v8::Object::new(scope);
        assert_eq!(adopted.resolve(scope, value.into()), Some(true));
        scope.perform_microtask_checkpoint();
        assert_eq!(promise.state(), v8::PromiseState::Fulfilled);
        assert!(promise.result(scope).strict_equals(value.into()));
    }

    #[test]
    fn required_internal_stream_value_returns_available_value() {
        assert_eq!(
            require_internal_stream_value(Some(7_u8), "callback creation", "test reaction"),
            7
        );
    }

    #[test]
    #[should_panic(
        expected = "required internal Streams callback creation for `test reaction` must not fail silently"
    )]
    fn required_internal_stream_value_fails_fast_when_missing() {
        require_internal_stream_value::<()>(None, "callback creation", "test reaction");
    }

    fn javascript_function<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        source: &str,
    ) -> v8::Local<'s, v8::Function> {
        let source = v8::String::new(scope, source).unwrap();
        let script = v8::Script::compile(scope, source, None).unwrap();
        v8::Local::<v8::Function>::try_from(moli_v8_util::js::pending::run(scope, script).unwrap())
            .unwrap()
    }

    #[test]
    fn interrupted_internal_read_steps_stop_without_a_machinery_failure() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let step = javascript_function(scope, "(() => { globalThis.ran = true })");
        let request = new_internal_read_request(scope, step, step, step);
        let undefined = v8::undefined(scope).into();
        moli_v8_util::js::install_termination_check(context, |_| true);
        fulfill_read_request(scope, request, undefined, false);
        fulfill_read_request(scope, request, undefined, true);
        error_read_request(scope, request, undefined);
        moli_v8_util::js::install_termination_check(context, |_| false);
        let global = context.global(scope);
        let key = v8str(scope, "ran").into();
        assert!(global.get(scope, key).unwrap().is_undefined());
        fulfill_read_request(scope, request, undefined, false);
        assert!(global.get(scope, key).unwrap().is_true());
    }

    #[test]
    fn terminated_reaction_attachment_is_abandoned() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let promise = v8::PromiseResolver::new(scope)
            .expect("promise resolver")
            .get_promise(scope);
        scope.terminate_execution();

        let publication = publish_required_stream_promise_reactions(
            scope,
            promise,
            v8::Function::builder(promise_return_undefined_callback),
            "test fulfillment",
            v8::Function::builder(promise_return_undefined_callback),
            "test rejection",
            "test reaction",
        );
        assert!(matches!(
            publication,
            StreamOwnerPublication::OwnerTerminating
        ));

        scope.cancel_terminate_execution();
    }

    #[test]
    fn terminated_algorithm_call_is_distinct_from_a_missing_method() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let object = v8::Object::new(scope);
        let pull = javascript_function(scope, "(function pull() { return 1; })");
        object
            .set(scope, v8str(scope, "pull").into(), pull.into())
            .unwrap();
        scope.terminate_execution();

        assert!(
            matches!(
                call_named_method_result(scope, object, "pull", &[]),
                Err(JsFailure::Terminated)
            ),
            "a terminated call reports its algorithm as failed"
        );

        scope.cancel_terminate_execution();
        assert!(matches!(
            call_named_method_result(scope, object, "absent", &[]),
            Ok(None)
        ));
        assert!(
            call_named_method_result(scope, object, "pull", &[])
                .unwrap()
                .is_some()
        );
    }
}
