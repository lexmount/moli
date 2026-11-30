use super::*;
use crate::{
    animation_bindings,
    animation_model::{
        Animation, AnimationInstance, AnimationKind, Effect, PlaybackEvent, PlaybackEventKind,
    },
    common_runtime::CommonRuntimeState,
    native_bridge::PageScriptHost,
};
use std::time::Instant;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSAnimation)]
struct CssAnimationWrapper {}
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSTransition)]
struct CssTransitionWrapper {}
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DocumentTimeline)]
struct DocumentTimelineWrapper<'s> {
    #[webapi(slot = TIMELINE_DOCUMENT_SLOT)]
    document: v8::Local<'s, v8::Object>,
    #[webapi(slot = TIMELINE_ORIGIN_SLOT)]
    origin: f64,
}

pub(super) fn animation_time(scope: &mut v8::PinScope<'_, '_>) -> Instant {
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        unsafe { &*host }.animation_time()
    } else {
        Instant::now()
    }
}

pub(super) fn instance_for_css_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Animation> {
    let instance = animation_bindings::instance(scope, object)?;
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        crate::native_bridge::element::synchronize_css_animation_style(
            unsafe { &*host },
            &instance,
        );
    }
    Some(instance)
}

pub(super) fn synchronize_effect_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
) {
    let animation = effect.borrow().animation();
    if animation.is_some()
        && let Some(wrapper) = get_private_object(scope, object, KEYFRAME_EFFECT_ANIMATION_SLOT)
    {
        let _ = instance_for_css_read(scope, wrapper);
    }
}

pub(super) fn current_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (_, crate::common_runtime::RuntimeExecutionContext::Window(host)) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)?
    else {
        return None;
    };
    let runtime = unsafe { &*host };
    let target = runtime.current_window_document_task_target(scope)?;
    let document = match target.dispatch_scope() {
        crate::native_bridge::OwnerDispatchScope::Top => runtime.document_handle(),
        crate::native_bridge::OwnerDispatchScope::Child(frame) => {
            runtime.child_browsing_context_document_handle(frame)?
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(id) => {
            runtime.lightweight_popup_document_handle(id)?
        }
    };
    crate::host::event_target_value(
        scope,
        host,
        crate::document_runtime::EventTargetHandle::Node(document),
    )
    .ok()
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(super) fn effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)
}

pub(super) fn script_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Value>,
) {
    let mut state =
        AnimationInstance::new(AnimationKind::Script, String::new(), animation_time(scope));
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        state.execution_owner = unsafe { &*host }.current_window_document_task_target(scope);
    }
    let instance = state.shared();
    animation_bindings::bind_animation(scope, animation, instance.clone());
    set_effect_association(
        scope,
        animation,
        &instance,
        v8::Local::<v8::Object>::try_from(effect).ok(),
    );
}

fn register_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    synchronous_finish: bool,
) -> Option<*mut PageScriptHost> {
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let effect_target = effect_target(scope, object);
    let registry_target = effect_target.or_else(|| current_document(scope))?;
    let (runtime_ptr, handle) = node_runtime_and_handle_from_object(scope, registry_target).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    let target = effect_target.map(|_| handle);
    let (old, id, needs_service) = {
        let mut state = instance.borrow_mut();
        let old = std::mem::replace(&mut state.registered_target, target);
        if let Some(effect) = state.playback.effect() {
            effect.borrow_mut().target = target;
        }
        if state.execution_owner.is_none()
            && let Some(dispatch) = runtime.owner_dispatch_scope_for_node(handle)
        {
            state.execution_owner =
                runtime.current_window_document_task_target_for_dispatch_scope(dispatch);
        }
        (
            old,
            state.playback.id(),
            old != target || state.service_owner.is_none(),
        )
    };
    if let Some(old) = old
        && Some(old) != target
    {
        runtime
            .animation_transition_state()
            .remove_script_reference(old, id);
    }
    if let Some(target) = target {
        runtime
            .animation_transition_state()
            .index_effect(target, instance);
    }
    if needs_service {
        crate::native_bridge::element::rehome_animation_service(runtime, instance);
    }
    crate::native_bridge::element::queue_animation_instance_sample(runtime, instance);
    let owner = instance.borrow().service_owner;
    if let Some(owner) = owner {
        runtime
            .animation_transition_state()
            .document_mut(owner.owner())
            .activate(instance);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
    element_registry::unregister(scope, object);
    element_registry::register_for_target(scope, object, registry_target);
    runtime.invalidate_animation_layout();
    sync_finished_promise(scope, object, instance);
    let now = runtime.animation_time();
    if synchronous_finish {
        clear_finish_microtask(scope, object);
    } else if instance
        .borrow()
        .playback
        .finish_notification_is_pending(now)
    {
        queue_finish_notification(scope, object);
    }
    Some(runtime_ptr)
}

pub(super) fn timeline_for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (host_ptr, handle) = node_runtime_and_handle_from_object(scope, element).ok()?;
    let document_handle = unsafe { &*host_ptr }
        .dom_host()
        .owner_document_handle(handle)?;
    let document = unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .wrap_handle_for_receiver(scope, host_ptr, element, document_handle)?;
    timeline_for_document(scope, document)
}

