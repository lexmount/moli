use super::*;
use crate::web_api_interfaces;
pub(super) use moli_webapi::animation::{
    ANIMATION_EFFECT_SLOT, ANIMATION_FINISH_TOKEN_SLOT, ANIMATION_PLAY_STATE_SLOT,
    ANIMATION_START_TIME_SLOT, ANIMATION_TIMELINE_SLOT, KEYFRAME_EFFECT_END_TIME_SLOT,
    KEYFRAME_EFFECT_KEYFRAMES_SLOT, KEYFRAME_EFFECT_TARGET_SLOT, animation_effect_getter,
    animation_start_time_getter, dom_keyframe_effect_constructor_callback,
    initialize_animation_object, require_animation_receiver,
};
use moli_webapi::animation::{
    ANIMATION_PENDING_TASK_SLOT, AnimationPromise, AnimationStyleUpdateHook, CssKeyframe,
    KEYFRAME_EFFECT_PSEUDO_ELEMENT_SLOT, KeyframeAnimationOptions, animation_creation_order,
    animation_timeline_getter, convert_animation_timeline, css_effect_composition_override,
    effect_timing::EffectTiming, keyframe_effect_pseudo_element, keyframe_effect_style,
    parse_animation_pseudo_element, preserve_css_effect_keyframes, set_animation_timeline_value,
    synchronize_css_effect_composition, update_css_effect_keyframes,
};
use moli_webapi::events::value::construct_native_animation_playback_event;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, node_runtime_and_handle_from_object};
use crate::style_engine::{
    CssAnimationMetadata, CssAnimationPhase, CssAnimationPosition, CssAnimationPseudoElement,
    CssAnimationSample, CssAnimationTiming, ScriptAnimationSample,
};
use crate::util::{get_private_object, get_private_value, set_private_value};

mod css_registry;
pub(crate) mod css_timing;
mod effect_timing;
mod element_registry;
pub(crate) use element_registry::resume_pending_animations_after_adoption;
mod playback;
mod replacement;
mod timeline;
pub(crate) use playback::{animation_playback_document, sample_script_animation_frame};
pub(crate) use replacement::remove_replaced_animations_on_element;
pub(super) use timeline::document_timeline_constructor_callback;
pub(crate) use timeline::publish_document_timeline_sample;

const ANIMATION_MICROTASK_ANIMATION_SLOT: &str = "__moliAnimationMicrotaskAnimation";
const ANIMATION_MICROTASK_TOKEN_SLOT: &str = "__moliAnimationMicrotaskToken";
const ANIMATION_HOLD_TIME_SLOT: &str = "__moliAnimationHoldTime";
const ANIMATION_PLAYBACK_RATE_SLOT: &str = "__moliAnimationPlaybackRate";
const CSS_ANIMATION_TARGET_SLOT: &str = "__moliCssAnimationTarget";
const CSS_ANIMATION_PSEUDO_ELEMENT_SLOT: &str = "__moliCssAnimationPseudoElement";
const CSS_ANIMATION_NAME_SLOT: &str = "__moliCssAnimationName";
const CSS_ANIMATION_INDEX_SLOT: &str = "__moliCssAnimationIndex";
const CSS_ANIMATION_EFFECT_OVERRIDDEN_SLOT: &str = "__moliCssAnimationEffectOverridden";
const CSS_KEYFRAME_EFFECT_SOURCE_SLOT: &str = "__moliCssKeyframeEffectSource";
const CSS_ANIMATION_DELAY_SLOT: &str = "__moliCssAnimationDelay";
const CSS_ANIMATION_ITERATION_DURATION_SLOT: &str = "__moliCssAnimationIterationDuration";
const CSS_ANIMATION_ACTIVE_DURATION_SLOT: &str = "__moliCssAnimationActiveDuration";
const CSS_ANIMATION_PAUSED_SLOT: &str = "__moliCssAnimationPaused";
const CSS_ANIMATION_PLAY_STATE_OVERRIDE_SLOT: &str = "__moliCssAnimationPlayStateOverride";
const CSS_ANIMATION_CANCEL_ELAPSED_SLOT: &str = "__moliCssAnimationCancelElapsed";
const CSS_ANIMATION_SEEK_TIME_SLOT: &str = "__moliCssAnimationSeekTime";
const CSS_ANIMATION_TIMELINE_OVERRIDE_SLOT: &str = "__moliCssAnimationTimelineOverride";
const CSS_TRANSITION_PROPERTY_SLOT: &str = "__moliCssTransitionProperty";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Animation, enumerable)]
struct AnimationPrototypeMethodsDeclaration {
    #[webapi(
        accessor_property,
        getter = animation_timeline_getter,
        setter = animation_timeline_setter
    )]
    timeline: (),
    #[webapi(
        accessor_property,
        getter = animation_current_time_getter,
        setter = animation_current_time_setter
    )]
    current_time: (),
    #[webapi(
        accessor_property,
        getter = animation_playback_rate_getter,
        setter = animation_playback_rate_setter
    )]
    playback_rate: (),
    #[webapi(method, length = 1, callback = animation_update_playback_rate_callback)]
    update_playback_rate: (),
    #[webapi(method, length = 0, callback = animation_play_callback, receiver = false)]
    play: (),
    #[webapi(method, length = 0, callback = animation_pause_callback)]
    pause: (),
    #[webapi(method, length = 0, callback = animation_cancel_callback)]
    cancel: (),
    #[webapi(method, length = 0, callback = animation_finish_callback, receiver = false)]
    finish: (),
    #[webapi(method, length = 0, callback = animation_reverse_callback)]
    reverse: (),
    #[webapi(accessor_property, getter = replacement::replace_state_getter)]
    replace_state: (),
    #[webapi(method, length = 0, callback = replacement::persist_callback)]
    persist: (),
    #[webapi(method, length = 0, callback = animation_commit_styles_callback)]
    commit_styles: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSAnimation, require_prototype)]
struct CssAnimationObjectDeclaration<'s> {
    #[webapi(slot = CSS_ANIMATION_NAME_SLOT)]
    name: v8::Local<'s, v8::String>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSAnimation, enumerable)]
struct CssAnimationPrototypeDeclaration {
    #[webapi(accessor_property, getter = css_animation_metadata_getter, data = v8str(scope, CSS_ANIMATION_NAME_SLOT))]
    animation_name: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSTransition, enumerable)]
struct CssTransitionPrototypeDeclaration {
    #[webapi(accessor_property, getter = css_animation_metadata_getter, data = v8str(scope, CSS_TRANSITION_PROPERTY_SLOT))]
    transition_property: (),
}

fn css_animation_metadata_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated CSS animation receiver validation");
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, receiver, &slot) {
        rv.set(value);
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable)]
struct ElementAnimationPrototypeDeclaration {
    #[webapi(method, length = 1, callback = element_animate_callback)]
    animate: (),
    #[webapi(method, length = 0, callback = element_get_animations_callback)]
    get_animations: (),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "GetAnimationsOptions")]
