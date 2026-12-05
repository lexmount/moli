//! Animation and KeyframeEffect value state. DOM style updates and animation
//! playback/dispatch stay with the embedding runtime.
use crate::{
    event_target::{SIMPLE_EVENT_TARGET_LISTENERS_SLOT, simple_object_event_set_handler},
    interfaces as web_api_interfaces,
};
use moli_v8_util::{
    get_private_value, global_constructor_object, set_private_value, throw_type_error, v8_string,
    v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl::{self as webidl, WebIdlEnumSnapshot};

pub const ANIMATION_PLAY_STATE_SLOT: &str = "__moliAnimationPlayState";

const ANIMATION_ID_SLOT: &str = "__moliAnimationId";

const ANIMATION_READY_SLOT: &str = "__moliAnimationReady";

const ANIMATION_FINISHED_SLOT: &str = "__moliAnimationFinished";

pub const ANIMATION_FINISHED_RESOLVE_SLOT: &str = "__moliAnimationFinishedResolve";

const ANIMATION_PROMISE_RESOLVE_SLOT: &str = "__moliAnimationPromiseResolve";

pub const ANIMATION_EFFECT_SLOT: &str = "__moliAnimationEffect";

pub const ANIMATION_TIMELINE_SLOT: &str = "__moliAnimationTimeline";

pub const ANIMATION_START_TIME_SLOT: &str = "__moliAnimationStartTime";

const ANIMATION_ONFINISH_SLOT: &str = "__moliAnimationOnfinish";

pub const ANIMATION_FINISH_TOKEN_SLOT: &str = "__moliAnimationFinishToken";

pub const KEYFRAME_EFFECT_TARGET_SLOT: &str = "__moliKeyframeEffectTarget";

pub const KEYFRAME_EFFECT_KEYFRAMES_SLOT: &str = "__moliKeyframeEffectKeyframes";
pub const KEYFRAME_EFFECT_END_TIME_SLOT: &str = "__moliKeyframeEffectEndTime";
const KEYFRAME_EFFECT_COMPOSITE_SLOT: &str = "__moliKeyframeEffectComposite";
const KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT: &str = "__moliKeyframeEffectIterationComposite";

#[derive(Default, webidl::WebIdlEnum)]
#[webidl(rename_all = "kebab-case")]
enum CompositeOperation {
    #[default]
    Replace,
    Add,
    Accumulate,
}

#[derive(Default, webidl::WebIdlEnum)]
#[webidl(rename_all = "kebab-case")]
enum IterationCompositeOperation {
    #[default]
    Replace,
    Accumulate,
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct AnimationPromiseEntryDeclaration {
    #[webapi(slot = ANIMATION_PROMISE_RESOLVE_SLOT, init = "undefined")]
    resolve: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Animation)]
struct AnimationObjectDeclaration<'s> {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    listeners: (),
    #[webapi(slot = ANIMATION_ID_SLOT, constructor_default = "")]
    id: &'static str,
    #[webapi(slot = ANIMATION_PLAY_STATE_SLOT, constructor_default = "idle")]
    play_state: &'static str,
    #[webapi(slot = ANIMATION_EFFECT_SLOT)]
    effect: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_TIMELINE_SLOT)]
    timeline: v8::Local<'s, v8::Value>,
    #[webapi(slot = ANIMATION_START_TIME_SLOT, init = "null")]
    start_time: (),
    #[webapi(slot = ANIMATION_ONFINISH_SLOT, init = "null")]
    onfinish: (),
    #[webapi(slot = ANIMATION_FINISH_TOKEN_SLOT, constructor_default)]
    finish_token: f64,
    #[webapi(slot = ANIMATION_READY_SLOT)]
    ready: Option<v8::Local<'s, v8::Promise>>,
    #[webapi(slot = ANIMATION_FINISHED_SLOT)]
    finished: Option<v8::Local<'s, v8::Value>>,
    #[webapi(slot = ANIMATION_FINISHED_RESOLVE_SLOT)]
    finished_resolve: Option<v8::Local<'s, v8::Function>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::KeyframeEffect)]
