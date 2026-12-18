use super::*;
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

use crate::native_bridge::node_runtime_and_handle_from_object;
use crate::util::{get_private_object, get_private_value, set_private_value};

mod keyframe_input;
mod operations;
mod promises;
mod timeline;
mod timing_input;
mod wrapper_roots;
mod wrappers;
use crate::{
    animation_bindings,
    animation_model::{Effect, KeyframeEffect},
};
pub(crate) use promises::PlaybackNotificationPublication;
pub(super) use wrappers::animation_target_in_realm;
pub(crate) use wrappers::dispatch_animation_playback;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Animation, enumerable)]
struct AnimationPrototypeMethodsDeclaration {
    #[webapi(
        accessor_property,
        getter = animation_id_getter_callback,
        setter = animation_id_setter_callback
    )]
    id: (),
    #[webapi(method, length = 0, callback = animation_play_callback)]
    play: (),
    #[webapi(method, length = 0, callback = animation_pause_callback)]
    pause: (),
    #[webapi(method, length = 0, callback = animation_cancel_callback)]
    cancel: (),
    #[webapi(method, length = 0, callback = animation_finish_callback)]
    finish: (),
    #[webapi(method, length = 0, callback = animation_reverse_callback)]
    reverse: (),
    #[webapi(method, length = 0, callback = animation_commit_styles_callback)]
    commit_styles: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Animation, enumerable)]
struct AnimationEventHandlersDeclaration {
    #[webapi(accessor_property,
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onfinish"), setter_data = v8str(scope, "onfinish"))]
    onfinish: (),
    #[webapi(accessor_property,
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "oncancel"), setter_data = v8str(scope, "oncancel"))]
    oncancel: (),
}

fn animation_id_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "id getter") {
        return;
    }
    let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) else {
        return;
    };
    if let Some(id) = v8_string(scope, &instance.borrow().id) {
        rv.set(id.into());
    }
}

fn animation_id_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "id setter") {
        return;
    }
    let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) else {
        return;
    };
    let id = match crate::webidl::convert::<crate::webidl::DomString>(
        scope,
        args.get(0),
        crate::webidl::Context::member("Animation", "id"),
    ) {
        Ok(id) => id.0,
        Err(error) => {
            crate::webidl::throw_error(scope, &error);
            return;
        }
    };
    instance.borrow_mut().id = id;
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
struct KeyframeEffectPrototypeDeclaration {
    #[webapi(method, length = 1, callback = keyframe_effect_set_keyframes_callback)]
    set_keyframes: (),
    #[webapi(accessor_property,getter=keyframe_effect_target_getter,setter=keyframe_effect_target_setter)]
    target: (),
    #[webapi(accessor_property="pseudoElement",getter=keyframe_effect_pseudo_getter,setter=keyframe_effect_pseudo_setter)]
    pseudo_element: (),
    #[webapi(method,length=0,callback=keyframe_effect_update_timing_callback)]
    update_timing: (),
    #[webapi(method,length=0,callback=keyframe_effect_get_timing_callback)]
    get_timing: (),
    #[webapi(method,length=0,callback=keyframe_effect_get_computed_timing_callback)]
    get_computed_timing: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable)]
struct ElementAnimationPrototypeDeclaration {
    #[webapi(method, length = 0, callback = element_animate_callback)]
    animate: (),
    #[webapi(method, length = 0, callback = element_get_animations_callback)]
    get_animations: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface=web_api_interfaces::Animation,enumerable)]
struct AnimationTimeAccessors {
    #[webapi(accessor_property="currentTime",getter=animation_current_time_getter,setter=animation_current_time_setter)]
    current_time: (),
    #[webapi(accessor_property="playbackRate",getter=animation_playback_rate_getter,setter=animation_playback_rate_setter)]
    playback_rate: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface=web_api_interfaces::CSSAnimation,enumerable)]
