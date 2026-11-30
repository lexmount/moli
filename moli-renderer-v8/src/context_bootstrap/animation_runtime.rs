use super::*;
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

use crate::native_bridge::node_runtime_and_handle_from_object;
use crate::util::{get_private_object, get_private_value, set_private_value};

mod element_registry;
mod native;
mod timing;
use crate::{
    animation_bindings,
    animation_model::{Effect, KeyframeEffect},
};
pub(crate) use native::{dispatch_animation_playback, publish_animation_playback};

const ANIMATION_ID_SLOT: &str = "__moliAnimationId";
const ANIMATION_READY_SLOT: &str = "__moliAnimationReady";
const ANIMATION_FINISHED_SLOT: &str = "__moliAnimationFinished";
const ANIMATION_FINISHED_RESOLVER_SLOT: &str = "__moliAnimationFinishedResolver";
const ANIMATION_READY_RESOLVER_SLOT: &str = "__moliAnimationReadyResolver";
const ANIMATION_READY_GENERATION_SLOT: &str = "__moliAnimationReadyGeneration";
const ANIMATION_PROMISE_OWNER_SLOT: &str = "__moliAnimationPromiseOwner";
const ANIMATION_CANCEL_GENERATION_SLOT: &str = "__moliAnimationCancelGeneration";
const ANIMATION_FINISHED_EXPOSED_SLOT: &str = "__moliAnimationFinishedExposed";
const ANIMATION_FINISHED_SETTLED_SLOT: &str = "__moliAnimationFinishedSettled";
const ANIMATION_FINISHED_GENERATION_SLOT: &str = "__moliAnimationFinishedGeneration";
const ANIMATION_FINISH_MICROTASK_SLOT: &str = "__moliAnimationFinishMicrotask";
const ANIMATION_EFFECT_SLOT: &str = "__moliAnimationEffect";
const ANIMATION_TIMELINE_SLOT: &str = "__moliAnimationTimeline";
const TIMELINE_DOCUMENT_SLOT: &str = "__moliTimelineDocument";
const TIMELINE_ORIGIN_SLOT: &str = "__moliTimelineOrigin";
const KEYFRAME_EFFECT_TARGET_SLOT: &str = "__moliKeyframeEffectTarget";
const KEYFRAME_EFFECT_ANIMATION_SLOT: &str = "__moliKeyframeEffectAnimation";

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

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Animation)]
struct AnimationObjectDeclaration<'s> {
    #[webapi(slot = ANIMATION_ID_SLOT, constructor_default = "")]
    id: &'static str,
    #[webapi(slot = ANIMATION_EFFECT_SLOT)]
    effect: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_TIMELINE_SLOT)]
    timeline: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_FINISHED_RESOLVER_SLOT)]
    finished_resolver: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_FINISHED_EXPOSED_SLOT, constructor_default)]
    finished_exposed: bool,
    #[webapi(slot = ANIMATION_FINISHED_SETTLED_SLOT, constructor_default)]
    finished_settled: bool,
    #[webapi(slot = ANIMATION_FINISHED_SLOT)]
    finished: v8::Local<'s, v8::Promise>,
}

fn animation_id_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::Animation::is_instance(scope, args.this())
        || animation_bindings::instance(scope, args.this()).is_none()
    {
        throw_type_error(
            scope,
            "Animation.id getter called on incompatible receiver.",
        );
        return;
    }
    let id = get_private_value(scope, args.this(), ANIMATION_ID_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(id) = v8_string(scope, &id) {
        rv.set(id.into());
    }
}

fn animation_id_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::Animation::is_instance(scope, args.this())
        || animation_bindings::instance(scope, args.this()).is_none()
    {
        throw_type_error(
            scope,
            "Animation.id setter called on incompatible receiver.",
        );
        return;
    }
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
    if let Some(id) = v8_string(scope, &id) {
        set_private_value(scope, args.this(), ANIMATION_ID_SLOT, id.into());
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::KeyframeEffect)]
struct KeyframeEffectObjectDeclaration<'s> {
    #[webapi(slot = KEYFRAME_EFFECT_TARGET_SLOT)]
    target: v8::Local<'s, v8::Value>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