struct GetAnimationsOptions {
    #[webidl(name = "pseudoElement", nullable, converter = "dom_string")]
    pseudo_element: Option<String>,
    #[webidl(default = false)]
    subtree: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getAnimations")]
struct ElementGetAnimationsArgs {
    #[webidl(dictionary, default = GetAnimationsOptions::default())]
    options: GetAnimationsOptions,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable)]
struct DocumentAnimationPrototypeDeclaration {
    #[webapi(method, length = 0, callback = tree_get_animations_callback)]
    get_animations: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ShadowRoot, enumerable)]
struct ShadowRootAnimationPrototypeDeclaration {
    #[webapi(method, length = 0, callback = tree_get_animations_callback)]
    get_animations: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct AnimationFinishMicrotaskPayloadDeclaration<'s> {
    #[webapi(slot = ANIMATION_MICROTASK_ANIMATION_SLOT)]
    animation: v8::Local<'s, v8::Object>,
    #[webapi(slot = ANIMATION_MICROTASK_TOKEN_SLOT)]
    token: f64,
}

pub(super) fn install_animation_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "Animation" => {
            moli_webapi::animation::install_animation_value_template_bindings(scope, prototype);
            AnimationPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
        }
        "AnimationEffect" => {
            effect_timing::AnimationEffectPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "KeyframeEffect" => {
            moli_webapi::animation::install_value_template_bindings(
                scope,
                template,
                interface_name,
            );
            element_registry::KeyframeEffectTargetDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "CSSAnimation" => {
            CssAnimationPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CSSTransition" => {
            CssTransitionPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Element" => {
            ElementAnimationPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Document" => {
            timeline::DocumentTimelineAttributeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
            DocumentAnimationPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "ShadowRoot" => {
            ShadowRootAnimationPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "AnimationTimeline" => {
            timeline::AnimationTimelinePrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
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
        moli_webapi::animation::animation_constructor_callback(scope, args, rv);
        return;
    }
    let animation = args.this();
    let effect = match effect_timing::convert_effect(
        scope,
        args.get(0),
        webidl::Context::argument("Animation", 1),
    ) {
        Ok(effect) => effect,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let timeline = if args.get(1).is_undefined() {
        timeline::current_document_timeline(scope)
            .map_or_else(|| v8::null(scope).into(), Into::into)
    } else {
        match convert_animation_timeline(
            scope,
            args.get(1),
            webidl::Context::argument("Animation", 2),
        ) {
            Ok(timeline) => timeline,
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    };
    let effect_value = effect.map_or_else(|| v8::null(scope).into(), Into::into);
    initialize_animation_object(scope, animation, effect_value, timeline);
    if let Some(effect) = effect {
        effect_timing::attach(scope, effect, animation);
    }
    rv.set(animation.into());
}

pub(super) fn animation_effect_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = match effect_timing::convert_effect(
        scope,
        args.get(0),
        webidl::Context::member("Animation", "effect"),
    ) {
        Ok(effect) => effect,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    set_animation_effect_value(scope, animation, effect);
    rv.set_undefined();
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
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    let result = playback::play(scope, animation, true);
    finish_script_playback_operation(scope, animation, result, true);
    rv.set_undefined();
}

pub(super) fn animation_pause_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    let result = playback::pause(scope, animation);
    finish_script_playback_operation(scope, animation, result, true);
    rv.set_undefined();
}

pub(super) fn animation_cancel_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    let reset_ready = cancel_animation(scope, animation);
    request_css_animation_sample(scope, animation);
    if reset_ready {
        AnimationPromise::Ready.resolve(scope, animation);
    }
    rv.set_undefined();
}

fn cancel_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    let state = animation_play_state(scope, animation);
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_none() {
        clear_animation_effect_style(scope, animation);
    }
    element_registry::unregister(scope, animation);
    cancel_animation_clock(scope, animation);
    let reset_ready = playback::cancel_task(scope, animation);
    if state != "idle" {
        AnimationPromise::Finished.reject_for_cancel(scope, animation);
        AnimationPromise::Finished.replace(scope, animation);
    }
    set_animation_play_state(scope, animation, "idle");
    bump_animation_finish_token(scope, animation);
    reset_ready
}

pub(super) fn animation_finish_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    let rate = playback::effective_rate(scope, animation);
    let Some(limit) = animation_finish_boundary(scope, animation, rate) else {
        moli_v8_util::throw_dom_exception(
            scope,
            "InvalidStateError",
            "An animation with a zero rate or an unbounded end cannot finish.",
        );
        return;
    };
    playback::apply_pending_rate(scope, animation);
    animation_finish(scope, animation, limit);
    rv.set_undefined();
}

pub(super) fn animation_reverse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    css_registry::synchronize_animation(scope, animation);
    let was_paused = animation_play_state(scope, animation) == "paused";
    let result = playback::reverse(scope, animation);
    let is_paused = animation_play_state(scope, animation) == "paused";
    finish_script_playback_operation(scope, animation, result, was_paused != is_paused);
}

pub(super) fn animation_commit_styles_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if get_private_object(scope, args.this(), ANIMATION_EFFECT_SLOT)
        .is_some_and(|effect| !keyframe_effect_pseudo_element(scope, effect).is_null())
    {
        moli_v8_util::throw_dom_exception(
            scope,
            "NoModificationAllowedError",
            "A pseudo-element has no inline style.",
        );
        return;
    }
    if let Some(target) = get_private_object(scope, args.this(), CSS_ANIMATION_TARGET_SLOT) {
        commit_css_animation_styles(scope, target);
    } else {
        commit_animation_effect_styles(scope, args.this());
    }
    rv.set_undefined();
}

fn element_animate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Element receiver validation");
    let keyframes_context = webidl::Context::argument("Element.animate", 1);
    if args.length() == 0 {
        webidl::throw_error(
            scope,
            &webidl::WebIdlError::missing_required(keyframes_context),
        );
        return;
    }
    let keyframes = args.get(0);
    if let Err(error) = webidl::dictionary_value(keyframes, keyframes_context) {
        webidl::throw_error(scope, &error);
        return;
    }
    let options = match KeyframeAnimationOptions::convert(scope, args.get(1)) {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let Some(context) = target.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some((animation, effect)) = options.construct(scope, target, keyframes, |scope| {
        timeline::element_timeline(scope, target)
    }) else {
        return;
    };
    effect_timing::attach(scope, effect, animation);
    let result = playback::play(scope, animation, true);
    finish_script_playback_operation(scope, animation, result, false);
    rv.set(animation.into());
}

fn element_get_animations_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Element receiver validation");
    let Some(parsed) = webidl::parse_args::<ElementGetAnimationsArgs>(scope, &args) else {
        return;
    };
    let pseudo_context = webidl::Context::member("GetAnimationsOptions", "pseudoElement");
    let Ok(pseudo_element) = parse_animation_pseudo_element(
        scope,
        parsed.options.pseudo_element.as_deref(),
        pseudo_context,
    ) else {
        return;
    };
    let include_descendants = parsed.options.subtree && pseudo_element.is_null();
    let subtree = if include_descendants {
        animations_in_tree(scope, target)
    } else {
        None
    };
    let mut animations = subtree.unwrap_or_else(|| {
        let css = css_animations_for_element(scope, target);
        animations_for_target(scope, target, css)
    });
    if !include_descendants {
        animations.retain(|animation| {
            get_private_object(scope, *animation, ANIMATION_EFFECT_SLOT).is_some_and(|effect| {
                keyframe_effect_pseudo_element(scope, effect).strict_equals(pseudo_element)
            })
        });
    }
    rv.set(animation_query_result(scope, target, animations).into());
}

