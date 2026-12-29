use super::*;
use crate::{animation_model::Animation, native_bridge::PageScriptHost};
use moli_animation::{PlaybackNotification, PlaybackNotificationKind};

const ANIMATION_FINISHED_RESOLVER_SLOT: &str = "__moliAnimationFinishedResolver";
const ANIMATION_READY_RESOLVER_SLOT: &str = "__moliAnimationReadyResolver";
const ANIMATION_READY_GENERATION_SLOT: &str = "__moliAnimationReadyGeneration";
const ANIMATION_PROMISE_OWNER_SLOT: &str = "__moliAnimationPromiseOwner";
const ANIMATION_CANCEL_GENERATION_SLOT: &str = "__moliAnimationCancelGeneration";
const ANIMATION_FINISHED_EXPOSED_SLOT: &str = "__moliAnimationFinishedExposed";
const ANIMATION_FINISHED_SETTLED_SLOT: &str = "__moliAnimationFinishedSettled";
const ANIMATION_FINISHED_GENERATION_SLOT: &str = "__moliAnimationFinishedGeneration";
const ANIMATION_FINISH_MICROTASK_SLOT: &str = "__moliAnimationFinishMicrotask";

pub(super) fn settle_finished_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if !promise_execution_is_current(scope, animation) {
        return;
    }
    if private_bool(scope, animation, ANIMATION_FINISHED_SETTLED_SLOT) {
        return;
    }
    set_private_value(
        scope,
        animation,
        ANIMATION_FINISHED_SETTLED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    if let Some(resolver) = resolver(scope, animation, ANIMATION_FINISHED_RESOLVER_SLOT) {
        set_private_value(
            scope,
            resolver.get_promise(scope).into(),
            ANIMATION_PROMISE_OWNER_SLOT,
            v8::undefined(scope).into(),
        );
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, animation.into());
    }
}

pub(super) fn animation_ready_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(instance) = operations::observe_animation_for_script(scope, animation) {
        sync_ready_promise(scope, animation, &instance);
    }
    resolver(scope, animation, ANIMATION_READY_RESOLVER_SLOT)
        .map(|resolver| resolver.get_promise(scope).into())
        .unwrap_or_else(|| v8::undefined(scope).into())
}

pub(super) fn animation_finished_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(instance) = operations::observe_animation_for_script(scope, animation) {
        sync_finished_promise(scope, animation, &instance);
    }
    set_private_value(
        scope,
        animation,
        ANIMATION_FINISHED_EXPOSED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    resolver(scope, animation, ANIMATION_FINISHED_RESOLVER_SLOT)
        .map(|resolver| resolver.get_promise(scope).into())
        .unwrap_or_else(|| v8::undefined(scope).into())
}

/// A synchronous style observation can cancel CSS playback while its event
/// still belongs to a future Document update.
pub(super) fn synchronize_cancellations(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
) {
    for (animation, notification) in runtime.animation_service().pending_cancellations() {
        for object in wrappers::animation_wrappers(scope, &animation) {
            publish_playback_promises(scope, object, &animation, notification, None);
        }
    }
}

fn promise_execution_is_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(realm) = object.get_creation_context(scope) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    else {
        return false;
    };
    let host = unsafe { &*host };
    host.window_execution_context_identity_for_v8_context(scope, realm)
        .is_some_and(|identity| host.window_execution_context_identity_is_current(identity))
}

pub(super) fn clear_finish_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let unset = v8::undefined(scope);
    set_private_value(scope, object, ANIMATION_FINISH_MICROTASK_SLOT, unset.into());
}

pub(super) fn queue_finish_notification<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    if !promise_execution_is_current(scope, object) {
        return false;
    }
    if get_private_object(scope, object, ANIMATION_FINISH_MICROTASK_SLOT).is_some() {
        return true;
    }
    let Some(realm) = object.get_creation_context(scope) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    // Token identity lets finish() supersede this job without consuming a
    // later finish notification enqueued for the same object.
    let token = v8::Array::new_with_elements(scope, &[object.into()]);
    let Some(callback) = v8::Function::builder(finish_notification_microtask)
        .data(token.into())
        .build(scope)
    else {
        return false;
    };
    set_private_value(scope, object, ANIMATION_FINISH_MICROTASK_SLOT, token.into());
    scope.enqueue_microtask(callback);
    true
}

