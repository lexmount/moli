use super::*;
use crate::{
    animation_bindings,
    animation_model::{
        Animation, AnimationInstance, AnimationKind, Effect, PlaybackEvent, PlaybackEventKind,
    },
    common_runtime::CommonRuntimeState,
    context_bootstrap::shared_event_targets,
    native_bridge::PageScriptHost,
    util::new_null_prototype_object,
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
        let runtime = unsafe { &*host };
        crate::native_bridge::element::synchronize_css_animation_style(runtime, &instance);
        synchronize_cancellations(scope, runtime);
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
    let target = animation_bindings::instance(scope, animation)?
        .borrow()
        .target()?;
    let realm = animation.get_creation_context(scope)?;
    node_wrapper(&mut v8::ContextScope::new(scope, realm), target)
}

fn node_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: crate::document_runtime::DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let (_, crate::common_runtime::RuntimeExecutionContext::Window(host)) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)?
    else {
        return None;
    };
    let value = crate::host::event_target_value(
        scope,
        host,
        crate::document_runtime::EventTargetHandle::Node(handle),
    )
    .ok()?;
    v8::Local::<v8::Object>::try_from(value).ok()
}

pub(super) fn effect_target_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let target = effect
        .borrow()
        .target
        .and_then(|target| node_wrapper(scope, target));
    let value = target.map_or_else(|| v8::null(scope).into(), Into::into);
    set_private_value(scope, object, KEYFRAME_EFFECT_TARGET_SLOT, value);
    target
}

pub(super) fn animation_effect_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let instance = animation_bindings::instance(scope, object)?;
    let effect = instance.borrow().playback.effect().cloned();
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let wrapper = effect.and_then(|effect| {
        let common = CommonRuntimeState::from_scope(scope)?;
        if let Some(wrapper) = common.animations.effect_wrapper(scope, &effect) {
            return Some(wrapper);
        }
        let target = effect
            .borrow()
            .target
            .and_then(|target| node_wrapper(scope, target));
        let value = target.map_or_else(|| v8::null(scope).into(), Into::into);
        let wrapper = KeyframeEffectObjectDeclaration::new(value)
            .bind(scope)
            .ok()?;
        animation_bindings::bind_effect(scope, wrapper, effect);
        Some(wrapper)
    });
    set_effect_wrapper(scope, object, wrapper);
    wrapper
}

pub(super) fn script_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Value>,
) {
    let mut state = AnimationInstance::script(animation_time(scope));
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        state.execution_owner = unsafe { &*host }.current_window_document_task_target(scope);
    }
    let instance = state.shared();
    bind_animation_wrapper(scope, animation, &instance);
    set_effect_association(
        scope,
        animation,
        &instance,
        v8::Local::<v8::Object>::try_from(effect).ok(),
    );
}

/// A synchronous style observation can cancel CSS playback while its event
/// still belongs to a future Document update.
pub(super) fn synchronize_cancellations(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
) {
    for (animation, notification) in runtime.animation_transition_state().pending_cancellations() {
        for object in animation_wrappers(scope, &animation) {
            publish_playback_promises(scope, object, &animation, notification);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AnimationChange {
    Playback,
    Association,
    Finish,
}

fn commit_animation_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    change: AnimationChange,
) -> Option<*mut PageScriptHost> {
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let target = effect_target(scope, object).or_else(|| current_document(scope))?;
    let (runtime_ptr, handle) = node_runtime_and_handle_from_object(scope, target).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    crate::native_bridge::element::commit_animation_update(
        runtime,
        instance,
        handle,
        change == AnimationChange::Association,
    );
    // An idle wrapper needs no new root. A wrapper that was already kept
    // alive can still have cancellation or finish events to deliver.
    let non_idle = !instance.borrow().playback.is_idle();
    if non_idle || element_registry::is_registered(scope, object) {
        element_registry::register_for_target(scope, object, target);
    }
    if change == AnimationChange::Association {
        for wrapper in animation_wrappers(scope, instance) {
            if wrapper == object {
                continue;
            }
            let Some(realm) = wrapper.get_creation_context(scope) else {
                continue;
            };
            let scope = &mut v8::ContextScope::new(scope, realm);
            if (non_idle || element_registry::is_registered(scope, wrapper))
                && let Some(target) =
                    effect_target(scope, wrapper).or_else(|| current_document(scope))
            {
                element_registry::register_for_target(scope, wrapper, target);
            }
        }
    }
    sync_finished_promise(scope, object, instance);
    if change == AnimationChange::Finish {
        clear_finish_microtask(scope, object);
    } else if instance
        .borrow()
        .playback
        .finish_notification_is_pending(runtime.animation_time())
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

pub(super) fn animation_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let instance = instance_for_css_read(scope, animation)?;
    let realm = animation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let (document, origin, css_controlled) = {
        let instance = instance.borrow();
        (
            instance.timeline_document,
            instance.timeline_origin,
            instance.uses_css_timeline_binding(),
        )
    };
    if !css_controlled
        && let Some(timeline) = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)
        && timeline_document(scope, timeline) == document
        && timeline_origin(scope, timeline) == origin
    {
        return Some(timeline.into());
    }
    let value = if let Some(document) = document {
        let document = node_wrapper(scope, document)?;
        let timeline = timeline_for_document(scope, document)?;
        if let Some(origin) = origin
            && timeline_origin(scope, timeline) != Some(origin)
        {
            let base = CommonRuntimeState::from_scope(scope)?.animations.origin;
            DocumentTimelineWrapper::new(document, origin_offset(origin, base))
                .bind(scope)
                .ok()?
                .into()
        } else {
            timeline.into()
        }
    } else {
        v8::null(scope).into()
    };
    if !css_controlled {
        set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
    }
    Some(value)
}

pub(super) fn wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    instance: &Animation,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = target.get_creation_context(scope)?;
    materialize_animation_wrapper(&mut v8::ContextScope::new(scope, realm), instance)
}