pub(super) fn timeline_for_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    const SLOT: &str = "__moliDocumentTimeline";
    if let Some(timeline) = get_private_object(scope, document, SLOT) {
        return Some(timeline);
    }
    let context = document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let fallback = CommonRuntimeState::from_context(context)?.animations.origin;
    let origin = node_runtime_and_handle_from_object(scope, document)
        .ok()
        .and_then(|(runtime, handle)| {
            let runtime = unsafe { &*runtime };
            runtime.document_animation_origin(handle)
        })
        .unwrap_or(fallback);
    let timeline = DocumentTimelineWrapper::new(document, origin_offset(origin, fallback))
        .bind(scope)
        .ok()?;
    set_private_value(scope, document, SLOT, timeline.into());
    Some(timeline)
}

fn origin_offset(origin: Instant, base: Instant) -> f64 {
    if origin >= base {
        origin.duration_since(base).as_secs_f64()
    } else {
        -base.duration_since(origin).as_secs_f64()
    }
}
fn object_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<Instant> {
    let base = object
        .get_creation_context(scope)
        .and_then(CommonRuntimeState::from_context)?
        .animations
        .origin;
    let offset = get_private_value(scope, object, slot)
        .and_then(|v| v8::Local::<v8::Number>::try_from(v).ok())
        .map_or(0.0, |v| v.value());
    let duration = std::time::Duration::try_from_secs_f64(offset.abs()).ok()?;
    if offset < 0.0 {
        base.checked_sub(duration)
    } else {
        base.checked_add(duration)
    }
}
pub(super) fn timeline_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<Instant> {
    object_origin(scope, timeline, TIMELINE_ORIGIN_SLOT)
}
pub(super) fn animation_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<Instant> {
    let instance = instance_for_css_read(scope, animation)?;
    let instance = instance.borrow();
    if instance.uses_css_timeline_binding() {
        return instance.timeline_origin;
    }
    instance.timeline_origin.or_else(|| {
        animation
            .get_creation_context(scope)
            .and_then(CommonRuntimeState::from_context)
            .map(|common| common.animations.origin)
    })
}
pub(super) fn timeline_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    let document = get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)?;
    node_runtime_and_handle_from_object(scope, document)
        .ok()
        .map(|(_, handle)| handle)
}

pub(super) fn timeline_is_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)
        .and_then(|document| node_runtime_and_handle_from_object(scope, document).ok())
        .is_some_and(|(runtime, handle)| unsafe { &*runtime }.document_is_fully_active(handle))
}

pub(super) fn default_timeline<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    current_document(scope)
        .and_then(|document| timeline_for_document(scope, document))
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

pub(super) fn css_animation_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let instance = instance_for_css_read(scope, animation)?;
    let document = {
        let instance = instance.borrow();
        instance
            .uses_css_timeline_binding()
            .then_some(instance.timeline_document)?
    };
    let (_, crate::common_runtime::RuntimeExecutionContext::Window(host)) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)?
    else {
        return None;
    };
    Some(document_timeline_value(scope, host, document))
}