fn tree_get_animations_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let root = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated animation root receiver validation");
    let animations = animations_in_tree(scope, root).unwrap_or_default();
    rv.set(animation_query_result(scope, root, animations).into());
}

fn animations_in_tree<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    let (runtime_ptr, root_handle) = node_runtime_and_handle_from_object(scope, root).ok()?;
    let targets = crate::native_bridge::element::animation_targets_in_tree(
        unsafe { &*runtime_ptr },
        root_handle,
    );
    let mut observed = Vec::new();
    for (handle, metadata) in targets {
        let bridge = unsafe { &mut *runtime_ptr }.native_bridge_mut();
        let target = if handle == root_handle {
            Some(root)
        } else if metadata.is_empty() {
            bridge.cached_handle_wrapper(scope, handle)
        } else {
            bridge.wrap_handle_for_receiver(scope, runtime_ptr, root, handle)
        };
        if let Some(target) = target {
            let css = synchronize_css_animations(scope, target, &metadata);
            observed.push((target, css));
        }
    }

    // Synchronize all owners first. A CSS animation can target another element.
    Some(
        observed
            .into_iter()
            .flat_map(|(target, css)| animations_for_target(scope, target, css))
            .collect(),
    )
}

fn animations_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    mut css: Vec<v8::Local<'s, v8::Object>>,
) -> Vec<v8::Local<'s, v8::Object>> {
    filter_css_animation_query(scope, target, &mut css);
    css.extend(script_animations_for_element(scope, target, &css));
    css
}

fn animation_query_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
    animations: Vec<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Array> {
    let host = node_runtime_and_handle_from_object(scope, root)
        .ok()
        .map(|(host, _)| host);
    let mut ordered = animations
        .into_iter()
        .map(|animation| {
            let position = host.and_then(|host| css_animation_position(scope, animation, host));
            let order = animation_creation_order(scope, animation);
            (position, order, animation)
        })
        .collect::<Vec<_>>();
    ordered.sort_by(|(left, left_order, _), (right, right_order, _)| {
        let css_order = host.map_or(std::cmp::Ordering::Equal, |host| {
            compare_css_animation_positions(*left, *right, unsafe { &*host })
        });
        css_order.then_with(|| left_order.cmp(right_order))
    });
    let values = ordered
        .into_iter()
        .map(|(_, _, animation)| animation.into())
        .collect::<Vec<_>>();
    v8::Array::new_with_elements(scope, &values)
}

fn filter_css_animation_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    animations: &mut Vec<v8::Local<'s, v8::Object>>,
) {
    if let Some(animation) = animations.first() {
        request_css_animation_sample(scope, *animation);
    }
    animations.retain(|animation| {
        element_registry::effect_target(scope, *animation) == Some(target)
            && animation_is_relevant(scope, *animation)
    });
}

fn animation_is_relevant<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    if replacement::is_removed(scope, animation) {
        return false;
    }
    let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) else {
        return false;
    };
    let Some(time) = read_animation_current_time(scope, animation) else {
        return false;
    };
    let rate = playback::effective_rate(scope, animation);
    EffectTiming::read(scope, effect).is_current_or_in_effect(time, rate)
}

fn script_animations_for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    css_animations: &[v8::Local<'s, v8::Object>],
) -> Vec<v8::Local<'s, v8::Object>> {
    let mut scripted = element_registry::for_element(scope, target);
    scripted.retain(|animation| {
        animation_is_relevant(scope, *animation)
            && !css_animations
                .iter()
                .any(|css_animation| css_animation.strict_equals((*animation).into()))
    });
    scripted
}

pub(crate) fn css_animations_for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, target) else {
        return Vec::new();
    };
    let animations =
        crate::native_bridge::element::active_css_animations(unsafe { &*runtime_ptr }, handle);
    synchronize_css_animations(scope, target, &animations)
}

pub(crate) fn synchronize_css_animations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    animations: &[crate::style_engine::CssAnimationMetadata],
) -> Vec<v8::Local<'s, v8::Object>> {
    // Platform objects belong to the target's realm. The getAnimations Array
    // is created by its caller after leaving this context.
    let Some(context) = target.get_creation_context(scope) else {
        return Vec::new();
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    css_registry::synchronize(scope, target, animations)
}

pub(crate) fn construct_css_animation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    event: css_timing::AnimationEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = animation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let name = v8::Local::<v8::String>::try_from(get_private_value(
        scope,
        animation,
        CSS_ANIMATION_NAME_SLOT,
    )?)
    .ok()?;
    let selector = css_animation_pseudo_element(scope, animation)
        .map_or("", CssAnimationPseudoElement::selector);
    let pseudo = v8str(scope, selector);
    super::events::construct_css_animation_event(
        scope,
        animation,
        name,
        pseudo,
        event.name,
        event.elapsed_time,
    )
}

fn new_css_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    metadata: &CssAnimationMetadata,
    timeline: v8::Local<'s, v8::Value>,
    keyframes: Option<Vec<CssKeyframe>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let name = v8_string(scope, &metadata.name)?;
    let animation = CssAnimationObjectDeclaration::new(name).bind(scope).ok()?;
    let pseudo = metadata.pseudo_element();
    let pseudo_selector = match pseudo {
        Some(pseudo) => {
            let index = v8::Integer::new_from_unsigned(scope, pseudo as u32).into();
            set_private_value(scope, animation, CSS_ANIMATION_PSEUDO_ELEMENT_SLOT, index);
            v8str(scope, pseudo.selector()).into()
        }
        None => v8::null(scope).into(),
    };
    let effect = moli_webapi::animation::new_keyframe_effect_object(
        scope,
        target.into(),
        pseudo_selector,
        v8::null(scope).into(),
    )?;
    if let Some(frames) = keyframes {
        update_css_effect_keyframes(scope, effect, frames);
    }
    initialize_animation_object(scope, animation, effect.into(), timeline);
    effect_timing::attach(scope, effect, animation);
    set_private_value(scope, animation, CSS_ANIMATION_TARGET_SLOT, target.into());
    let order = animation_creation_order(scope, animation);
    let source = v8::Number::new(scope, order as f64).into();
    set_private_value(scope, effect, CSS_KEYFRAME_EFFECT_SOURCE_SLOT, source);
    if scope.get_slot::<AnimationStyleUpdateHook>().is_none() {
        scope.set_slot(AnimationStyleUpdateHook(
            css_registry::synchronize_animation,
        ));
    }
    css_effect_timing(metadata).initialize_css(scope, effect);
    update_css_animation_timing(scope, animation, metadata);
    if pseudo.is_some() {
        element_registry::register(scope, animation);
    }
    Some(animation)
}

