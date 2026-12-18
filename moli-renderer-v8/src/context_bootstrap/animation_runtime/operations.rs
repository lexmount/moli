use super::*;
use crate::{
    animation_model::{Animation, AnimationInstance},
    common_runtime::CommonRuntimeState,
    native_bridge::PageScriptHost,
};
use std::time::Instant;

use super::{timeline::ANIMATION_TIMELINE_SLOT, timing_input::TimingPatch};
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimationChange {
    Playback,
    Association,
    Finish,
}

pub(super) fn commit_animation_effect_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let Some(instance) = animation_bindings::lookup_instance(scope, animation) else {
        return;
    };
    refresh_timeline_for_script(scope, animation, &instance);
    let Some(target) = wrappers::effect_target(scope, animation) else {
        return;
    };
    let Ok((runtime, handle)) = node_runtime_and_handle_from_object(scope, target) else {
        return;
    };
    let host = unsafe { &*runtime };
    let can_set_style = host
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .is_some_and(|element| {
            matches!(
                element.namespace(),
                "http://www.w3.org/1999/xhtml"
                    | "http://www.w3.org/2000/svg"
                    | "http://www.w3.org/1998/Math/MathML"
            )
        });
    if !can_set_style || instance.borrow().effect_pseudo().is_some() {
        let error = new_dom_exception_value(
            scope,
            "The effect target cannot have a style attribute",
            "NoModificationAllowedError",
        );
        scope.throw_exception(error);
        return;
    }
    let Some(values) =
        crate::native_bridge::animation::sampling::sample_animation_properties_through(
            host, handle, &instance,
        )
    else {
        let error = new_dom_exception_value(
            scope,
            "The effect target is not rendered",
            "InvalidStateError",
        );
        scope.throw_exception(error);
        return;
    };
    crate::native_bridge::element::commit_animation_style_values(scope, runtime, handle, &values);
}

pub(super) fn set_animation_effect_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if validate_effect(scope, value) {
        replace_effect(scope, animation, value);
    }
}

pub(super) fn set_animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if !timeline::validate_timeline(scope, value) {
        return;
    }
    let timeline = v8::Local::<v8::Object>::try_from(value).ok().map_or(
        moli_animation::TimelineState::None,
        |timeline| {
            if timeline::timeline_is_active(scope, timeline) {
                moli_animation::TimelineState::Active
            } else {
                moli_animation::TimelineState::Inactive
            }
        },
    );
    let specified = !value.is_null_or_undefined();
    let value = if specified {
        value
    } else {
        v8::null(scope).into()
    };
    let Some(instance) = animation_bindings::lookup_instance(scope, animation) else {
        return;
    };
    let previous_origin = timeline::animation_origin(scope, animation);
    let next_origin = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .and_then(|timeline| timeline::timeline_origin(scope, timeline));
    if !timeline::animation_timeline_value(scope, animation).strict_equals(value)
        && let Some(previous) = previous_origin
    {
        instance
            .borrow_mut()
            .playback
            .rebase_timeline(previous, next_origin.unwrap_or(previous));
    }
    {
        let mut state = instance.borrow_mut();
        state.ignore_css_timeline = true;
        // An explicit detach can leave a resolved start time. Keep its
        // reference origin when the new timeline supplies none.
        state.timeline_origin = next_origin.or(previous_origin);
        state.timeline_document = v8::Local::<v8::Object>::try_from(value)
            .ok()
            .and_then(|timeline| timeline::timeline_document(scope, timeline));
    }
    set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
    apply_command(
        scope,
        animation,
        &instance,
        moli_animation::AnimationCommand::SetTimeline(timeline),
        "Cannot set the animation timeline",
    );
}