fn document_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: *mut crate::native_bridge::PageScriptHost,
    document: Option<crate::document_runtime::DomHandle>,
) -> v8::Local<'s, v8::Value> {
    document
        .and_then(|document| {
            let value = crate::host::event_target_value(
                scope,
                host,
                crate::document_runtime::EventTargetHandle::Node(document),
            )
            .ok()?;
            let document = v8::Local::<v8::Object>::try_from(value).ok()?;
            timeline_for_document(scope, document)
        })
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

pub(super) fn wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    instance: &Animation,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = target.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let common = CommonRuntimeState::from_scope(scope)?;
    if let Some(object) = common.animations.wrapper(scope, instance) {
        return Some(object);
    }
    let object = match instance.borrow().kind {
        AnimationKind::CssAnimation => CssAnimationWrapper::new().bind(scope).ok()?,
        AnimationKind::CssTransition => CssTransitionWrapper::new().bind(scope).ok()?,
        AnimationKind::Script => return None,
    };
    let effect = instance.borrow().playback.effect().cloned()?;
    let effect_object = KeyframeEffectObjectDeclaration::new(target.into())
        .bind(scope)
        .ok()?;
    animation_bindings::bind_effect(scope, effect_object, effect);
    let document = {
        let state = instance.borrow();
        // CSS animation timelines are read from the native association. The
        // wrapper slot holds only JS-selected timelines or the transition's
        // fixed document timeline.
        (!state.uses_css_timeline_binding())
            .then_some(state.timeline_document)
            .flatten()
    };
    let timeline = node_runtime_and_handle_from_object(scope, target)
        .ok()
        .map(|(host, _)| document_timeline_value(scope, host, document))
        .unwrap_or_else(|| v8::null(scope).into());
    initialize_animation_object(scope, object, timeline);
    animation_bindings::bind_animation(scope, object, instance.clone());
    set_effect_wrapper(scope, object, Some(effect_object));
    element_registry::register(scope, object);
    sync_finished_promise(scope, object, instance);
    let finished = {
        let state = instance.borrow();
        state.playback.finish_notification_committed()
            && state.playback.play_state(animation_time(scope)) == "finished"
    };
    if finished {
        settle_finished_promise(scope, object);
    }
    Some(object)
}

pub(super) fn promise_execution_is_current<'s>(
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

fn clear_finish_microtask<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) {
    let unset = v8::undefined(scope);
    set_private_value(scope, object, ANIMATION_FINISH_MICROTASK_SLOT, unset.into());
}

fn queue_finish_notification<'s>(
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
    let Some(instance) = animation_bindings::instance(scope, object) else {
        return;
    };
    let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    else {
        return;
    };
    let _ = commit_finish_notification(scope, Some(unsafe { &*host }), Some(object), &instance);
}

fn commit_finish_notification<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: Option<&PageScriptHost>,
    object: Option<v8::Local<'s, v8::Object>>,
    instance: &Animation,
) -> Option<PlaybackEvent> {
    let now = runtime.map_or_else(|| animation_time(scope), PageScriptHost::animation_time);
    if !instance
        .borrow_mut()
        .playback
        .commit_finish_notification(now)
    {
        return None;
    }
    let event = PlaybackEvent::capture(instance.clone(), PlaybackEventKind::Finish, now);
    let undispatched = if let Some(runtime) = runtime {
        crate::native_bridge::element::queue_animation_finish_event(runtime, event);
        None
    } else {
        Some(event)
    };
    if let Some(object) = object {
        sync_finished_promise(scope, object, instance);
        settle_finished_promise(scope, object);
    }
    undispatched
}