fn timeline_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let timeline = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)?;
    timeline::current_time(scope, timeline)
}

pub(crate) fn read_animation_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    if let Some(time) = animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT) {
        return Some(time);
    }
    let start = animation_start_time(scope, animation)?;
    let now = timeline_time(scope, animation)?;
    Some(
        animation_time_slot(scope, animation, CSS_ANIMATION_SEEK_TIME_SLOT)
            .unwrap_or_else(|| (now - start) * animation_playback_rate(scope, animation)),
    )
}

pub(crate) fn animation_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> f64 {
    animation_time_slot(scope, animation, ANIMATION_PLAYBACK_RATE_SLOT).unwrap_or(1.0)
}

pub(crate) fn animation_start_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    animation_time_slot(scope, animation, ANIMATION_START_TIME_SLOT)
}

fn animation_time_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<f64> {
    let value = get_private_value(scope, animation, slot)?;
    value
        .is_number()
        .then(|| value.number_value(scope))
        .flatten()
}

fn set_animation_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    start: Option<f64>,
    hold: Option<f64>,
) {
    for (slot, time) in [
        (ANIMATION_START_TIME_SLOT, start),
        (ANIMATION_HOLD_TIME_SLOT, hold),
    ] {
        let value = match time {
            Some(time) => v8::Number::new(scope, time).into(),
            None => v8::null(scope).into(),
        };
        set_private_value(scope, animation, slot, value);
    }
}

fn start_animation_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    timeline_time: f64,
    current_time: f64,
) {
    let rate = animation_playback_rate(scope, animation);
    if rate == 0.0 {
        set_animation_clock(scope, animation, Some(timeline_time), Some(current_time));
    } else {
        set_animation_clock(
            scope,
            animation,
            Some(timeline_time - current_time / rate),
            None,
        );
    }
}

fn cancel_animation_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if animation_play_state(scope, animation) != "idle" {
        let timeline_time = timeline_time(scope, animation);
        queue_animation_playback_event(
            scope,
            animation,
            "cancel",
            None,
            timeline_time,
            timeline_time,
        );
    }
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some()
        && animation_time_slot(scope, animation, CSS_ANIMATION_CANCEL_ELAPSED_SLOT).is_none()
        && let Some(time) = read_animation_current_time(scope, animation)
        && let Some(timing) = css_animation_event_timing(scope, animation)
    {
        // Preserve the first cancellation until rendering observes the idle
        // phase, even if script restarts or retimes this animation immediately.
        let elapsed = v8::Number::new(scope, timing.active_time(time / 1000.0));
        set_private_value(
            scope,
            animation,
            CSS_ANIMATION_CANCEL_ELAPSED_SLOT,
            elapsed.into(),
        );
    }
    set_animation_clock(scope, animation, None, None);
    take_css_animation_seek_time(scope, animation);
}

pub(crate) fn take_css_animation_cancellation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let elapsed = animation_time_slot(scope, animation, CSS_ANIMATION_CANCEL_ELAPSED_SLOT)?;
    set_private_value(
        scope,
        animation,
        CSS_ANIMATION_CANCEL_ELAPSED_SLOT,
        v8::null(scope).into(),
    );
    Some(elapsed)
}

pub(crate) fn take_css_animation_seek_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let time = animation_time_slot(scope, animation, CSS_ANIMATION_SEEK_TIME_SLOT)?;
    set_private_value(
        scope,
        animation,
        CSS_ANIMATION_SEEK_TIME_SLOT,
        v8::null(scope).into(),
    );
    Some(time)
}

fn animation_timeline_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    let timeline = match convert_animation_timeline(
        scope,
        args.get(0),
        webidl::Context::member("Animation", "timeline"),
    ) {
        Ok(timeline) => timeline,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    css_registry::synchronize_animation(scope, animation);
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some() {
        let overridden = v8::Boolean::new(scope, true).into();
        set_private_value(
            scope,
            animation,
            CSS_ANIMATION_TIMELINE_OVERRIDE_SLOT,
            overridden,
        );
    }
    if update_animation_timeline(scope, animation, timeline) {
        request_css_animation_sample(scope, animation);
        playback::schedule_if_needed(scope, animation);
    }
}

fn update_animation_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    timeline: v8::Local<'s, v8::Value>,
) -> bool {
    let old_document = animation_playback_document(scope, animation);
    let previous_time = read_animation_current_time(scope, animation);
    if !set_animation_timeline_value(scope, animation, timeline) {
        return false;
    }
    if old_document != animation_playback_document(scope, animation)
        && let Some((host, _)) = old_document
    {
        let order = animation_creation_order(scope, animation);
        unsafe { &mut *host }.remove_script_animation_frame(order);
    }
    let start = animation_start_time(scope, animation);
    if start.is_some() {
        set_animation_clock(scope, animation, start, None);
    }
    // An inactive timeline leaves the last explicit seek for animationcancel.
    if timeline_time(scope, animation).is_some() {
        take_css_animation_seek_time(scope, animation);
    }
    playback::update_finished_state(
        scope,
        animation,
        playback::ClockChange::Timeline { previous_time },
    );
    true
}

fn animation_current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = args.this();
    css_registry::synchronize_animation(scope, animation);
    match read_animation_current_time(scope, animation) {
        Some(time) => rv.set_double(time),
        None => rv.set_null(),
    }
}

fn animation_playback_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    rv.set_double(animation_playback_rate(scope, animation));
}

fn animation_playback_rate_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let rate = match webidl::convert::<webidl::Double>(
        scope,
        args.get(0),
        webidl::Context::member("Animation", "playbackRate"),
    ) {
        Ok(rate) => rate.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    css_registry::synchronize_animation(scope, animation);
    set_animation_playback_rate(scope, animation, rate);
}

fn animation_update_playback_rate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let rate = match webidl::convert::<webidl::Double>(
        scope,
        args.get(0),
        webidl::Context::member("Animation", "updatePlaybackRate"),
    ) {
        Ok(rate) => rate.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    css_registry::synchronize_animation(scope, animation);
    playback::update_rate(scope, animation, rate);
}

fn set_animation_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    rate: f64,
) {
    let current_time = read_animation_current_time(scope, animation);
    playback::clear_pending_rate(scope, animation);
    set_private_value(
        scope,
        animation,
        ANIMATION_PLAYBACK_RATE_SLOT,
        v8::Number::new(scope, rate).into(),
    );
    if let Some(current_time) = current_time {
        seek_animation_clock(scope, animation, current_time);
    }
    playback::update_finished_state(
        scope,
        animation,
        playback::ClockChange::Seek { time: current_time },
    );
    request_css_animation_sample(scope, animation);
    playback::schedule_if_needed(scope, animation);
}