pub(super) fn set_animation_start_time_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let number = if value.is_null_or_undefined() {
        None
    } else {
        match crate::webidl::convert::<crate::webidl::Double>(
            scope,
            value,
            crate::webidl::Context::member("Animation", "startTime"),
        ) {
            Ok(v) => Some(v.0),
            Err(e) => {
                crate::webidl::throw_error(scope, &e);
                return;
            }
        }
    };
    let Some(instance) = animation_bindings::lookup_instance(scope, animation) else {
        return;
    };
    let Some(origin) = timeline::animation_origin(scope, animation) else {
        return;
    };
    apply_command(
        scope,
        animation,
        &instance,
        moli_animation::AnimationCommand::SetStartTime {
            origin,
            seconds: number.map(|v| v / 1000.0),
        },
        "Cannot set the animation start time",
    );
}

pub(super) fn set_effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
    input: v8::Local<'s, v8::Value>,
) {
    if !validate_target(scope, input) {
        return;
    }
    let value = if input.is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        input
    };
    let target = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .and_then(|target| node_runtime_and_handle_from_object(scope, target).ok())
        .map(|(_, handle)| handle);
    effect.borrow_mut().target = target;
    wrappers::set_effect_target_wrapper(scope, object, value);
    commit_effect_change(scope, object, effect, AnimationChange::Association);
}

pub(super) fn set_effect_pseudo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
    pseudo: Option<style::selector_parser::PseudoElement>,
) {
    if effect.borrow().pseudo != pseudo {
        effect.borrow_mut().pseudo = pseudo;
        commit_effect_change(scope, object, effect, AnimationChange::Association);
    }
}

pub(super) fn set_effect_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
    frames: Vec<crate::animation_model::SpecifiedKeyframes>,
) {
    {
        let mut effect = effect.borrow_mut();
        effect.set_keyframes(frames);
        effect.keyframes_overridden = true;
    }
    commit_effect_change(scope, object, effect, AnimationChange::Playback);
}

pub(super) fn update_effect_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
    timing: TimingPatch,
) {
    // Dictionary getters can transfer the effect. Read the association
    // after the input has been converted and validated.
    let animation = effect.borrow().animation();
    if let Some(animation) = animation {
        animation
            .borrow_mut()
            .playback
            .preserve_current_time_on_timing_change(animation_time(scope));
    }
    apply_effect_timing(&mut effect.borrow_mut(), timing);
    commit_effect_change(scope, object, effect, AnimationChange::Playback);
}

pub(super) fn apply_effect_timing(effect: &mut KeyframeEffect, timing: TimingPatch) {
    if let Some(delay) = timing.delay {
        effect.timing_overrides.delay = true;
        effect.timing.delay = delay;
    }
    if let Some(direction) = timing.direction {
        effect.timing_overrides.direction = true;
        effect.timing.direction = direction;
    }
    if let Some(duration) = timing.duration {
        effect.timing_overrides.duration = true;
        effect.timing.duration = duration;
    }
    if let Some(easing) = timing.easing {
        effect.easing = easing;
    }
    if let Some(end_delay) = timing.end_delay {
        effect.timing.end_delay = end_delay;
    }
    if let Some(fill) = timing.fill {
        effect.timing_overrides.fill = true;
        effect.timing.fill = fill;
    }
    if let Some(iteration_start) = timing.iteration_start {
        effect.timing.iteration_start = iteration_start;
    }
    if let Some(iterations) = timing.iterations {
        effect.timing_overrides.iterations = true;
        effect.timing.iterations = iterations;
    }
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

pub(super) fn observe_animation_for_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Animation> {
    let instance = animation_bindings::lookup_instance(scope, object)?;
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        let runtime = unsafe { &*host };
        crate::native_bridge::animation::service::refresh_animation_timeline(runtime, &instance);
        crate::native_bridge::animation::css::synchronize_css_animation_style(runtime, &instance);
        promises::synchronize_cancellations(scope, runtime);
    }
    Some(instance)
}

pub(super) fn refresh_timeline_for_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
) {
    let Some(realm) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        crate::native_bridge::animation::service::refresh_animation_timeline(
            unsafe { &*host },
            instance,
        );
    }
}