struct KeyframeEffectObjectDeclaration<'s> {
    #[webapi(slot = KEYFRAME_EFFECT_TARGET_SLOT)]
    target: v8::Local<'s, v8::Value>,
    #[webapi(slot = KEYFRAME_EFFECT_KEYFRAMES_SLOT)]
    keyframes: v8::Local<'s, v8::Value>,
    #[webapi(slot = KEYFRAME_EFFECT_END_TIME_SLOT)]
    end_time: f64,
    #[webapi(slot = KEYFRAME_EFFECT_COMPOSITE_SLOT)]
    composite: v8::Local<'s, v8::String>,
    #[webapi(slot = KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT)]
    iteration_composite: v8::Local<'s, v8::String>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "KeyframeEffectOptions")]
struct KeyframeEffectTiming {
    #[webidl(converter = "enum", default = CompositeOperation::Replace)]
    composite: CompositeOperation,
    #[webidl(converter = "double", default = 0.0)]
    delay: f64,
    #[webidl(with = keyframe_duration_member)]
    duration: f64,
    #[webidl(name = "endDelay", converter = "double", default = 0.0)]
    end_delay: f64,
    #[webidl(converter = "unrestricted_double", default = 1.0)]
    iterations: f64,
    #[webidl(name = "iterationComposite", converter = "enum", default = IterationCompositeOperation::Replace)]
    iteration_composite: IterationCompositeOperation,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
struct KeyframeEffectPrototypeDeclaration {
    #[webapi(method, length = 1, callback = keyframe_effect_set_keyframes_callback, receiver = false)]
    set_keyframes: (),

    #[webapi(accessor_property, getter = keyframe_effect_composite_getter, setter = keyframe_effect_composite_setter)]
    composite: (),

    #[webapi(accessor_property, getter = keyframe_effect_iteration_composite_getter, setter = keyframe_effect_iteration_composite_setter)]
    iteration_composite: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct AnimationPromiseResolverDeclaration<'s> {
    #[webapi(slot = ANIMATION_PROMISE_RESOLVE_SLOT)]
    resolve: v8::Local<'s, v8::Value>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Animation, enumerable)]
struct AnimationValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = animation_id_getter_callback,
        setter = animation_id_setter_callback
    )]
    id: (),

    #[webapi(accessor_property = "playState", getter = animation_play_state_getter)]
    play_state: (),

    #[webapi(accessor_property, getter = animation_pending_getter)]
    pending: (),

    #[webapi(accessor_property, getter = animation_ready_getter)]
    ready: (),

    #[webapi(accessor_property, getter = animation_finished_getter)]
    finished: (),

    #[webapi(
        accessor_property,
        getter = animation_timeline_getter,
        setter = animation_timeline_setter
    )]
    timeline: (),

    #[webapi(
        accessor_property,
        getter = animation_onfinish_getter,
        setter = animation_onfinish_setter
    )]
    onfinish: (),
}

fn animation_id_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if get_private_value(scope, args.this(), ANIMATION_PLAY_STATE_SLOT).is_none() {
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
    if get_private_value(scope, args.this(), ANIMATION_PLAY_STATE_SLOT).is_none() {
        throw_type_error(
            scope,
            "Animation.id setter called on incompatible receiver.",
        );
        return;
    }
    let id = match webidl::convert::<webidl::DomString>(
        scope,
        args.get(0),
        webidl::Context::member("Animation", "id"),
    ) {
        Ok(id) => id.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if let Some(id) = v8_string(scope, &id) {
        set_private_value(scope, args.this(), ANIMATION_ID_SLOT, id.into());
    }
}

pub fn animation_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    animation_constructor_with_default_timeline(scope, args, rv, None);
}

pub fn animation_constructor_with_default_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    default_timeline: Option<v8::Local<'s, v8::Object>>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Animation': Please use the 'new' operator.",
        );
        return;
    }
    let effect = if args.get(0).is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        args.get(0)
    };
    let timeline = if args.get(1).is_undefined() {
        default_timeline.map_or_else(|| v8::null(scope).into(), Into::into)
    } else {
        args.get(1)
    };
    initialize_animation_object(scope, args.this(), effect, timeline);
    rv.set(args.this().into());
}