fn animation_current_time_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = args.this();
    let value = args.get(0);
    if value.is_null_or_undefined() {
        css_registry::synchronize_animation(scope, animation);
        if read_animation_current_time(scope, animation).is_some() {
            throw_type_error(
                scope,
                "A resolved animation current time cannot be set to null.",
            );
        }
        return;
    }
    let Some(time) = convert_animation_time(scope, value, "currentTime") else {
        return;
    };
    css_registry::synchronize_animation(scope, animation);
    seek_animation_clock(scope, animation, time);
    let seek_time =
        if playback::pending_task(scope, animation) == Some(playback::PendingTask::Pause) {
            playback::apply_pending_rate(scope, animation);
            set_animation_clock(scope, animation, None, Some(time));
            playback::remove_frame(scope, animation);
            playback::complete_task(scope, animation);
            None
        } else {
            Some(time)
        };
    playback::update_finished_state(
        scope,
        animation,
        playback::ClockChange::Seek { time: seek_time },
    );
    request_css_animation_sample(scope, animation);
    playback::schedule_if_needed(scope, animation);
}

fn convert_animation_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) -> Option<f64> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        && web_api_interfaces::CSSNumericValue::is_instance(scope, object)
    {
        let milliseconds =
            css_runtime::css_numeric_to_unit_number(scope, object, &["ms", "number"])?;
        if !milliseconds.is_finite() {
            throw_type_error(scope, "An animation time must be finite.");
            return None;
        }
        return Some(milliseconds);
    }
    match webidl::convert::<webidl::Double>(
        scope,
        value,
        webidl::Context::member("Animation", member),
    ) {
        Ok(time) => Some(time.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

fn seek_animation_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    time: f64,
) {
    let start = animation_start_time(scope, animation);
    let timeline = timeline_time(scope, animation);
    if start.is_some()
        && let Some(now) = timeline
        && animation_playback_rate(scope, animation) != 0.0
        && animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT).is_none()
    {
        start_animation_clock(scope, animation, now, time);
    } else {
        set_animation_clock(scope, animation, timeline.and(start), Some(time));
    }
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some() {
        // Keep a script seek exact through the rest of this turn. The sampled
        // clock resumes from its timeline-relative start on later frames.
        let value = v8::Number::new(scope, time).into();
        set_private_value(scope, animation, CSS_ANIMATION_SEEK_TIME_SLOT, value);
    }
}

pub(crate) fn request_css_animation_sample<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some(target) = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT)
        && let Ok((host_ptr, handle)) = node_runtime_and_handle_from_object(scope, target)
    {
        let samples = css_registry::registered_animations(scope, target)
            .into_iter()
            .filter_map(|animation| {
                let current_time = read_animation_current_time(scope, animation);
                css_animation_style_sample(scope, animation, current_time)
            })
            .collect();
        unsafe { &mut *host_ptr }.record_css_animation_samples_for_node(scope, handle, samples);
    }
}

pub(crate) fn script_animation_samples_for_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    pseudo_element: Option<&style::selector_parser::PseudoElement>,
) -> Vec<ScriptAnimationSample> {
    let mut animations = element_registry::for_node(scope, host_ptr, handle);
    let mut reconciled = false;
    for &animation in &animations {
        if let Some((owner, owner_host, owner_handle)) = css_animation_owner(scope, animation)
            && (owner_host != host_ptr || owner_handle != handle || pseudo_element.is_some())
            && !unsafe { &*owner_host }.css_animation_samples_are_current(owner_handle)
        {
            if let Some(first) = css_animations_for_element(scope, owner).first() {
                request_css_animation_sample(scope, *first);
            }
            reconciled = true;
        }
    }
    if reconciled {
        animations = element_registry::for_node(scope, host_ptr, handle);
    }
    if animations.is_empty() {
        return Vec::new();
    }
    let expected_pseudo = match pseudo_element {
        Some(pseudo) => {
            let selector = cssparser::ToCss::to_css_string(pseudo);
            let Some(value) = v8_string(scope, &selector) else {
                return Vec::new();
            };
            value.into()
        }
        None => v8::null(scope).into(),
    };
    let mut samples: Vec<_> = animations
        .into_iter()
        .filter_map(|animation| {
            let (effect, iteration, progress) = script_animation_progress(scope, animation)?;
            if !keyframe_effect_pseudo_element(scope, effect).strict_equals(expected_pseudo) {
                return None;
            }
            let effect = keyframe_effect_style(scope, effect)?;
            Some(ScriptAnimationSample {
                css_position: css_animation_position(scope, animation, host_ptr),
                progress,
                iteration,
                effect,
            })
        })
        .collect();
    samples.sort_by(|left, right| {
        compare_css_animation_positions(left.css_position, right.css_position, unsafe {
            &*host_ptr
        })
    });
    samples
}

fn css_animation_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, *mut PageScriptHost, DomHandle)> {
    let owner = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT)?;
    let (host, handle) = node_runtime_and_handle_from_object(scope, owner).ok()?;
    Some((owner, host, handle))
}

fn css_animation_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    host: *mut PageScriptHost,
) -> Option<CssAnimationPosition> {
    let (_, owner_host, owner) = css_animation_owner(scope, animation)?;
    (owner_host == host).then(|| CssAnimationPosition {
        owner,
        pseudo_element: css_animation_pseudo_element(scope, animation),
        index: css_animation_index(scope, animation),
    })
}

fn compare_css_animation_positions(
    left: Option<CssAnimationPosition>,
    right: Option<CssAnimationPosition>,
    host: &PageScriptHost,
) -> std::cmp::Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.compare(right, host.dom_host()),
        _ => left.is_none().cmp(&right.is_none()),
    }
}

fn css_animation_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> usize {
    private_number(scope, animation, CSS_ANIMATION_INDEX_SLOT).unwrap_or_default() as usize
}

fn css_animation_pseudo_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<CssAnimationPseudoElement> {
    let index = get_private_value(scope, animation, CSS_ANIMATION_PSEUDO_ELEMENT_SLOT)?;
    CssAnimationPseudoElement::from_index(v8::Local::<v8::Uint32>::try_from(index).ok()?.value())
}

fn has_script_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)
        .is_some_and(|frames| frames.is_array())
}

fn uses_stylesheet_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    animation_order: u64,
) -> bool {
    !has_script_keyframes(scope, effect)
        && private_number(scope, effect, CSS_KEYFRAME_EFFECT_SOURCE_SLOT)
            == Some(animation_order as f64)
}

fn script_keyframe_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    (!effect_targets_stylesheet_element(scope, animation, effect)
        || has_script_keyframes(scope, effect))
    .then_some(effect)
}

fn effect_targets_stylesheet_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(owner) = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT) else {
        return false;
    };
    css_animation_pseudo_element(scope, animation).is_none()
        && keyframe_effect_pseudo_element(scope, effect).is_null()
        && get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) == Some(owner)
}

fn script_animation_progress<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, f64, f64)> {
    if replacement::is_removed(scope, animation) {
        return None;
    }
    let effect = script_keyframe_effect(scope, animation)?;
    let local_time = read_animation_current_time(scope, animation)?;
    let backwards = animation_playback_rate(scope, animation) < 0.0;
    let (iteration, progress) = EffectTiming::read(scope, effect).sample(local_time, backwards)?;
    Some((effect, iteration, progress))
}