struct CssAnimationAccessors {
    #[webapi(accessor_property="animationName",getter=css_animation_name_getter)]
    animation_name: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface=web_api_interfaces::CSSTransition,enumerable)]
struct CssTransitionAccessors {
    #[webapi(accessor_property="transitionProperty",getter=css_animation_name_getter)]
    transition_property: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable)]
struct DocumentAnimationAccessors {
    #[webapi(method, length = 0, callback = root_get_animations_callback)]
    get_animations: (),
    #[webapi(accessor_property,getter=document_timeline_getter)]
    timeline: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ShadowRoot, enumerable)]
struct ShadowRootAnimationMethods {
    #[webapi(method, length = 0, callback = root_get_animations_callback)]
    get_animations: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface=web_api_interfaces::AnimationTimeline,enumerable)]
struct TimelineAccessors {
    #[webapi(accessor_property="currentTime",getter=timeline::timeline_current_time_getter)]
    current_time: (),
}

pub(super) fn install_animation_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "Animation" => {
            AnimationPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
            AnimationTimeAccessors::initialize_prototype_template(scope, prototype);
            AnimationEventHandlersDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CSSAnimation" => CssAnimationAccessors::initialize_prototype_template(scope, prototype),
        "CSSTransition" => CssTransitionAccessors::initialize_prototype_template(scope, prototype),
        "Document" => DocumentAnimationAccessors::initialize_prototype_template(scope, prototype),
        "ShadowRoot" => ShadowRootAnimationMethods::initialize_prototype_template(scope, prototype),
        "AnimationTimeline" => TimelineAccessors::initialize_prototype_template(scope, prototype),
        "KeyframeEffect" => {
            KeyframeEffectPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Element" => {
            ElementAnimationPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}

pub(super) fn animation_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Animation': Please use the 'new' operator.",
        );
        return;
    }
    if !operations::validate_effect(scope, args.get(0))
        || !timeline::validate_timeline(scope, args.get(1))
    {
        return;
    }
    let effect = if args.get(0).is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        args.get(0)
    };
    let timeline = if args.get(1).is_undefined() {
        timeline::default_timeline(scope)
    } else {
        args.get(1)
    };
    let _ = wrappers::initialize_animation_object(scope, Some(args.this()), timeline);
    operations::script_instance(scope, args.this(), effect);
    operations::set_animation_timeline_value(scope, args.this(), timeline);
    rv.set(args.this().into());
}

pub(super) fn keyframe_effect_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "Please use new KeyframeEffect()");
        return;
    }
    if args.length() == 1
        && let Ok(source) = v8::Local::<v8::Object>::try_from(args.get(0))
        && web_api_interfaces::KeyframeEffect::is_instance(scope, source)
    {
        let Some(effect) = require_effect_receiver(scope, source) else {
            return;
        };
        operations::synchronize_effect_style(scope, source, &effect);
        let copy = effect.borrow().detached_copy();
        let target = copy
            .target
            .and_then(|target| wrappers::node_wrapper(scope, target))
            .map_or_else(|| v8::null(scope).into(), Into::into);
        let copy = std::rc::Rc::new(std::cell::RefCell::new(copy));
        wrappers::initialize_effect_object(scope, args.this(), target, copy);
        rv.set(args.this().into());
        return;
    }
    if !operations::validate_target(scope, args.get(0)) {
        return;
    }
    let target = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let Some(frames) = keyframe_input::keyframes(scope, args.get(1), target) else {
        return;
    };
    let Some(timing) = timing_input::constructor_options(scope, args.get(2)) else {
        return;
    };
    let target_handle = target
        .and_then(|target| node_runtime_and_handle_from_object(scope, target).ok())
        .map(|(_, handle)| handle);
    let mut effect = KeyframeEffect::new(target_handle);
    if let Ok(options) = v8::Local::<v8::Object>::try_from(args.get(2)) {
        let Some(value) = options.get(scope, v8str(scope, "pseudoElement").into()) else {
            return;
        };
        let Some(pseudo) = effect_pseudo(scope, value) else {
            return;
        };
        effect.pseudo = pseudo;
    }
    operations::apply_effect_timing(&mut effect, timing);
    effect.set_keyframes(frames);
    let effect = std::rc::Rc::new(std::cell::RefCell::new(effect));
    let target = target.map_or_else(|| v8::null(scope).into(), Into::into);
    wrappers::initialize_effect_object(scope, args.this(), target, effect);
    rv.set(args.this().into());
}