fn finish_notification_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(token) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(object) = token
        .get_index(scope, 0)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    if get_private_value(scope, object, ANIMATION_FINISH_MICROTASK_SLOT) != Some(token.into()) {
        return;
    }
    clear_finish_microtask(scope, object);
    let Some(instance) = animation_bindings::lookup_instance(scope, object) else {
        return;
    };
    let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    else {
        return;
    };
    let runtime = unsafe { &*host };
    crate::native_bridge::animation::service::refresh_animation_timeline(runtime, &instance);
    let now = runtime.animation_time();
    let ready = {
        let mut instance = instance.borrow_mut();
        let playback = &mut instance.playback;
        // A zero-length effect can finish before the next animation tick.
        (playback.finish_notification_is_pending(now) && playback.commit_pending(now))
            .then(|| playback.notification(PlaybackNotificationKind::Ready))
    };
    if let Some(ready) = ready {
        runtime.invalidate_sampled_animations(instance.borrow().target());
        PlaybackNotificationPublication::prepare(scope, instance.clone(), ready)
            .publish(scope, runtime);
    }
    commit_finish_notification(scope, Some(runtime), Some(object), &instance);
}

pub(super) fn commit_finish_notification<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: Option<&PageScriptHost>,
    object: Option<v8::Local<'s, v8::Object>>,
    instance: &Animation,
) {
    let now = runtime.map_or_else(
        || operations::animation_time(scope),
        PageScriptHost::animation_time,
    );
    if !instance
        .borrow_mut()
        .playback
        .commit_finish_notification(now)
    {
        return;
    }
    if let Some(runtime) = runtime {
        crate::native_bridge::animation::events::queue_animation_finish_event(
            runtime, instance, now,
        );
    }
    let mut wrappers = wrappers::animation_wrappers(scope, instance);
    if let Some(object) = object
        && !wrappers.contains(&object)
    {
        wrappers.push(object);
    }
    for object in wrappers {
        let Some(realm) = object.get_creation_context(scope) else {
            continue;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        sync_finished_promise(scope, object, instance);
        settle_finished_promise(scope, object);
    }
}

pub(crate) struct PlaybackNotificationPublication<'s> {
    animation: Animation,
    notification: PlaybackNotification,
    ready_resolvers: Vec<(
        v8::Local<'s, v8::Object>,
        v8::Local<'s, v8::PromiseResolver>,
    )>,
}

impl<'s> PlaybackNotificationPublication<'s> {
    pub(crate) fn prepare(
        scope: &mut v8::PinScope<'s, '_>,
        animation: Animation,
        notification: PlaybackNotification,
    ) -> Self {
        let mut ready_resolvers = Vec::new();
        if let Some(generation) = notification.committed_ready_generation() {
            // Read only private slots here. Resolving any of these promises
            // can synchronously cancel or start a new operation on an animation.
            for object in wrappers::animation_wrappers(scope, &animation) {
                let Some(realm) = object.get_creation_context(scope) else {
                    continue;
                };
                let scope = &mut v8::ContextScope::new(scope, realm);
                if ready_promise_generation(scope, object) == Some(generation)
                    && let Some(resolver) = resolver(scope, object, ANIMATION_READY_RESOLVER_SLOT)
                {
                    ready_resolvers.push((object, resolver));
                }
            }
        }
        Self {
            animation,
            notification,
            ready_resolvers,
        }
    }