fn has_script_animation_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    script_animation_progress(scope, animation).is_some()
}

fn css_animation_style_sample<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    current_time: Option<f64>,
) -> Option<CssAnimationSample> {
    let name =
        get_private_value(scope, animation, CSS_ANIMATION_NAME_SLOT)?.to_rust_string_lossy(scope);
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT);
    let current_time = effect.and(current_time);
    let (timing, script_timing) = css_animation_effect_timing(scope, animation, effect)?;
    let backwards = animation_playback_rate(scope, animation) < 0.0;
    let animation_order = animation_creation_order(scope, animation);
    // The CSS owner still supplies events after script changes its effect.
    // Only the effect created for this animation can use its stylesheet keyframes.
    let uses_stylesheet_keyframes = effect.is_some_and(|effect| {
        uses_stylesheet_keyframes(scope, effect, animation_order)
            && effect_targets_stylesheet_element(scope, animation, effect)
    });
    let effect_progress = if uses_stylesheet_keyframes {
        script_timing.map(|timing| current_time.and_then(|time| timing.progress(time, backwards)))
    } else {
        Some(None)
    };
    let effect_composition = effect
        .filter(|_| uses_stylesheet_keyframes)
        .and_then(|effect| css_effect_composition_override(scope, effect));
    let current_time = current_time.map(|time| time / 1000.0);
    let phase = current_time.map_or(CssAnimationPhase::Idle, |time| {
        timing.phase(time, backwards)
    });
    Some(CssAnimationSample {
        animation_order,
        name,
        index: css_animation_index(scope, animation),
        pseudo_element: css_animation_pseudo_element(scope, animation),
        current_time,
        phase,
        effect_progress,
        effect_composition,
    })
}

pub(crate) fn css_animation_sample_at_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    frame_epoch_ms: f64,
) -> Option<(CssAnimationSample, Option<f64>)> {
    if let Some(timeline) = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)
        && let Some(now) = timeline::sample_for_animation_frame(scope, timeline, frame_epoch_ms)
    {
        playback::sample_css_pending_task(scope, animation, now);
    }
    let mut current_time = read_animation_current_time(scope, animation);
    if css_animation_clock_is_running(scope, animation)
        && let Some(time) = current_time
        && let Some(limit) = reached_animation_finish_limit(scope, animation, time)
    {
        let start = animation_start_time(scope, animation);
        if let Some(token) = finish_animation_clock(scope, animation, start, limit) {
            queue_animation_finish_microtask(scope, animation, token);
        }
        current_time = Some(limit);
    }
    let sample = css_animation_style_sample(scope, animation, current_time)?;
    Some((sample, current_time.map(|time| time / 1000.0)))
}

fn update_css_animation_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    metadata: &CssAnimationMetadata,
) {
    let old = css_animation_timing(scope, animation);
    let timing = metadata.timing;
    let index = v8::Number::new(scope, metadata.index as f64).into();
    set_private_value(scope, animation, CSS_ANIMATION_INDEX_SLOT, index);
    if !css_animation_effect_overridden(scope, animation)
        && let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)
    {
        css_effect_timing(metadata).synchronize_css(scope, effect);
        synchronize_css_effect_composition(scope, effect, metadata.composition);
    }
    if old == Some(timing) {
        return;
    }
    for (slot, seconds) in [
        (CSS_ANIMATION_DELAY_SLOT, timing.delay),
        (
            CSS_ANIMATION_ITERATION_DURATION_SLOT,
            timing.iteration_duration,
        ),
        (CSS_ANIMATION_ACTIVE_DURATION_SLOT, timing.active_duration),
    ] {
        let value = v8::Number::new(scope, seconds).into();
        set_private_value(scope, animation, slot, value);
    }
    let paused = v8::Boolean::new(scope, timing.paused).into();
    set_private_value(scope, animation, CSS_ANIMATION_PAUSED_SLOT, paused);
    // A style change can pause or resume an existing animation, but only
    // script can restart it after cancel().
    if old.is_none_or(|old| {
        old.paused != timing.paused && animation_play_state(scope, animation) != "idle"
    }) && !get_private_value(scope, animation, CSS_ANIMATION_PLAY_STATE_OVERRIDE_SLOT)
        .is_some_and(|value| value.is_true())
    {
        if timing.paused {
            let _ = playback::pause(scope, animation);
        } else {
            let _ = playback::play(scope, animation, false);
        }
    }
}

fn css_effect_timing(metadata: &CssAnimationMetadata) -> EffectTiming {
    EffectTiming::for_css(
        metadata.timing.delay * 1000.0,
        metadata.timing.iteration_duration * 1000.0,
        metadata.iterations,
        metadata.fill,
        metadata.direction,
    )
}

fn css_animation_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<CssAnimationTiming> {
    Some(CssAnimationTiming {
        delay: private_number(scope, animation, CSS_ANIMATION_DELAY_SLOT)?,
        end_delay: 0.0,
        iteration_duration: private_number(
            scope,
            animation,
            CSS_ANIMATION_ITERATION_DURATION_SLOT,
        )?,
        active_duration: private_number(scope, animation, CSS_ANIMATION_ACTIVE_DURATION_SLOT)?,
        paused: get_private_value(scope, animation, CSS_ANIMATION_PAUSED_SLOT)?.is_true(),
    })
}

fn css_animation_effect_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: Option<v8::Local<'s, v8::Object>>,
) -> Option<(CssAnimationTiming, Option<EffectTiming>)> {
    let mut timing = css_animation_timing(scope, animation)?;
    let effect = effect
        .filter(|effect| {
            css_animation_effect_overridden(scope, animation)
                || EffectTiming::uses_script_timing(scope, *effect)
        })
        .map(|effect| EffectTiming::read(scope, effect));
    if let Some(effect) = &effect {
        timing.delay = effect.delay() / 1000.0;
        timing.end_delay = effect.end_delay() / 1000.0;
        timing.iteration_duration = effect.duration() / 1000.0;
        timing.active_duration = effect.active_duration() / 1000.0;
    }
    Some((timing, effect))
}

fn css_animation_effect_overridden<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, animation, CSS_ANIMATION_EFFECT_OVERRIDDEN_SLOT)
        .is_some_and(|value| value.is_true())
}

pub(crate) fn css_animation_event_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<CssAnimationTiming> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT);
    let (timing, _) = css_animation_effect_timing(scope, animation, effect)?;
    if effect.is_some() {
        Some(timing)
    } else {
        // With no effect, zero separates the before and after phases.
        Some(CssAnimationTiming {
            delay: 0.0,
            end_delay: 0.0,
            iteration_duration: 0.0,
            active_duration: 0.0,
            paused: timing.paused,
        })
    }
}

pub(crate) fn css_animation_clock_is_running<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    animation_start_time(scope, animation).is_some()
        && animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT).is_none()
}