fn keyframe_effect_set_keyframes_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    let target = wrappers::effect_target_wrapper(scope, args.this(), &effect);
    let Some(frames) = keyframe_input::keyframes(scope, args.get(0), target) else {
        return;
    };
    operations::set_effect_keyframes(scope, args.this(), &effect, frames);
    rv.set_undefined();
}

fn require_effect_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Effect> {
    if web_api_interfaces::KeyframeEffect::is_instance(scope, object)
        && let Some(effect) = animation_bindings::effect(scope, object)
    {
        return Some(effect);
    }
    throw_type_error(scope, "KeyframeEffect called on incompatible receiver");
    None
}

fn require_animation_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &str,
) -> bool {
    if web_api_interfaces::Animation::is_instance(scope, receiver) {
        return true;
    }
    throw_type_error(
        scope,
        &format!("Animation.{member} called on incompatible receiver."),
    );
    false
}

pub(super) fn animation_play_state_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_play_state_value(scope, args.this()));
}

pub(super) fn animation_pending_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let pending = operations::observe_animation_for_script(scope, args.this())
        .is_some_and(|a| a.borrow().playback.is_pending());
    rv.set(v8::Boolean::new(scope, pending).into());
}

pub(super) fn animation_ready_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(promises::animation_ready_value(scope, args.this()));
}

pub(super) fn animation_finished_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(promises::animation_finished_value(scope, args.this()));
}

pub(super) fn animation_effect_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = wrappers::animation_effect_wrapper(scope, args.this());
    rv.set(effect.map_or_else(|| v8::null(scope).into(), Into::into));
}

pub(super) fn animation_effect_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    operations::set_animation_effect_value(scope, args.this(), args.get(0));
    rv.set_undefined();
}

pub(super) fn animation_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(timeline::animation_timeline_value(scope, args.this()));
}

pub(super) fn animation_timeline_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    operations::set_animation_timeline_value(scope, args.this(), args.get(0));
    rv.set_undefined();
}

pub(super) fn animation_start_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "startTime getter") {
        return;
    }
    let origin = timeline::animation_origin(scope, args.this());
    let value = animation_bindings::lookup_instance(scope, args.this()).and_then(|a| {
        let a = a.borrow();
        (!a.playback.is_idle()).then_some(())?;
        a.playback.start_millis(origin?)
    });
    rv.set(
        value
            .map(|v| v8::Number::new(scope, v).into())
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(super) fn animation_start_time_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "startTime setter") {
        return;
    }
    operations::set_animation_start_time_value(scope, args.this(), args.get(0));
    rv.set_undefined();
}

pub(super) fn animation_play_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "play") {
        return;
    }
    animation_play(scope, args.this());
    rv.set_undefined();
}

pub(super) fn animation_pause_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "pause") {
        return;
    }
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) {
        operations::apply_command(
            scope,
            args.this(),
            &instance,
            moli_animation::AnimationCommand::Pause,
            "Cannot pause this animation",
        );
    }
    rv.set_undefined();
}

pub(super) fn animation_cancel_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "cancel") {
        return;
    }
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) {
        operations::apply_command(
            scope,
            args.this(),
            &instance,
            moli_animation::AnimationCommand::Cancel,
            "Cannot cancel this animation",
        );
    }
    rv.set_undefined();
}

pub(super) fn animation_finish_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "finish") {
        return;
    }
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this())
        && !operations::apply_command(
            scope,
            args.this(),
            &instance,
            moli_animation::AnimationCommand::Finish,
            "Cannot finish this animation",
        )
    {
        return;
    }
    rv.set_undefined();
}