pub(crate) fn publish_animation_playback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    instance: &Animation,
    notification: moli_animation::PlaybackNotification,
) -> Option<PlaybackEvent> {
    use moli_animation::PlaybackNotificationKind;
    let now = runtime.animation_time();
    let current = instance.borrow().playback.accepts(notification);
    let object = CommonRuntimeState::from_scope(scope)
        .and_then(|common| common.animations.wrapper(scope, instance));
    if notification.kind == PlaybackNotificationKind::Finish {
        if current
            && instance
                .borrow()
                .playback
                .finish_notification_is_pending(now)
            && !object.is_some_and(|object| queue_finish_notification(scope, object))
        {
            // A native-only completion can be delivered by this batch. Its
            // snapshot does not need another rendering opportunity.
            return commit_finish_notification(scope, None, None, instance);
        }
        return None;
    }
    let object = object?;
    if current
        && !instance.borrow().playback.is_relevant(now)
        && !instance
            .borrow()
            .playback
            .finish_notification_is_pending(now)
    {
        element_registry::unregister(scope, object);
    }
    if !promise_execution_is_current(scope, object) {
        return None;
    }
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    sync_finished_promise(scope, object, instance);
    if current && let Some(outcome) = notification.promise_update() {
        apply_promise_update(scope, object, instance, outcome);
    }
    None
}

pub(crate) fn dispatch_animation_playback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    playback: &PlaybackEvent,
) {
    let Some(object) = CommonRuntimeState::from_scope(scope)
        .and_then(|common| common.animations.wrapper(scope, &playback.animation))
    else {
        return;
    };
    if object
        .get_creation_context(scope)
        .and_then(CommonRuntimeState::from_context)
        .is_none()
    {
        return;
    }
    let kind = match playback.kind {
        PlaybackEventKind::Finish => "finish",
        PlaybackEventKind::Cancel => "cancel",
    };
    // The rendering task's live Document owns the event. Listener realm
    // eligibility is checked by the shared EventTarget dispatcher.
    if let Ok(event) = crate::host::create_animation_playback_event(
        scope,
        kind,
        object.into(),
        playback.current_time,
        playback.timeline_time,
    ) {
        crate::context_bootstrap::dispatch_simple_event_target_event(scope, object, kind, event);
    }
    if kind == "finish" {
        let now = animation_time(scope);
        let state = playback.animation.borrow();
        if !state.playback.is_relevant(now) && !state.playback.finish_notification_is_pending(now) {
            element_registry::unregister(scope, object);
        }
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

pub(super) fn private_bool<'s>(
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
    set_private_value(scope, object, ANIMATION_FINISHED_SLOT, promise.into());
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

pub(super) fn resolver<'s>(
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
        set_private_value(
            scope,
            resolver.get_promise(scope).into(),
            ANIMATION_PROMISE_OWNER_SLOT,
            v8::undefined(scope).into(),
        );
        let _ = resolver.resolve(scope, object.into());
    }
}

pub(super) fn apply_command<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    command: moli_animation::AnimationCommand,
    error_message: &'static str,
) -> bool {
    let result = instance
        .borrow_mut()
        .command(command, animation_time(scope));
    let Ok(outcome) = result else {
        let error = crate::context_bootstrap::new_dom_exception_value(
            scope,
            error_message,
            "InvalidStateError",
        );
        scope.throw_exception(error);
        return false;
    };
    let synchronous_finish = outcome.finished == moli_animation::FinishedPromiseUpdate::Resolve;
    let runtime = register_instance(scope, object, instance, synchronous_finish);
    let settles_promise = matches!(
        outcome.ready,
        moli_animation::ReadyPromiseUpdate::Resolve | moli_animation::ReadyPromiseUpdate::Reject
    ) || outcome.finished != moli_animation::FinishedPromiseUpdate::Unchanged;
    if !settles_promise || promise_execution_is_current(scope, object) {
        apply_promise_update(scope, object, instance, outcome);
    }
    if synchronous_finish {
        let _ = commit_finish_notification(
            scope,
            runtime.map(|ptr| unsafe { &*ptr }),
            Some(object),
            instance,
        );
    }
    true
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
pub(super) fn sync_ready_promise<'s>(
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
    let previous = get_private_value(scope, object, ANIMATION_READY_GENERATION_SLOT)
        .and_then(|v| v8::Local::<v8::BigInt>::try_from(v).ok())
        .map(|v| v.u64_value().0);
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
        let _ = resolver.reject(scope, error);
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
    set_private_value(scope, object, ANIMATION_READY_SLOT, promise.into());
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

pub(super) fn cancel_finished_promise<'s>(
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
            let _ = resolver.reject(scope, error);
        }
    }
    renew_finished_promise(scope, object);
}