struct KeyframeEffectPrototypeDeclaration {
    #[webapi(method, length = 1, callback = keyframe_effect_set_keyframes_callback)]
    set_keyframes: (),
    #[webapi(accessor_property,getter=keyframe_effect_target_getter,setter=keyframe_effect_target_setter)]
    target: (),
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
    #[webapi(accessor_property,getter=document_timeline_getter)]
    timeline: (),
}
#[derive(WebApiFunctionTemplate)]
#[webapi(interface=web_api_interfaces::AnimationTimeline,enumerable)]
struct TimelineAccessors {
    #[webapi(accessor_property="currentTime",getter=timeline_current_time_getter)]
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
    if !native::validate_effect(scope, args.get(0))
        || !native::validate_timeline(scope, args.get(1))
    {
        return;
    }
    let effect = if args.get(0).is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        args.get(0)
    };
    let timeline = if args.length() < 2 {
        native::default_timeline(scope)
    } else if args.get(1).is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        args.get(1)
    };
    initialize_animation_object(scope, args.this(), timeline);
    native::script_instance(scope, args.this(), effect);
    set_animation_timeline_value(scope, args.this(), timeline);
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
    if !native::validate_target(scope, args.get(0)) {
        return;
    }
    let target = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let Some(frames) = timing::keyframes(scope, args.get(1), target) else {
        return;
    };
    let effect = std::rc::Rc::new(std::cell::RefCell::new(KeyframeEffect::new(None)));
    if timing::update_timing(scope, args.get(2), &effect).is_none() {
        return;
    }
    let target_handle = target
        .and_then(|target| node_runtime_and_handle_from_object(scope, target).ok())
        .map(|(_, handle)| handle);
    {
        let mut effect = effect.borrow_mut();
        effect.target = target_handle;
        effect.set_keyframes(frames);
    }
    let target = target.map_or_else(|| v8::null(scope).into(), Into::into);
    KeyframeEffectObjectDeclaration::new(target)
        .initialize(scope, args.this())
        .expect("KeyframeEffect declaration");
    animation_bindings::bind_effect(scope, args.this(), effect);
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
    let target = get_private_object(scope, args.this(), KEYFRAME_EFFECT_TARGET_SLOT);
    let Some(frames) = timing::keyframes(scope, args.get(0), target) else {
        return;
    };
    {
        let mut effect = effect.borrow_mut();
        effect.set_keyframes(frames);
        effect.keyframes_overridden = true;
    }
    native::commit_effect_change(
        scope,
        args.this(),
        &effect,
        native::AnimationChange::Playback,
    );
    rv.set_undefined();
}

fn initialize_animation_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    timeline: v8::Local<'s, v8::Value>,
) {
    let finished = v8::PromiseResolver::new(scope).expect("Animation finished resolver");
    AnimationObjectDeclaration::new(
        v8::null(scope).into(),
        timeline,
        finished.into(),
        finished.get_promise(scope),
    )
    .initialize(scope, animation)
    .expect("Animation declaration");
    initialize_simple_event_target(scope, animation);
    set_private_value(
        scope,
        finished.get_promise(scope).into(),
        ANIMATION_PROMISE_OWNER_SLOT,
        animation.into(),
    );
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
    if !require_animation_receiver(scope, args.this(), "playState getter") {
        return;
    }
    rv.set(animation_play_state_value(scope, args.this()));
}

pub(super) fn animation_pending_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "pending getter") {
        return;
    }
    let pending = native::instance_for_css_read(scope, args.this())
        .is_some_and(|a| a.borrow().playback.is_pending());
    rv.set(v8::Boolean::new(scope, pending).into());
}

pub(super) fn animation_ready_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "ready getter") {
        return;
    }
    rv.set(animation_ready_value(scope, args.this()));
}

pub(super) fn animation_finished_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "finished getter") {
        return;
    }
    rv.set(animation_finished_value(scope, args.this()));
}

pub(super) fn animation_effect_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "effect getter") {
        return;
    }
    rv.set(animation_slot_value(
        scope,
        args.this(),
        ANIMATION_EFFECT_SLOT,
    ));
}