pub(super) fn animation_reverse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "reverse") {
        return;
    }
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this())
        && !operations::apply_command(
            scope,
            args.this(),
            &instance,
            moli_animation::AnimationCommand::Reverse,
            "Cannot reverse this animation",
        )
    {
        return;
    }
    rv.set_undefined();
}

pub(super) fn animation_commit_styles_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "commit_styles") {
        return;
    }
    operations::commit_animation_effect_styles(scope, args.this());
    rv.set_undefined();
}

fn element_animate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(constructor) = global_constructor_object(scope, "Animation")
        .and_then(|constructor| v8::Local::<v8::Function>::try_from(constructor).ok())
    else {
        rv.set_undefined();
        return;
    };
    let options = args.get(1);
    let effect = if args.get(0).is_null_or_undefined() && options.is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        let Some(effect) =
            new_keyframe_effect_for_target(scope, args.this(), args.get(0), args.get(1))
        else {
            return;
        };
        effect.into()
    };
    let timeline_option = if let Ok(options) = v8::Local::<v8::Object>::try_from(options) {
        let Some(timeline) = options.get(scope, v8str(scope, "timeline").into()) else {
            return;
        };
        timeline
    } else {
        v8::undefined(scope).into()
    };
    let timeline = if timeline_option.is_undefined() {
        timeline::timeline_for_element(scope, args.this())
            .map_or_else(|| v8::null(scope).into(), Into::into)
    } else {
        timeline_option
    };
    let Some(animation) = constructor.new_instance(scope, &[effect, timeline]) else {
        rv.set_undefined();
        return;
    };
    if !args.get(0).is_null_or_undefined() || !args.get(1).is_null_or_undefined() {
        animation_play(scope, animation);
    }
    rv.set(animation.into());
}

#[derive(Default, crate::webidl::WebIdlDictionary)]
#[webidl(prefix = "GetAnimationsOptions")]
struct GetAnimationsOptions {
    subtree: Option<bool>,
}

fn element_get_animations_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    use crate::webidl;
    let options = match webidl::convert::<webidl::Dictionary<GetAnimationsOptions>>(
        scope,
        args.get(0),
        webidl::Context::argument("getAnimations", 1),
    ) {
        Ok(options) => options.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    return_animations(
        scope,
        args.this(),
        options.subtree.unwrap_or(false),
        &mut rv,
    );
}

fn root_get_animations_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    return_animations(scope, args.this(), true, &mut rv);
}

fn return_animations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    subtree: bool,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let mut values = Vec::new();
    if let Ok((runtime, handle)) = node_runtime_and_handle_from_object(scope, receiver) {
        let runtime = unsafe { &*runtime };
        // Changing the embedding frame's size can change the matching
        // animation rules in the receiver's document synchronously.
        if let Some(crate::native_bridge::OwnerDispatchScope::Child(frame)) =
            runtime.owner_dispatch_scope_for_node(handle)
            && !super::window_accessors::prepare_child_viewport_read(scope, runtime, frame)
        {
            return;
        }
        let animations =
            crate::native_bridge::animation::sampling::get_animations(runtime, handle, subtree);
        promises::synchronize_cancellations(scope, runtime);
        for instance in animations {
            if let Some(object) = wrappers::wrapper(scope, receiver, &instance) {
                values.push(object.into());
            }
        }
    }
    rv.set(v8::Array::new_with_elements(scope, &values).into());
}

fn new_keyframe_effect_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    keyframes: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let constructor = global_constructor_object(scope, "KeyframeEffect")
        .and_then(|constructor| v8::Local::<v8::Function>::try_from(constructor).ok())?;
    constructor.new_instance(scope, &[target.into(), keyframes, options])
}