    pub(crate) fn publish(self, scope: &mut v8::PinScope<'s, '_>, runtime: &PageScriptHost) {
        let Self {
            animation,
            notification,
            ready_resolvers,
        } = self;
        let now = runtime.animation_time();
        let wrappers = wrappers::animation_wrappers(scope, &animation);
        if notification.kind == PlaybackNotificationKind::Finish {
            if animation.borrow().playback.accepts(notification)
                && animation
                    .borrow()
                    .playback
                    .finish_notification_is_pending(now)
                && !wrappers
                    .into_iter()
                    .any(|object| queue_finish_notification(scope, object))
            {
                commit_finish_notification(scope, Some(runtime), None, &animation);
            }
            return;
        }
        for object in wrappers {
            let ready = ready_resolvers
                .iter()
                .find_map(|&(wrapper, resolver)| (wrapper == object).then_some(resolver));
            if (ready.is_some() || animation.borrow().playback.accepts(notification))
                && wrappers::can_release_wrapper(&animation, now)
            {
                wrapper_roots::release(scope, object);
            }
            publish_playback_promises(scope, object, &animation, notification, ready);
        }
    }
}

fn publish_playback_promises<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    notification: PlaybackNotification,
    ready: Option<v8::Local<'s, v8::PromiseResolver>>,
) {
    if !promise_execution_is_current(scope, object) {
        return;
    }
    let Some(realm) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    sync_finished_promise(scope, object, instance);
    if let Some(resolver) = ready {
        // A canceled or replayed animation may now expose a different ready
        // promise. Resolve the one whose native operation already committed.
        resolve_ready_promise(scope, object, resolver);
        return;
    }
    let current = instance.borrow().playback.accepts(notification);
    if current && let Some(outcome) = notification.promise_update() {
        apply_promise_update(scope, object, instance, outcome);
    }
}

// A queued finish event belongs to its original batch, but its promise
// settlement must never target a later finished promise on the same wrapper.
pub(super) fn sync_finished_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
) {
    let generation = instance.borrow().playback.finished_generation();
    let previous = get_private_value(scope, object, ANIMATION_FINISHED_GENERATION_SLOT)
        .and_then(|v| v8::Local::<v8::BigInt>::try_from(v).ok())
        .map_or(0, |v| v.u64_value().0);
    if previous != generation {
        if private_bool(scope, object, ANIMATION_FINISHED_SETTLED_SLOT) {
            renew_finished_promise(scope, object);
        }
        let value = v8::BigInt::new_from_u64(scope, generation);
        set_private_value(
            scope,
            object,
            ANIMATION_FINISHED_GENERATION_SLOT,
            value.into(),
        );
    }
}

fn private_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> bool {
    get_private_value(scope, object, slot).is_some_and(|v| v.boolean_value(scope))
}

pub(super) fn renew_finished_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let Some(realm) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let resolver = v8::PromiseResolver::new(scope).expect("Animation finished resolver");
    let promise = resolver.get_promise(scope);
    let unset = v8::Boolean::new(scope, false);
    set_private_value(
        scope,
        object,
        ANIMATION_FINISHED_RESOLVER_SLOT,
        resolver.into(),
    );
    set_private_value(
        scope,
        promise.into(),
        ANIMATION_PROMISE_OWNER_SLOT,
        object.into(),
    );
    set_private_value(scope, object, ANIMATION_FINISHED_EXPOSED_SLOT, unset.into());
    set_private_value(scope, object, ANIMATION_FINISHED_SETTLED_SLOT, unset.into());
}

fn resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let value = get_private_value(scope, object, slot)?;
    // SAFETY: only PromiseResolver::new populates these inaccessible private
    // slots. They never accept a script-supplied value.
    Some(unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(value) })
}

fn resolve_ready<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) {
    if let Some(resolver) = resolver(scope, object, ANIMATION_READY_RESOLVER_SLOT) {
        resolve_ready_promise(scope, object, resolver);
    }
}

fn resolve_ready_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) {
    set_private_value(
        scope,
        resolver.get_promise(scope).into(),
        ANIMATION_PROMISE_OWNER_SLOT,
        v8::undefined(scope).into(),
    );
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, object.into());
}

fn apply_promise_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    outcome: moli_animation::CommandOutcome,
) {
    if let Some(generation) = outcome.cancellation {
        let previous = get_private_value(scope, object, ANIMATION_CANCEL_GENERATION_SLOT)
            .and_then(|v| v8::Local::<v8::BigInt>::try_from(v).ok())
            .map(|v| v.u64_value().0);
        if previous == Some(generation) {
            return;
        }
        let value = v8::BigInt::new_from_u64(scope, generation);
        set_private_value(
            scope,
            object,
            ANIMATION_CANCEL_GENERATION_SLOT,
            value.into(),
        );
    }
    if get_private_value(scope, object, ANIMATION_READY_GENERATION_SLOT).is_some()
        && !sync_ready_promise(scope, object, instance)
        && outcome.ready == moli_animation::ReadyPromiseUpdate::Resolve
    {
        resolve_ready(scope, object);
    }
    if outcome.finished == moli_animation::FinishedPromiseUpdate::RejectAndRenew {
        cancel_finished_promise(scope, object);
    }
}

