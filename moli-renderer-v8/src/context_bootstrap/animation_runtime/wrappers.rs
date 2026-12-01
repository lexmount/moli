use super::*;
use crate::{
    animation_model::{Animation, AnimationKind, PlaybackEvent, PlaybackEventKind},
    common_runtime::CommonRuntimeState,
    context_bootstrap::shared_event_targets,
    util::new_null_prototype_object,
};
use std::time::Instant;

use super::timeline::ANIMATION_TIMELINE_SLOT;
const ANIMATION_EFFECT_SLOT: &str = "__moliAnimationEffect";
const KEYFRAME_EFFECT_TARGET_SLOT: &str = "__moliKeyframeEffectTarget";
const KEYFRAME_EFFECT_ANIMATION_SLOT: &str = "__moliKeyframeEffectAnimation";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Animation)]
struct AnimationObjectDeclaration<'s> {
    #[webapi(slot = ANIMATION_EFFECT_SLOT)]
    effect: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_TIMELINE_SLOT)]
    timeline: v8::Local<'s, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::KeyframeEffect)]
struct KeyframeEffectObjectDeclaration<'s> {
    #[webapi(slot = KEYFRAME_EFFECT_TARGET_SLOT)]
    target: v8::Local<'s, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSAnimation)]
struct CssAnimationWrapper {}
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSTransition)]
struct CssTransitionWrapper {}
pub(super) fn initialize_animation_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    timeline: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let declaration = AnimationObjectDeclaration::new(v8::null(scope).into(), timeline);
    let animation = if let Some(receiver) = receiver {
        declaration
            .initialize(scope, receiver)
            .expect("Animation declaration");
        receiver
    } else {
        declaration.bind(scope).ok()?
    };
    promises::renew_finished_promise(scope, animation);
    Some(animation)
}

pub(super) fn initialize_effect_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Value>,
    effect: Effect,
) {
    KeyframeEffectObjectDeclaration::new(target)
        .initialize(scope, object)
        .expect("KeyframeEffect declaration");
    animation_bindings::bind_effect(scope, object, effect);
}

pub(super) fn effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let target = animation_bindings::lookup_instance(scope, animation)?
        .borrow()
        .target()?;
    let realm = animation.get_creation_context(scope)?;
    node_wrapper(&mut v8::ContextScope::new(scope, realm), target)
}

pub(super) fn node_wrapper<'s>(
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
    let instance = animation_bindings::lookup_instance(scope, object)?;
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
pub(super) fn bind_animation_wrapper<'s>(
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
    let instance = animation_bindings::lookup_instance(scope, object)?;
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
    operations::refresh_timeline_for_script(scope, object, instance);
    animation_effect_wrapper(scope, object);
    if !can_release_wrapper(instance, operations::animation_time(scope)) {
        wrapper_roots::retain(scope, object);
    }
    promises::sync_finished_promise(scope, object, instance);
    let finished = {
        let state = instance.borrow();
        state.playback.finish_notification_committed()
            && state.playback.play_state(operations::animation_time(scope))
                == moli_animation::PlayState::Finished
    };
    if finished {
        promises::settle_finished_promise(scope, object);
    }
    Some(object)
}

pub(super) fn animation_wrappers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: &Animation,
) -> Vec<v8::Local<'s, v8::Object>> {
    CommonRuntimeState::from_scope(scope)
        .map(|common| common.animations.wrappers(scope, instance))
        .unwrap_or_default()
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
    if kind == "finish"
        && can_release_wrapper(&playback.animation, operations::animation_time(scope))
    {
        for wrapper in animation_wrappers(scope, &playback.animation) {
            wrapper_roots::release(scope, wrapper);
        }
    }
}

pub(super) fn can_release_wrapper(instance: &Animation, now: Instant) -> bool {
    let state = instance.borrow();
    let playback = &state.playback;
    !playback.is_relevant(now)
        && !playback.is_pending()
        && !playback.needs_timeline_service(now)
        && !playback.finish_notification_is_pending(now)
}

/// Keep the two wrappers alive together while either is reachable. These
/// edges belong to V8 so an unreachable animation/effect pair is collectible.
pub(super) fn set_effect_wrapper<'s>(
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

pub(super) fn rooted_effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)
}

pub(super) fn set_effect_target_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Value>,
) {
    set_private_value(scope, object, KEYFRAME_EFFECT_TARGET_SLOT, target);
}

pub(super) fn linked_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, effect, KEYFRAME_EFFECT_ANIMATION_SLOT)
}