pub(super) fn validate_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    if value.is_null_or_undefined() {
        return true;
    }
    if v8::Local::<v8::Object>::try_from(value)
        .ok()
        .is_some_and(|o| {
            web_api_interfaces::KeyframeEffect::is_instance(scope, o)
                && animation_bindings::effect(scope, o).is_some()
        })
    {
        return true;
    }
    throw_type_error(scope, "Animation.effect must be a KeyframeEffect or null");
    false
}
pub(super) fn validate_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    if value.is_null_or_undefined() {
        return true;
    }
    if v8::Local::<v8::Object>::try_from(value)
        .ok()
        .is_some_and(|o| web_api_interfaces::AnimationTimeline::is_instance(scope, o))
    {
        return true;
    }
    throw_type_error(
        scope,
        "Animation.timeline must be an AnimationTimeline or null",
    );
    false
}
pub(super) fn validate_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    if value.is_null_or_undefined() {
        return true;
    }
    if v8::Local::<v8::Object>::try_from(value)
        .ok()
        .is_some_and(|o| web_api_interfaces::Element::is_instance(scope, o))
    {
        return true;
    }
    throw_type_error(scope, "KeyframeEffect.target must be an Element or null");
    false
}

/// Keep the two wrappers alive together while either is reachable. These
/// edges belong to V8 so an unreachable animation/effect pair is collectible.
fn set_effect_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: Option<v8::Local<'s, v8::Object>>,
) {
    let null = v8::null(scope);
    if let Some(previous) = get_private_object(scope, object, ANIMATION_EFFECT_SLOT) {
        set_private_value(scope, previous, KEYFRAME_EFFECT_ANIMATION_SLOT, null.into());
    }
    set_private_value(
        scope,
        object,
        ANIMATION_EFFECT_SLOT,
        effect.map_or(null.into(), Into::into),
    );
    if let Some(effect) = effect {
        set_private_value(scope, effect, KEYFRAME_EFFECT_ANIMATION_SLOT, object.into());
    }
}

fn set_effect_association<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    animation: &Animation,
    effect_object: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let (effect, previous_wrapper) = if let Some(object) = effect_object {
        let Some(effect) = animation_bindings::effect(scope, object) else {
            return false;
        };
        let previous_wrapper = get_private_object(scope, object, KEYFRAME_EFFECT_ANIMATION_SLOT);
        (Some(effect), previous_wrapper)
    } else {
        (None, None)
    };
    if animation
        .borrow()
        .playback
        .effect()
        .map(std::rc::Rc::as_ptr)
        == effect.as_ref().map(std::rc::Rc::as_ptr)
    {
        return false;
    }
    let previous = AnimationInstance::set_effect(animation, effect, animation_time(scope));
    if let Some(wrapper) = previous_wrapper {
        set_effect_wrapper(scope, wrapper, None);
    }
    set_effect_wrapper(scope, object, effect_object);
    if let (Some(wrapper), Some(previous)) = (previous_wrapper, previous) {
        let _ = register_instance(scope, wrapper, &previous, false);
    }
    true
}

pub(super) fn replace_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if let Some(instance) = animation_bindings::instance(scope, object)
        && set_effect_association(
            scope,
            object,
            &instance,
            v8::Local::<v8::Object>::try_from(value).ok(),
        )
    {
        let _ = register_instance(scope, object, &instance, false);
    }
}

pub(super) fn register_effect_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
) {
    let owner = effect.borrow().animation();
    if let Some(owner) = owner
        && let Some(object) = get_private_object(scope, object, KEYFRAME_EFFECT_ANIMATION_SLOT)
    {
        let _ = register_instance(scope, object, &owner, false);
    }
}