/// Style reconciliation can start or cancel a pending operation without a
/// V8 scope. Each wrapper materializes the native ready generation on access
/// or when an already exposed promise needs to be settled.
fn sync_ready_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
) -> bool {
    let (generation, rejected, pending) = {
        let instance = instance.borrow();
        let playback = &instance.playback;
        (
            playback.ready_generation(),
            playback.rejected_ready_generation(),
            playback.is_pending(),
        )
    };
    let previous = ready_promise_generation(scope, object);
    if previous == Some(generation) {
        return false;
    }
    let can_settle = promise_execution_is_current(scope, object);
    let Some(realm) = object.get_creation_context(scope) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if can_settle
        && rejected.is_some_and(|generation| previous == Some(generation))
        && let Some(resolver) = resolver(scope, object, ANIMATION_READY_RESOLVER_SLOT)
    {
        let promise = resolver.get_promise(scope);
        let unset = v8::undefined(scope);
        set_private_value(
            scope,
            promise.into(),
            ANIMATION_PROMISE_OWNER_SLOT,
            unset.into(),
        );
        let error = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "Animation canceled",
            "AbortError",
        );
        promise.mark_as_handled();
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
    let resolver = v8::PromiseResolver::new(scope).expect("Animation ready resolver");
    let promise = resolver.get_promise(scope);
    let generation = v8::BigInt::new_from_u64(scope, generation);
    set_private_value(
        scope,
        object,
        ANIMATION_READY_GENERATION_SLOT,
        generation.into(),
    );
    set_private_value(
        scope,
        object,
        ANIMATION_READY_RESOLVER_SLOT,
        resolver.into(),
    );
    set_private_value(
        scope,
        promise.into(),
        ANIMATION_PROMISE_OWNER_SLOT,
        object.into(),
    );
    if !pending && can_settle {
        resolve_ready(scope, object);
    }
    true
}

fn ready_promise_generation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    get_private_value(scope, object, ANIMATION_READY_GENERATION_SLOT)
        .and_then(|v| v8::Local::<v8::BigInt>::try_from(v).ok())
        .map(|v| v.u64_value().0)
}

fn cancel_finished_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    if let Some(resolver) = resolver(scope, object, ANIMATION_FINISHED_RESOLVER_SLOT) {
        set_private_value(
            scope,
            resolver.get_promise(scope).into(),
            ANIMATION_PROMISE_OWNER_SLOT,
            v8::undefined(scope).into(),
        );
        if private_bool(scope, object, ANIMATION_FINISHED_EXPOSED_SLOT) {
            let error = crate::context_bootstrap::new_dom_exception_value(
                scope,
                "The animation was canceled",
                "AbortError",
            );
            resolver.get_promise(scope).mark_as_handled();
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
    renew_finished_promise(scope, object);
}

pub(super) fn publish_command_outcome<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    outcome: moli_animation::CommandOutcome,
) {
    let settles_promise = matches!(
        outcome.ready,
        moli_animation::ReadyPromiseUpdate::Resolve | moli_animation::ReadyPromiseUpdate::Reject
    ) || outcome.finished != moli_animation::FinishedPromiseUpdate::Unchanged;
    let mut wrappers = wrappers::animation_wrappers(scope, instance);
    if !wrappers.contains(&object) {
        wrappers.push(object);
    }
    for object in wrappers {
        if !settles_promise || promise_execution_is_current(scope, object) {
            let Some(realm) = object.get_creation_context(scope) else {
                continue;
            };
            apply_promise_update(
                &mut v8::ContextScope::new(scope, realm),
                object,
                instance,
                outcome,
            );
        }
    }
}