pub(super) fn synchronize_effect_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: &Effect,
) {
    let animation = effect.borrow().animation();
    if animation.is_some()
        && let Some(wrapper) = wrappers::linked_animation(scope, object)
    {
        let _ = observe_animation_for_script(scope, wrapper);
    }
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
    wrappers::bind_animation_wrapper(scope, animation, &instance);
    set_effect_association(
        scope,
        animation,
        &instance,
        v8::Local::<v8::Object>::try_from(effect).ok(),
    );
}

fn commit_animation_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    change: AnimationChange,
) -> Option<*mut PageScriptHost> {
    let realm = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        crate::native_bridge::animation::service::refresh_animation_timeline(
            unsafe { &*host },
            instance,
        );
    }
    let target =
        wrappers::effect_target(scope, object).or_else(|| timeline::current_document(scope))?;
    let (runtime_ptr, handle) = node_runtime_and_handle_from_object(scope, target).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    crate::native_bridge::animation::service::commit_animation_update(
        runtime,
        instance,
        handle,
        change == AnimationChange::Association,
    );
    // An idle wrapper needs no new root. A wrapper that was already kept
    // alive can still have cancellation or finish events to deliver.
    let non_idle = !instance.borrow().playback.is_idle();
    if non_idle || wrapper_roots::is_retained(scope, object) {
        wrapper_roots::retain_for_target(scope, object, target);
    }
    if change == AnimationChange::Association {
        for wrapper in wrappers::animation_wrappers(scope, instance) {
            if wrapper == object {
                continue;
            }
            let Some(realm) = wrapper.get_creation_context(scope) else {
                continue;
            };
            let scope = &mut v8::ContextScope::new(scope, realm);
            if (non_idle || wrapper_roots::is_retained(scope, wrapper))
                && let Some(target) = wrappers::effect_target(scope, wrapper)
                    .or_else(|| timeline::current_document(scope))
            {
                wrapper_roots::retain_for_target(scope, wrapper, target);
            }
        }
    }
    promises::sync_finished_promise(scope, object, instance);
    if change == AnimationChange::Finish {
        promises::clear_finish_microtask(scope, object);
    } else if instance
        .borrow()
        .playback
        .finish_notification_is_pending(runtime.animation_time())
    {
        promises::queue_finish_notification(scope, object);
    }
    Some(runtime_ptr)
}

pub(super) fn apply_command<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: &Animation,
    command: moli_animation::AnimationCommand,
    error_message: &'static str,
) -> bool {
    refresh_timeline_for_script(scope, object, instance);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        promises::synchronize_cancellations(scope, unsafe { &*host });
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
    promises::publish_command_outcome(scope, object, instance, outcome);
    if synchronous_finish {
        promises::commit_finish_notification(
            scope,
            runtime.map(|ptr| unsafe { &*ptr }),
            Some(object),
            instance,
        );
    }
    true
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
                wrappers::set_effect_wrapper(scope, *wrapper, None);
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
                wrappers::animation_effect_wrapper(scope, wrapper);
            }
        }
    }
    wrappers::set_effect_wrapper(scope, object, effect_object);
    true
}

pub(super) fn replace_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let Some(instance) = animation_bindings::lookup_instance(scope, object) else {
        return;
    };
    refresh_timeline_for_script(scope, object, &instance);
    if set_effect_association(
        scope,
        object,
        &instance,
        v8::Local::<v8::Object>::try_from(value).ok(),
    ) {
        let _ = commit_animation_change(scope, object, &instance, AnimationChange::Association);
    }
}

fn commit_effect_change<'s>(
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
        .or_else(|| {
            wrappers::animation_wrappers(scope, &owner)
                .into_iter()
                .next()
        });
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
        crate::native_bridge::animation::service::commit_animation_update(
            runtime,
            &owner,
            target,
            change == AnimationChange::Association,
        );
    }
}