pub fn keyframe_effect_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'KeyframeEffect': Please use the 'new' operator.",
        );
        return;
    }
    let timing = match keyframe_effect_timing(scope, args.get(2)) {
        Ok(timing) => timing,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let active_duration = if timing.duration == 0.0 || timing.iterations == 0.0 {
        0.0
    } else {
        timing.duration * timing.iterations
    };
    let end_time = (timing.delay + active_duration + timing.end_delay).max(0.0);
    let composite = v8str(scope, timing.composite.snapshot_token());
    let iteration_composite = v8str(scope, timing.iteration_composite.snapshot_token());
    KeyframeEffectObjectDeclaration::new(
        args.get(0),
        args.get(1),
        end_time,
        composite,
        iteration_composite,
    )
    .initialize(scope, args.this())
    .expect("KeyframeEffect declaration should initialize object");
    rv.set(args.this().into());
}

fn keyframe_effect_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
) -> Result<KeyframeEffectTiming, webidl::WebIdlError> {
    let timing = if let Ok(options) = v8::Local::<v8::Object>::try_from(options) {
        webidl::parse_dictionary_object::<KeyframeEffectTiming>(scope, options)?
    } else {
        KeyframeEffectTiming {
            composite: CompositeOperation::Replace,
            delay: 0.0,
            duration: if options.is_null_or_undefined() {
                0.0
            } else {
                webidl::convert::<webidl::UnrestrictedDouble>(
                    scope,
                    options,
                    webidl::Context::argument("KeyframeEffect", 3),
                )?
                .0
            },
            end_delay: 0.0,
            iterations: 1.0,
            iteration_composite: IterationCompositeOperation::Replace,
        }
    };
    for (name, value) in [
        ("duration", timing.duration),
        ("iterations", timing.iterations),
    ] {
        if value.is_nan() || value < 0.0 {
            return Err(webidl::WebIdlError::cannot_convert(
                webidl::Context::member("KeyframeEffectOptions", name),
                "a non-negative number",
            ));
        }
    }
    Ok(timing)
}

fn keyframe_duration_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Result<f64, webidl::WebIdlError> {
    let context = webidl::Context::member("KeyframeEffectOptions", name);
    match webidl::property_result(scope, options, name, context)? {
        None => Ok(0.0),
        Some(value) if value.is_undefined() => Ok(0.0),
        Some(value) if value.is_string() && value.to_rust_string_lossy(scope) == "auto" => Ok(0.0),
        Some(value) => Ok(webidl::convert::<webidl::UnrestrictedDouble>(scope, value, context)?.0),
    }
}

fn keyframe_effect_set_keyframes_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_private_value(
        scope,
        args.this(),
        KEYFRAME_EFFECT_KEYFRAMES_SLOT,
        args.get(0),
    );
    rv.set_undefined();
}

fn read_composite_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> v8::Local<'s, v8::String> {
    get_private_value(scope, effect, slot)
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .unwrap_or_else(|| v8str(scope, "replace"))
}

fn keyframe_effect_composite_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    rv.set(read_composite_mode(scope, effect, KEYFRAME_EFFECT_COMPOSITE_SLOT).into());
}

fn keyframe_effect_iteration_composite_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    rv.set(read_composite_mode(scope, effect, KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT).into());
}

fn keyframe_effect_composite_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_composite_mode::<CompositeOperation>(
        scope,
        args,
        KEYFRAME_EFFECT_COMPOSITE_SLOT,
        "composite",
    );
}

fn keyframe_effect_iteration_composite_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_composite_mode::<IterationCompositeOperation>(
        scope,
        args,
        KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT,
        "iterationComposite",
    );
}

fn set_composite_mode<'s, Mode: webidl::WebIdlEnum + WebIdlEnumSnapshot>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    slot: &'static str,
    member: &'static str,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    let context = webidl::Context::member("KeyframeEffect", member);
    match webidl::convert::<webidl::EnumValue<Mode>>(scope, args.get(0), context) {
        Ok(mode) => set_private_value(
            scope,
            effect,
            slot,
            v8str(scope, mode.0.snapshot_token()).into(),
        ),
        Err(error) => webidl::throw_error(scope, &error),
    }
}