fn commit_css_animation_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, target) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(transform) =
        crate::native_bridge::element::active_css_animation_transform_value(runtime, handle)
    else {
        return;
    };
    set_target_style_property(scope, target, "transform", &transform);
}

fn finish_script_playback_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    result: Result<(), &'static str>,
    override_play_state: bool,
) {
    if let Err(message) = result {
        moli_v8_util::throw_dom_exception(scope, "InvalidStateError", message);
        return;
    }
    if override_play_state {
        override_css_animation_play_state(scope, animation);
    }
    request_css_animation_sample(scope, animation);
    playback::schedule_if_needed(scope, animation);
}

fn override_css_animation_play_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some() {
        let value = v8::Boolean::new(scope, true).into();
        set_private_value(
            scope,
            animation,
            CSS_ANIMATION_PLAY_STATE_OVERRIDE_SLOT,
            value,
        );
    }
}

fn queue_animation_finish_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    token: u32,
) {
    let payload = AnimationFinishMicrotaskPayloadDeclaration::new(animation, token as f64)
        .bind(scope)
        .expect("Animation finish microtask payload declaration should bind");
    if let Some(callback) = v8::Function::builder(animation_finish_microtask_callback)
        .data(payload.into())
        .build(scope)
    {
        scope.enqueue_microtask(callback);
    }
}

fn apply_animation_effect_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let Some((target, background_image)) =
        animation_effect_style_property(scope, animation, &["backgroundImage", "background-image"])
    else {
        return;
    };
    set_target_background_image(scope, target, &background_image);
}

fn commit_animation_effect_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    for (target, property, value) in animation_effect_committable_style_properties(scope, animation)
    {
        set_target_style_property(scope, target, property, &value);
    }
}

fn clear_animation_effect_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) else {
        return;
    };
    if !keyframe_effect_pseudo_element(scope, effect).is_null() {
        return;
    }
    let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) else {
        return;
    };
    set_target_background_image(scope, target, "");
}

fn animation_effect_committable_style_properties<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Vec<(v8::Local<'s, v8::Object>, &'static str, String)> {
    // This only extracts supported Web Animations keyframe object members.
    // CSS property canonicalization and value normalization stay in the
    // CSSStyleDeclaration setter reached by set_target_style_property().
    const COMMITTABLE_PROPERTIES: &[(&str, &[&str])] = &[
        ("backgroundImage", &["backgroundImage", "background-image"]),
        ("borderColor", &["borderColor", "border-color"]),
    ];

    let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) else {
        return Vec::new();
    };
    let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) else {
        return Vec::new();
    };
    let Some(keyframes) = get_private_object(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT) else {
        return Vec::new();
    };
    COMMITTABLE_PROPERTIES
        .iter()
        .filter_map(|(property, keyframe_names)| {
            keyframes_style_value(scope, keyframes, keyframe_names)
                .map(|value| (target, *property, value))
        })
        .collect()
}

fn animation_effect_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    keyframe_names: &[&'static str],
) -> Option<(v8::Local<'s, v8::Object>, String)> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    if !keyframe_effect_pseudo_element(scope, effect).is_null() {
        return None;
    }
    let target = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)?;
    let keyframes = get_private_object(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)?;
    let value = keyframes_style_value(scope, keyframes, keyframe_names)?;
    Some((target, value))
}

fn keyframes_style_value(
    scope: &mut v8::PinScope<'_, '_>,
    keyframes: v8::Local<'_, v8::Object>,
    properties: &[&'static str],
) -> Option<String> {
    let mut committed_value = None;

    if let Ok(array) = v8::Local::<v8::Array>::try_from(keyframes) {
        for index in 0..array.length() {
            let Some(frame) = array.get_index(scope, index) else {
                continue;
            };
            let Ok(frame) = v8::Local::<v8::Object>::try_from(frame) else {
                continue;
            };
            for property in properties {
                if let Some(value) = keyframe_property_value(scope, frame, property) {
                    committed_value = Some(value);
                }
            }
        }
    } else {
        for property in properties {
            if let Some(value) = keyframe_property_value(scope, keyframes, property) {
                committed_value = Some(value);
            }
        }
    }
    committed_value
}

fn keyframe_property_value(
    scope: &mut v8::PinScope<'_, '_>,
    frame: v8::Local<'_, v8::Object>,
    property: &'static str,
) -> Option<String> {
    let value = frame.get(scope, v8str(scope, property).into())?;
    if value.is_null_or_undefined() {
        return None;
    }
    if let Ok(values) = v8::Local::<v8::Array>::try_from(value) {
        let mut last = None;
        for index in 0..values.length() {
            let Some(value) = values.get_index(scope, index) else {
                continue;
            };
            if value.is_null_or_undefined() {
                continue;
            }
            if let Some(value) = value.to_string(scope) {
                last = Some(value.to_rust_string_lossy(scope));
            }
        }
        return last;
    }
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
}

fn set_target_background_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    value: &str,
) {
    set_target_style_property(scope, target, "backgroundImage", value);
}

fn set_target_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    property: &str,
    value: &str,
) {
    let Some(style) = target.get(scope, v8str(scope, "style").into()) else {
        return;
    };
    let Ok(style) = v8::Local::<v8::Object>::try_from(style) else {
        return;
    };
    let Some(value) = v8::String::new(scope, value) else {
        return;
    };
    let Some(property) = v8::String::new(scope, property) else {
        return;
    };
    let _ = style.set(scope, property.into(), value.into());
}

fn animation_finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    current_time: f64,
) {
    let mut start = animation_start_time(scope, animation);
    if (start.is_none()
        || animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT).is_none())
        && let Some(timeline) = timeline_time(scope, animation)
    {
        let rate = animation_playback_rate(scope, animation);
        start = Some(timeline - current_time / rate);
    }
    let mut finish_token = finish_animation_clock(scope, animation, start, current_time);
    if finish_token.is_none() && AnimationPromise::Finished.is_pending(scope, animation) {
        // finish() resolves immediately even if a seek already queued notification.
        finish_token = Some(bump_animation_finish_token(scope, animation));
    }
    request_css_animation_sample(scope, animation);
    playback::remove_frame(scope, animation);
    playback::complete_task(scope, animation);
    if finish_token.is_some_and(|token| animation_finish_token(scope, animation) == token) {
        notify_animation_finished(scope, animation, current_time);
    }
}

fn finish_animation_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    start: Option<f64>,
    current_time: f64,
) -> Option<u32> {
    set_animation_clock(scope, animation, start, Some(current_time));
    take_css_animation_seek_time(scope, animation);
    mark_animation_finished(scope, animation)
}

fn mark_animation_finished<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    let token = if animation_play_state(scope, animation) == "finished" {
        None
    } else {
        set_animation_play_state(scope, animation, "finished");
        Some(bump_animation_finish_token(scope, animation))
    };
    if has_script_animation_effect(scope, animation) {
        element_registry::register(scope, animation);
    } else {
        element_registry::unregister(scope, animation);
    }
    token
}