pub(super) fn animation_effect_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = args.get(0);
    if !value.is_null_or_undefined()
        && let Err(error) = webidl::convert_with_options::<webidl::InterfaceObject>(
            scope,
            value,
            webidl::Context::member("Animation", "effect"),
            &webidl::InterfaceOptions {
                name: "AnimationEffect",
                brand_check: web_api_interfaces::AnimationEffect::is_instance,
            },
        )
    {
        webidl::throw_error(scope, &error);
        return;
    }
    set_animation_effect_value(scope, args.this(), value);
    rv.set_undefined();
}

pub(super) fn animation_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "timeline getter") {
        return;
    }
    rv.set(animation_timeline_value(scope, args.this()));
}

pub(super) fn animation_timeline_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "timeline setter") {
        return;
    }
    set_animation_timeline_value(scope, args.this(), args.get(0));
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
    let origin = native::animation_origin(scope, args.this());
    let value = animation_bindings::instance(scope, args.this()).and_then(|a| {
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
    set_animation_start_time_value(scope, args.this(), args.get(0));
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
    if let Some(instance) = animation_bindings::instance(scope, args.this()) {
        native::apply_command(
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
    if let Some(instance) = animation_bindings::instance(scope, args.this()) {
        native::apply_command(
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
    if let Some(instance) = animation_bindings::instance(scope, args.this())
        && !native::apply_command(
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
    if let Some(instance) = animation_bindings::instance(scope, args.this())
        && !native::apply_command(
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
    commit_animation_effect_styles(scope, args.this());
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
        native::timeline_for_element(scope, args.this())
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

fn element_get_animations_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let mut values = Vec::new();
    if let Ok((runtime, handle)) = node_runtime_and_handle_from_object(scope, args.this()) {
        let animations =
            crate::native_bridge::element::animations_for_element(unsafe { &*runtime }, handle);
        for instance in animations {
            if let Some(object) = native::wrapper(scope, args.this(), &instance) {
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
    let Some(instance) = animation_bindings::instance(scope, animation) else {
        return;
    };
    native::apply_command(
        scope,
        animation,
        &instance,
        moli_animation::AnimationCommand::Play,
        "Cannot rewind this animation",
    );
}

fn commit_animation_effect_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let Some(instance) = animation_bindings::instance(scope, animation) else {
        return;
    };
    let Some(target) = native::effect_target(scope, animation) else {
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
    if !can_set_style {
        let error = new_dom_exception_value(
            scope,
            "The effect target cannot have a style attribute",
            "NoModificationAllowedError",
        );
        scope.throw_exception(error);
        return;
    }
    let Some(values) =
        crate::native_bridge::element::sample_animation_properties_through(host, handle, &instance)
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

fn settle_finished_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if !native::promise_execution_is_current(scope, animation) {
        return;
    }
    if native::private_bool(scope, animation, ANIMATION_FINISHED_SETTLED_SLOT) {
        return;
    }
    set_private_value(
        scope,
        animation,
        ANIMATION_FINISHED_SETTLED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    if let Some(resolver) = native::resolver(scope, animation, ANIMATION_FINISHED_RESOLVER_SLOT) {
        set_private_value(
            scope,
            resolver.get_promise(scope).into(),
            ANIMATION_PROMISE_OWNER_SLOT,
            v8::undefined(scope).into(),
        );
        let _ = resolver.resolve(scope, animation.into());
    }
}

fn animation_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, slot).unwrap_or_else(|| v8::null(scope).into())
}

fn animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    native::css_animation_timeline(scope, animation)
        .unwrap_or_else(|| animation_slot_value(scope, animation, ANIMATION_TIMELINE_SLOT))
}

fn animation_play_state_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    let state = native::instance_for_css_read(scope, animation)
        .map(|a| {
            a.borrow()
                .playback
                .play_state(native::animation_time(scope))
        })
        .unwrap_or("idle");
    v8str(scope, state).into()
}

fn animation_ready_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(instance) = native::instance_for_css_read(scope, animation) {
        native::sync_ready_promise(scope, animation, &instance);
    }
    get_private_value(scope, animation, ANIMATION_READY_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn animation_finished_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(instance) = animation_bindings::instance(scope, animation) {
        native::sync_finished_promise(scope, animation, &instance);
    }
    set_private_value(
        scope,
        animation,
        ANIMATION_FINISHED_EXPOSED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    get_private_value(scope, animation, ANIMATION_FINISHED_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn set_animation_effect_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if native::validate_effect(scope, value) {
        native::replace_effect(scope, animation, value);
    }
}

fn set_animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if !native::validate_timeline(scope, value) {
        return;
    }
    let timeline = v8::Local::<v8::Object>::try_from(value).ok().map_or(
        moli_animation::TimelineState::None,
        |timeline| {
            if native::timeline_is_active(scope, timeline) {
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
    let Some(instance) = animation_bindings::instance(scope, animation) else {
        return;
    };
    let previous_origin = native::animation_origin(scope, animation);
    let next_origin = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .and_then(|timeline| native::timeline_origin(scope, timeline));
    if !animation_timeline_value(scope, animation).strict_equals(value)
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
            .and_then(|timeline| native::timeline_document(scope, timeline));
    }
    set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
    native::apply_command(
        scope,
        animation,
        &instance,
        moli_animation::AnimationCommand::SetTimeline(timeline),
        "Cannot set the animation timeline",
    );
}

fn set_animation_start_time_value<'s>(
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
    let Some(instance) = animation_bindings::instance(scope, animation) else {
        return;
    };
    let Some(origin) = native::animation_origin(scope, animation) else {
        return;
    };
    native::apply_command(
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

fn keyframe_effect_update_timing_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    if timing::update_timing(scope, args.get(0), &effect).is_none() {
        return;
    }
    native::commit_effect_change(
        scope,
        args.this(),
        &effect,
        native::AnimationChange::Playback,
    );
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
    native::synchronize_effect_style(scope, args.this(), &effect);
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
    native::synchronize_effect_style(scope, args.this(), &effect);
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
        let now = native::animation_time(scope);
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
    let value = native::instance_for_css_read(scope, args.this()).and_then(|a| {
        a.borrow()
            .playback
            .current_seconds(native::animation_time(scope))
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
    let Some(instance) = animation_bindings::instance(scope, args.this()) else {
        return;
    };
    if args.get(0).is_null_or_undefined() {
        if instance
            .borrow()
            .playback
            .current_seconds(native::animation_time(scope))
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
    native::apply_command(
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
    if let Some(instance) = animation_bindings::instance(scope, args.this()) {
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
    if let Some(instance) = animation_bindings::instance(scope, args.this()) {
        native::apply_command(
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
    if let Some(instance) = animation_bindings::instance(scope, args.this()) {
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
    if let Some(timeline) = native::timeline_for_document(scope, args.this()) {
        rv.set(timeline.into());
    }
}
fn timeline_current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::AnimationTimeline::is_instance(scope, args.this()) {
        throw_type_error(scope, "Illegal AnimationTimeline receiver");
        return;
    }
    rv.set(v8::null(scope).into());
    let Some(document) = get_private_object(scope, args.this(), TIMELINE_DOCUMENT_SLOT) else {
        return;
    };
    let Ok((runtime, handle)) = node_runtime_and_handle_from_object(scope, document) else {
        return;
    };
    if !unsafe { &*runtime }.document_is_fully_active(handle) {
        return;
    }
    if let Some(origin) = native::timeline_origin(scope, args.this()) {
        rv.set_double(
            native::animation_time(scope)
                .saturating_duration_since(origin)
                .as_secs_f64()
                * 1000.0,
        );
    }
}

fn keyframe_effect_target_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if require_effect_receiver(scope, args.this()).is_none() {
        return;
    }
    rv.set(
        get_private_value(scope, args.this(), KEYFRAME_EFFECT_TARGET_SLOT)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

fn keyframe_effect_target_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(effect) = require_effect_receiver(scope, args.this()) else {
        return;
    };
    if !native::validate_target(scope, args.get(0)) {
        return;
    }
    let value = if args.get(0).is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        args.get(0)
    };
    let target = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .and_then(|target| node_runtime_and_handle_from_object(scope, target).ok())
        .map(|(_, handle)| handle);
    effect.borrow_mut().target = target;
    set_private_value(scope, args.this(), KEYFRAME_EFFECT_TARGET_SLOT, value);
    native::commit_effect_change(
        scope,
        args.this(),
        &effect,
        native::AnimationChange::Association,
    );
}