fn initialize_animation_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Value>,
    timeline: v8::Local<'s, v8::Value>,
) {
    let ready = if let Some(ready_resolver) = v8::PromiseResolver::new(scope) {
        let ready = ready_resolver.get_promise(scope);
        let _ = ready_resolver.resolve(scope, animation.into());
        Some(ready)
    } else {
        None
    };
    let (finished, finished_resolve) = new_animation_pending_promise(scope)
        .map(|(finished, resolve)| (Some(finished), Some(resolve)))
        .unwrap_or((None, None));
    AnimationObjectDeclaration::new(effect, timeline, ready, finished, finished_resolve)
        .initialize(scope, animation)
        .expect("Animation declaration should initialize object");
}

pub fn require_animation_receiver<'s>(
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

fn animation_play_state_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_play_state_value(scope, args.this()));
}

fn animation_pending_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_pending_value(scope));
}

fn animation_ready_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_ready_value(scope, args.this()));
}

fn animation_finished_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_finished_value(scope, args.this()));
}

pub fn animation_effect_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_slot_value(
        scope,
        args.this(),
        ANIMATION_EFFECT_SLOT,
    ));
}

fn animation_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(animation_slot_value(
        scope,
        args.this(),
        ANIMATION_TIMELINE_SLOT,
    ));
}

fn animation_onfinish_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "onfinish getter") {
        return;
    }
    rv.set(animation_slot_value(
        scope,
        args.this(),
        ANIMATION_ONFINISH_SLOT,
    ));
}

pub fn animation_start_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "startTime getter") {
        return;
    }
    rv.set(animation_slot_value(
        scope,
        args.this(),
        ANIMATION_START_TIME_SLOT,
    ));
}

fn animation_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, slot).unwrap_or_else(|| v8::null(scope).into())
}

fn animation_play_state_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, ANIMATION_PLAY_STATE_SLOT)
        .unwrap_or_else(|| v8str(scope, "idle").into())
}

fn animation_pending_value<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::Boolean::new(scope, false).into()
}

fn animation_ready_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, ANIMATION_READY_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn animation_finished_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, ANIMATION_FINISHED_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn new_animation_pending_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Value>, v8::Local<'s, v8::Function>)> {
    let entry = AnimationPromiseEntryDeclaration::default()
        .bind(scope)
        .expect("Animation promise entry declaration should bind");
    let executor = v8::Function::builder(animation_promise_executor_callback)
        .data(entry.into())
        .length(2)
        .build(scope)?;
    let promise_constructor = global_constructor_object(scope, "Promise")
        .and_then(|constructor| v8::Local::<v8::Function>::try_from(constructor).ok())?;
    let promise = promise_constructor.new_instance(scope, &[executor.into()])?;
    let resolve = get_private_value(scope, entry, ANIMATION_PROMISE_RESOLVE_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())?;
    Some((promise.into(), resolve))
}

fn animation_promise_executor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(entry) = v8::Local::<v8::Object>::try_from(args.data()) else {
        rv.set_undefined();
        return;
    };
    AnimationPromiseResolverDeclaration::new(args.get(0))
        .initialize(scope, entry)
        .expect("Animation promise resolver declaration should initialize object");
    rv.set_undefined();
}

pub fn install_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "Animation" => {
            AnimationValuePrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "KeyframeEffect" => {
            KeyframeEffectPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => (),
    }
}

fn animation_timeline_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_animation_timeline_value(scope, args.this(), args.get(0));
    rv.set_undefined();
}

fn animation_onfinish_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_animation_receiver(scope, args.this(), "onfinish setter") {
        return;
    }
    simple_object_event_set_handler(
        scope,
        args.this(),
        "finish",
        ANIMATION_ONFINISH_SLOT,
        args.get(0),
    );
    rv.set_undefined();
}

fn set_animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let value = if value.is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        value
    };
    set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
}