fn notify_animation_finished<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    current_time: f64,
) {
    AnimationPromise::Finished.resolve(scope, animation);
    let timeline_time = timeline_time(scope, animation);
    let rate = animation_playback_rate(scope, animation);
    let scheduled_time = animation_start_time(scope, animation)
        .filter(|_| timeline_time.is_some() && rate != 0.0)
        .map(|start| start + animation_end_time(scope, animation) / rate)
        .filter(|time| !time.is_nan());
    queue_animation_playback_event(
        scope,
        animation,
        "finish",
        Some(current_time),
        timeline_time,
        scheduled_time,
    );
}

fn queue_animation_playback_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    event_type: &'static str,
    current_time: Option<f64>,
    timeline_time: Option<f64>,
    scheduled_time: Option<f64>,
) {
    // Legacy finish() callers can reach the clock with a plain object.
    if !web_api_interfaces::Animation::is_instance(scope, animation) {
        return;
    }
    let Some(context) = animation.get_creation_context(scope) else {
        return;
    };
    let scheduled_time = scheduled_time.map(|time| {
        let origin_time = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)
            .map_or(0.0, |timeline| timeline::origin_time(scope, timeline));
        time + origin_time
    });
    let (host_ptr, document) = match animation_playback_document(scope, animation) {
        Some((host, document)) => (host, Some(document)),
        None => {
            let Some(host) = crate::util::context_host_ptr_from_context_slot(context) else {
                return;
            };
            (host, None)
        }
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(event) =
        construct_native_animation_playback_event(scope, event_type, current_time, timeline_time)
    else {
        return;
    };
    events::mark_event_trusted(scope, event);
    unsafe { &mut *host_ptr }.queue_animation_playback_event(
        scope,
        animation,
        event,
        event_type,
        document,
        scheduled_time,
    );
}

fn animation_end_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> f64 {
    get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)
        .and_then(|effect| private_number(scope, effect, KEYFRAME_EFFECT_END_TIME_SLOT))
        .unwrap_or(0.0)
}

fn animation_finish_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    rate: f64,
) -> Option<f64> {
    if rate < 0.0 {
        return Some(0.0);
    }
    let end = animation_end_time(scope, animation);
    (rate > 0.0 && end.is_finite()).then_some(end)
}

fn reached_animation_finish_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    current_time: f64,
) -> Option<f64> {
    let rate = animation_playback_rate(scope, animation);
    let limit = animation_finish_boundary(scope, animation, rate)?;
    ((rate < 0.0 && current_time <= limit) || (rate > 0.0 && current_time >= limit))
        .then_some(limit)
}

fn animation_finish_microtask_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(animation) = get_private_object(scope, payload, ANIMATION_MICROTASK_ANIMATION_SLOT)
    else {
        return;
    };
    if private_number(scope, payload, ANIMATION_MICROTASK_TOKEN_SLOT)
        == Some(animation_finish_token(scope, animation) as f64)
        && animation_play_state(scope, animation) == "finished"
        && let Some(time) = read_animation_current_time(scope, animation)
    {
        notify_animation_finished(scope, animation, time);
    }
}

fn set_animation_effect_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: Option<v8::Local<'s, v8::Object>>,
) {
    let previous = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT);
    if previous == effect {
        return;
    }
    let is_current = matches!(
        animation_play_state(scope, animation).as_str(),
        "running" | "paused"
    );
    let pending = playback::pending_task(scope, animation).is_some();
    if pending {
        element_registry::set_pending_membership(scope, animation, false);
    }
    element_registry::unregister(scope, animation);
    if let Some(previous) = previous {
        let order = animation_creation_order(scope, animation);
        if uses_stylesheet_keyframes(scope, previous, order) {
            preserve_css_effect_keyframes(scope, previous);
        }
        effect_timing::detach(scope, previous);
    }
    if let Some(effect) = effect {
        effect_timing::attach(scope, effect, animation);
    }
    let value = effect.map_or_else(|| v8::null(scope).into(), Into::into);
    set_private_value(scope, animation, ANIMATION_EFFECT_SLOT, value);
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some() {
        let overridden = v8::Boolean::new(scope, true).into();
        set_private_value(
            scope,
            animation,
            CSS_ANIMATION_EFFECT_OVERRIDDEN_SLOT,
            overridden,
        );
    }
    if pending {
        element_registry::set_pending_membership(scope, animation, true);
    }
    if is_current {
        element_registry::register(scope, animation);
    }
    update_animation_after_effect_change(scope, animation);
}

fn update_animation_after_effect_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let previous_time = read_animation_current_time(scope, animation);
    playback::update_finished_state(
        scope,
        animation,
        playback::ClockChange::Timeline { previous_time },
    );
    request_css_animation_sample(scope, animation);
    playback::schedule_if_needed(scope, animation);
}

fn set_animation_start_time_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let start = if value.is_null_or_undefined() {
        None
    } else {
        let Some(time) = convert_animation_time(scope, value, "startTime") else {
            return;
        };
        Some(time)
    };
    css_registry::synchronize_animation(scope, animation);
    let was_paused = animation_play_state(scope, animation) == "paused";
    let timeline = timeline_time(scope, animation);
    let previous_time = if start.is_none() {
        read_animation_current_time(scope, animation)
    } else {
        None
    };
    playback::apply_pending_rate(scope, animation);
    let hold = if start.is_none() {
        previous_time
    } else if timeline.is_some() && animation_playback_rate(scope, animation) == 0.0 {
        animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT)
    } else {
        None
    };
    set_animation_clock(scope, animation, start, hold);
    take_css_animation_seek_time(scope, animation);
    if was_paused != (start.is_none() && hold.is_some()) {
        override_css_animation_play_state(scope, animation);
    }
    playback::complete_task(scope, animation);
    playback::update_finished_state(scope, animation, playback::ClockChange::Seek { time: None });
    request_css_animation_sample(scope, animation);
    playback::schedule_if_needed(scope, animation);
}

fn animation_play_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> String {
    private_string(scope, animation, ANIMATION_PLAY_STATE_SLOT).unwrap_or_else(|| "idle".to_owned())
}

fn set_animation_play_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    state: &'static str,
) {
    if state != "finished" && animation_play_state(scope, animation) == "finished" {
        bump_animation_finish_token(scope, animation);
        if !AnimationPromise::Finished.is_pending(scope, animation) {
            AnimationPromise::Finished.replace(scope, animation);
        }
    }
    set_private_value(
        scope,
        animation,
        ANIMATION_PLAY_STATE_SLOT,
        v8str(scope, state).into(),
    );
}

fn bump_animation_finish_token<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> u32 {
    let next = animation_finish_token(scope, animation).wrapping_add(1);
    set_private_value(
        scope,
        animation,
        ANIMATION_FINISH_TOKEN_SLOT,
        v8::Number::new(scope, next as f64).into(),
    );
    next
}

fn animation_finish_token<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> u32 {
    private_number(scope, animation, ANIMATION_FINISH_TOKEN_SLOT).unwrap_or(0.0) as u32
}

use crate::util::private_string_property as private_string;

fn private_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<f64> {
    get_private_value(scope, object, slot).and_then(|value| value.number_value(scope))
}