fn animation_play<'s>(scope: &mut v8::PinScope<'s, '_>, animation: v8::Local<'s, v8::Object>) {
    let Some(instance) = animation_bindings::lookup_instance(scope, animation) else {
        return;
    };
    operations::apply_command(
        scope,
        animation,
        &instance,
        moli_animation::AnimationCommand::Play,
        "Cannot rewind this animation",
    );
}

fn animation_play_state_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    let state = operations::observe_animation_for_script(scope, animation)
        .map(|a| {
            a.borrow()
                .playback
                .play_state(operations::animation_time(scope))
        })
        .unwrap_or(moli_animation::PlayState::Idle);
    v8str(scope, state.as_str()).into()
}

fn keyframe_effect_update_timing_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    let Some(timing) = timing_input::update_options(scope, args.get(0)) else {
        return;
    };
    operations::update_effect_timing(scope, args.this(), &effect, timing);
    rv.set_undefined();
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct EffectTimingSnapshot<'s> {
    #[webapi(data_property, enumerable)]
    delay: f64,
    #[webapi(data_property, enumerable)]
    direction: String,
    #[webapi(data_property, enumerable)]
    duration: v8::Local<'s, v8::Value>,
    #[webapi(data_property, enumerable)]
    easing: String,
    #[webapi(data_property, enumerable)]
    end_delay: f64,
    #[webapi(data_property, enumerable)]
    fill: String,
    #[webapi(data_property, enumerable)]
    iteration_start: f64,
    #[webapi(data_property, enumerable)]
    iterations: f64,
}
fn effect_timing_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: &Effect,
    computed: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let snapshot = {
        let effect = effect.borrow();
        let timing = &effect.timing;
        let duration = match (timing.duration, computed) {
            (moli_animation::EffectDuration::Auto, false) => v8str(scope, "auto").into(),
            (duration, _) => v8::Number::new(scope, duration.seconds() * 1000.0).into(),
        };
        let fill = if computed {
            timing.fill.resolved()
        } else {
            timing.fill
        };
        EffectTimingSnapshot::new(
            timing.delay.seconds() * 1000.0,
            timing.direction.clone(),
            duration,
            effect.easing.css_text().into_owned(),
            timing.end_delay.seconds() * 1000.0,
            fill.as_str().to_owned(),
            timing.iteration_start,
            timing.iterations,
        )
    };
    snapshot.bind(scope).ok()
}
fn keyframe_effect_get_timing_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    operations::synchronize_effect_style(scope, args.this(), &effect);
    if let Some(snapshot) = effect_timing_snapshot(scope, &effect, false) {
        rv.set(snapshot.into());
    }
}
fn keyframe_effect_get_computed_timing_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    operations::synchronize_effect_style(scope, args.this(), &effect);
    let Some(snapshot) = effect_timing_snapshot(scope, &effect, true) else {
        return;
    };
    let (end, active, animation) = {
        let effect = effect.borrow();
        (
            effect.timing.end_time() * 1000.0,
            effect
                .timing
                .active_duration()
                .map_or(f64::INFINITY, |d| d.as_secs_f64() * 1000.0),
            effect.animation(),
        )
    };
    let (local, progress, iteration) = animation.map_or((None, None, None), |animation| {
        let state = animation.borrow();
        let now = operations::animation_time(scope);
        let sample = state.playback.progress(now);
        (
            state.playback.current_seconds(now).map(|v| v * 1000.0),
            sample.map(|sample| effect.borrow().eased_progress(sample)),
            sample.map(|sample| sample.iteration),
        )
    });
    for (name, value) in [
        ("endTime", Some(end)),
        ("activeDuration", Some(active)),
        ("localTime", local),
        ("progress", progress),
        ("currentIteration", iteration),
    ] {
        let value = value
            .map(|v| v8::Number::new(scope, v).into())
            .unwrap_or_else(|| v8::null(scope).into());
        let _ = snapshot.create_data_property(scope, v8str(scope, name).into(), value);
    }
    rv.set(snapshot.into());
}
fn animation_current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "currentTime getter") {
        return;
    }
    let value = operations::observe_animation_for_script(scope, args.this()).and_then(|a| {
        a.borrow()
            .playback
            .current_seconds(operations::animation_time(scope))
    });
    rv.set(
        value
            .map(|v| v8::Number::new(scope, v * 1000.0).into())
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn animation_current_time_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "currentTime setter") {
        return;
    }
    let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) else {
        return;
    };
    if args.get(0).is_null_or_undefined() {
        operations::refresh_timeline_for_script(scope, args.this(), &instance);
        if instance
            .borrow()
            .playback
            .current_seconds(operations::animation_time(scope))
            .is_some()
        {
            throw_type_error(scope, "Cannot make a resolved current time unresolved");
        }
        return;
    }
    let value = match crate::webidl::convert::<crate::webidl::Double>(
        scope,
        args.get(0),
        crate::webidl::Context::member("Animation", "currentTime"),
    ) {
        Ok(v) => v.0,
        Err(e) => {
            crate::webidl::throw_error(scope, &e);
            return;
        }
    };
    operations::apply_command(
        scope,
        args.this(),
        &instance,
        moli_animation::AnimationCommand::Seek(value / 1000.0),
        "Cannot set the animation current time",
    );
}
fn animation_playback_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "playbackRate getter") {
        return;
    }
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) {
        rv.set_double(instance.borrow().playback.playback_rate());
    }
}
fn animation_playback_rate_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "playbackRate setter") {
        return;
    }
    let value = match crate::webidl::convert::<crate::webidl::Double>(
        scope,
        args.get(0),
        crate::webidl::Context::member("Animation", "playbackRate"),
    ) {
        Ok(v) => v.0,
        Err(e) => {
            crate::webidl::throw_error(scope, &e);
            return;
        }
    };
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) {
        operations::apply_command(
            scope,
            args.this(),
            &instance,
            moli_animation::AnimationCommand::SetRate(value),
            "Cannot set the animation playback rate",
        );
    }
}
fn css_animation_name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(instance) = animation_bindings::lookup_instance(scope, args.this()) {
        let name = instance.borrow().name.clone();
        if let Some(value) = v8::String::new(scope, &name) {
            rv.set(value.into());
        }
    }
}
fn document_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(timeline) = timeline::timeline_for_document(scope, args.this()) {
        rv.set(timeline.into());
    }
}
fn effect_pseudo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<Option<style::selector_parser::PseudoElement>> {
    use crate::webidl;
    if value.is_null_or_undefined() {
        return Some(None);
    }
    let selector = match webidl::convert::<webidl::DomString>(
        scope,
        value,
        webidl::Context::member("KeyframeEffect", "pseudoElement"),
    ) {
        Ok(value) => value.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return None;
        }
    };
    match crate::style_engine::animation_pseudo_element(&selector) {
        Some(pseudo) => Some(Some(pseudo)),
        None => {
            let error =
                new_dom_exception_value(scope, "Invalid pseudo-element selector", "SyntaxError");
            scope.throw_exception(error);
            None
        }
    }
}

fn keyframe_effect_pseudo_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    if let Some(pseudo) = &effect.borrow().pseudo {
        let selector = cssparser::ToCss::to_css_string(pseudo);
        if let Some(value) = v8_string(scope, &selector) {
            rv.set(value.into());
        }
    } else {
        rv.set_null();
    }
}

fn keyframe_effect_pseudo_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    if let Some(pseudo) = effect_pseudo(scope, args.get(0)) {
        operations::set_effect_pseudo(scope, args.this(), &effect, pseudo);
    }
}

fn keyframe_effect_target_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    let target = wrappers::effect_target_wrapper(scope, args.this(), &effect);
    rv.set(target.map_or_else(|| v8::null(scope).into(), Into::into));
}

fn keyframe_effect_target_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    operations::set_effect_target(scope, args.this(), &effect, args.get(0));
}