/// The listener registry lives in V8 so callbacks and their wrappers can
/// form collectible cycles. The native binding retains only weak views.
fn bind_animation_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
) {
    let owner = match animation_wrappers(scope, instance).first() {
        Some(wrapper) => shared_event_targets::shared_target_owner(scope, *wrapper),
        None => new_null_prototype_object(scope),
    };
    shared_event_targets::bind_shared_target(scope, object, owner);
    initialize_simple_event_target(scope, object);
    animation_bindings::bind_animation(scope, object, instance.clone());
}

pub(in crate::context_bootstrap) fn animation_target_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = object.get_creation_context(scope)?;
    if crate::native_bridge::contexts_share_wrapper_world(realm, context) {
        return Some(object);
    }
    let common = CommonRuntimeState::from_context(realm)?;
    let observer = CommonRuntimeState::from_context(context)?;
    if !std::rc::Rc::ptr_eq(&common, &observer) {
        return None;
    }
    let instance = animation_bindings::instance(scope, object)?;
    materialize_animation_wrapper(&mut v8::ContextScope::new(scope, context), &instance)
}

fn materialize_animation_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: &Animation,
) -> Option<v8::Local<'s, v8::Object>> {
    let common = CommonRuntimeState::from_scope(scope)?;
    if let Some(object) = common.animations.wrapper(scope, instance) {
        return Some(object);
    }
    let receiver = match instance.borrow().kind {
        AnimationKind::CssAnimation => Some(CssAnimationWrapper::new().bind(scope).ok()?),
        AnimationKind::CssTransition => Some(CssTransitionWrapper::new().bind(scope).ok()?),
        AnimationKind::Script => None,
    };
    let timeline = v8::null(scope).into();
    let object = initialize_animation_object(scope, receiver, timeline)?;
    bind_animation_wrapper(scope, object, instance);
    animation_effect_wrapper(scope, object);
    if !can_release_wrapper(instance, animation_time(scope)) {
        element_registry::register(scope, object);
    }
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
    let runtime = unsafe { &*host };
    let now = runtime.animation_time();
    let ready = {
        let mut instance = instance.borrow_mut();
        let playback = &mut instance.playback;
        // A zero-length effect can finish before the next animation tick.
        (playback.finish_notification_is_pending(now) && playback.commit_pending(now))
            .then(|| playback.notification(moli_animation::PlaybackNotificationKind::Ready))
    };
    if let Some(ready) = ready {
        runtime.invalidate_animation_layout();
        publish_animation_playback(scope, runtime, &instance, ready);
    }
    commit_finish_notification(scope, Some(runtime), Some(object), &instance);
}

fn commit_finish_notification<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: Option<&PageScriptHost>,
    object: Option<v8::Local<'s, v8::Object>>,
    instance: &Animation,
) {
    let now = runtime.map_or_else(|| animation_time(scope), PageScriptHost::animation_time);
    if !instance
        .borrow_mut()
        .playback
        .commit_finish_notification(now)
    {
        return;
    }
    if let Some(runtime) = runtime {
        crate::native_bridge::element::queue_animation_finish_event(runtime, instance, now);
    }
    let mut wrappers = animation_wrappers(scope, instance);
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

fn animation_wrappers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: &Animation,
) -> Vec<v8::Local<'s, v8::Object>> {
    CommonRuntimeState::from_scope(scope)
        .map(|common| common.animations.wrappers(scope, instance))
        .unwrap_or_default()
}

pub(crate) fn publish_animation_playback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    instance: &Animation,
    notification: moli_animation::PlaybackNotification,
) {
    use moli_animation::PlaybackNotificationKind;
    let now = runtime.animation_time();
    let current = instance.borrow().playback.accepts(notification);
    let wrappers = animation_wrappers(scope, instance);
    if notification.kind == PlaybackNotificationKind::Finish {
        if current
            && instance
                .borrow()
                .playback
                .finish_notification_is_pending(now)
            && !wrappers
                .into_iter()
                .any(|object| queue_finish_notification(scope, object))
        {
            commit_finish_notification(scope, Some(runtime), None, instance);
        }
        return;
    }
    for object in wrappers {
        if instance.borrow().playback.accepts(notification) && can_release_wrapper(instance, now) {
            element_registry::unregister(scope, object);
        }
        publish_playback_promises(scope, object, instance, notification);
    }
}

fn publish_playback_promises<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    notification: moli_animation::PlaybackNotification,
) {
    if !promise_execution_is_current(scope, object) {
        return;
    }
    let Some(realm) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    sync_finished_promise(scope, object, instance);
    let current = instance.borrow().playback.accepts(notification);
    if current && let Some(outcome) = notification.promise_update() {
        apply_promise_update(scope, object, instance, outcome);
    }
}

pub(crate) fn dispatch_animation_playback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    playback: &PlaybackEvent,
) {
    let Some(object) = animation_wrappers(scope, &playback.animation)
        .into_iter()
        .find(|object| {
            object
                .get_creation_context(scope)
                .and_then(CommonRuntimeState::from_context)
                .is_some()
        })
    else {
        return;
    };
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
    if kind == "finish" && can_release_wrapper(&playback.animation, animation_time(scope)) {
        for wrapper in animation_wrappers(scope, &playback.animation) {
            element_registry::unregister(scope, wrapper);
        }
    }
}

fn can_release_wrapper(instance: &Animation, now: Instant) -> bool {
    let state = instance.borrow();
    let playback = &state.playback;
    !playback.is_relevant(now)
        && !playback.is_pending()
        && !playback.needs_timeline_service(now)
        && !playback.finish_notification_is_pending(now)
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
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        synchronize_cancellations(scope, unsafe { &*host });
    }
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
    let change = if synchronous_finish {
        AnimationChange::Finish
    } else if matches!(command, moli_animation::AnimationCommand::SetTimeline(_)) {
        AnimationChange::Association
    } else {
        AnimationChange::Playback
    };
    let runtime = commit_animation_change(scope, object, instance, change);
    let settles_promise = matches!(
        outcome.ready,
        moli_animation::ReadyPromiseUpdate::Resolve | moli_animation::ReadyPromiseUpdate::Reject
    ) || outcome.finished != moli_animation::FinishedPromiseUpdate::Unchanged;
    let mut wrappers = animation_wrappers(scope, instance);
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
    if synchronous_finish {
        commit_finish_notification(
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
    let previous = get_private_object(scope, object, ANIMATION_EFFECT_SLOT);
    if previous == effect {
        return;
    }
    let null = v8::null(scope);
    if let Some(previous) = previous
        && get_private_object(scope, previous, KEYFRAME_EFFECT_ANIMATION_SLOT) == Some(object)
    {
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
    let effect = if let Some(object) = effect_object {
        let Some(effect) = animation_bindings::effect(scope, object) else {
            return false;
        };
        Some(effect)
    } else {
        None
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
    if let Some(common) = CommonRuntimeState::from_scope(scope) {
        if let Some(previous) = previous {
            let wrappers = common.animations.wrappers(scope, &previous);
            for wrapper in &wrappers {
                set_effect_wrapper(scope, *wrapper, None);
            }
            if let Some(wrapper) = wrappers.first() {
                let _ = commit_animation_change(
                    scope,
                    *wrapper,
                    &previous,
                    AnimationChange::Association,
                );
            }
        }
        for wrapper in common.animations.wrappers(scope, animation) {
            if wrapper != object {
                animation_effect_wrapper(scope, wrapper);
            }
        }
    }
    set_effect_wrapper(scope, object, effect_object);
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
        let _ = commit_animation_change(scope, object, &instance, AnimationChange::Association);
    }
}

pub(super) fn commit_effect_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
    change: AnimationChange,
) {
    let owner = effect.borrow().animation();
    let Some(owner) = owner else { return };
    let Some(realm) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let wrapper = CommonRuntimeState::from_scope(scope)
        .and_then(|common| common.animations.wrapper(scope, &owner))
        .or_else(|| animation_wrappers(scope, &owner).into_iter().next());
    if let Some(wrapper) = wrapper {
        let _ = commit_animation_change(scope, wrapper, &owner, change);
    } else if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        let runtime = unsafe { &*host };
        let target = owner
            .borrow()
            .target()
            .unwrap_or_else(|| runtime.document_handle());
        crate::native_bridge::element::commit_animation_update(
            runtime,
            &owner,
            target,
            change == AnimationChange::Association,
        );
    }
}
