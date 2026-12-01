//! Animation and KeyframeEffect value state. DOM style updates and animation
//! playback/dispatch stay with the embedding runtime.
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    event_target::{SIMPLE_EVENT_TARGET_LISTENERS_SLOT, simple_object_event_set_handler},
    interfaces as web_api_interfaces,
};
use moli_v8_util::{
    get_private_object, get_private_value, new_intrinsic_interface_instance, set_private_value,
    throw_type_error, v8_string_from_utf16_units, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl::{self as webidl, WebIdlEnumSnapshot};
use style::values::specified::animation::AnimationComposition;

pub mod effect_timing;
mod keyframes;

use effect_timing::{EffectTiming, TimingMembers};
pub use keyframes::{CssKeyframe, StyleKeyframe};

pub const ANIMATION_PLAY_STATE_SLOT: &str = "__moliAnimationPlayState";

const ANIMATION_ID_SLOT: &str = "__moliAnimationId";

const ANIMATION_CREATION_ORDER_SLOT: &str = "__moliAnimationCreationOrder";
static NEXT_ANIMATION_CREATION_ORDER: AtomicU64 = AtomicU64::new(0);

const ANIMATION_READY_SLOT: &str = "__moliAnimationReady";

const ANIMATION_FINISHED_SLOT: &str = "__moliAnimationFinished";

pub const ANIMATION_PENDING_TASK_SLOT: &str = "__moliAnimationPendingTask";

pub const ANIMATION_EFFECT_SLOT: &str = "__moliAnimationEffect";

pub const ANIMATION_TIMELINE_SLOT: &str = "__moliAnimationTimeline";

pub const ANIMATION_START_TIME_SLOT: &str = "__moliAnimationStartTime";

const ANIMATION_ONFINISH_SLOT: &str = "__moliAnimationOnfinish";
const ANIMATION_ONCANCEL_SLOT: &str = "__moliAnimationOncancel";
const ANIMATION_ONREMOVE_SLOT: &str = "__moliAnimationOnremove";

pub const ANIMATION_FINISH_TOKEN_SLOT: &str = "__moliAnimationFinishToken";

pub const KEYFRAME_EFFECT_TARGET_SLOT: &str = "__moliKeyframeEffectTarget";
pub const KEYFRAME_EFFECT_PSEUDO_ELEMENT_SLOT: &str = "__moliKeyframeEffectPseudoElement";

pub const KEYFRAME_EFFECT_KEYFRAMES_SLOT: &str = "__moliKeyframeEffectKeyframes";
pub const KEYFRAME_EFFECT_END_TIME_SLOT: &str = "__moliKeyframeEffectEndTime";
pub const KEYFRAME_EFFECT_ANIMATION_SLOT: &str = "__moliKeyframeEffectAnimation";
const KEYFRAME_EFFECT_CSS_KEYFRAMES_SLOT: &str = "__moliKeyframeEffectCssKeyframes";
const KEYFRAME_EFFECT_COMPOSITE_SLOT: &str = "__moliKeyframeEffectComposite";
const KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT: &str = "__moliKeyframeEffectIterationComposite";
const KEYFRAME_EFFECT_CSS_COMPOSITION_SLOT: &str = "__moliKeyframeEffectCssComposition";

#[derive(Clone, Copy)]
pub struct KeyframeEffectChangeHook(
    pub for<'s> fn(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Object>),
);

#[derive(Clone, Copy)]
pub struct AnimationStyleUpdateHook(
    pub for<'s> fn(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Object>),
);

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

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "KeyframeEffectOptions")]
struct KeyframeEffectOptions {
    #[webidl(inherit)]
    timing: TimingMembers,
    #[webidl(converter = "enum")]
    composite: Option<CompositeOperation>,
    #[webidl(name = "iterationComposite", converter = "enum")]
    iteration_composite: Option<IterationCompositeOperation>,
    #[webidl(name = "pseudoElement", nullable, converter = "dom_string")]
    pseudo_element: Option<String>,
}

impl KeyframeEffectOptions {
    fn convert<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        options: v8::Local<'s, v8::Value>,
        context: webidl::Context,
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(options) {
            return webidl::parse_dictionary_object(scope, object);
        }
        Ok(Self {
            timing: TimingMembers::from_keyframe_options(scope, options, context)?,
            ..Self::default()
        })
    }

    fn prepare<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Value>,
        keyframes: v8::Local<'s, v8::Value>,
        context: webidl::Context,
    ) -> Result<(KeyframeEffectObjectDeclaration<'s>, EffectTiming), webidl::WebIdlError> {
        let pseudo_element = parse_animation_pseudo_element(
            scope,
            self.pseudo_element.as_deref(),
            webidl::Context::member("KeyframeEffectOptions", "pseudoElement"),
        )?;
        let timing = EffectTiming::from_members(self.timing)?;
        let keyframes = keyframes::parse(scope, keyframes, context)?;
        let composite = self.composite.unwrap_or_default();
        let iteration_composite = self.iteration_composite.unwrap_or_default();
        let declaration = KeyframeEffectObjectDeclaration::new(
            target,
            pseudo_element,
            keyframes.into(),
            v8str(scope, composite.snapshot_token()),
            v8str(scope, iteration_composite.snapshot_token()),
        );
        Ok((declaration, timing))
    }
}

pub struct KeyframeAnimationOptions<'s> {
    effect: KeyframeEffectOptions,
    id: Option<webidl::DomString16>,
    timeline: Option<v8::Local<'s, v8::Value>>,
}

impl<'s> KeyframeAnimationOptions<'s> {
    pub fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        options: v8::Local<'s, v8::Value>,
    ) -> Result<Self, webidl::WebIdlError> {
        let effect = KeyframeEffectOptions::convert(
            scope,
            options,
            webidl::Context::argument("Element.animate", 2),
        )?;
        let Ok(object) = v8::Local::<v8::Object>::try_from(options) else {
            return Ok(Self {
                effect,
                id: None,
                timeline: None,
            });
        };
        let id = webidl::optional_member::<webidl::DomString16>(
            scope,
            object,
            "id",
            webidl::Context::member("KeyframeAnimationOptions", "id"),
        )?;
        let context = webidl::Context::member("KeyframeAnimationOptions", "timeline");
        let timeline = webidl::property_result(scope, object, "timeline", context)?
            .filter(|value| !value.is_undefined())
            .map(|value| convert_animation_timeline(scope, value, context))
            .transpose()?;
        Ok(Self {
            effect,
            id,
            timeline,
        })
    }

    pub fn construct(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        keyframes: v8::Local<'s, v8::Value>,
        default_timeline: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>>,
    ) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
        let (declaration, timing) = match self.effect.prepare(
            scope,
            target.into(),
            keyframes,
            webidl::Context::argument("Element.animate", 1),
        ) {
            Ok(effect) => effect,
            Err(error) => {
                webidl::throw_error(scope, &error);
                return None;
            }
        };
        let effect = declaration.bind(scope).ok()?;
        timing.store(scope, effect);
        let timeline = self.timeline.unwrap_or_else(|| {
            default_timeline(scope).map_or_else(|| v8::null(scope).into(), Into::into)
        });
        let animation = new_intrinsic_interface_instance(scope, "Animation")?;
        initialize_animation_object(scope, animation, effect.into(), timeline);
        if let Some(id) = self.id {
            store_animation_id(scope, animation, &id.0);
        }
        Some((animation, effect))
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Animation)]
struct AnimationObjectDeclaration<'s> {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    listeners: (),
    #[webapi(slot = ANIMATION_ID_SLOT, constructor_default = "")]
    id: &'static str,
    #[webapi(slot = ANIMATION_CREATION_ORDER_SLOT)]
    creation_order: f64,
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
    #[webapi(slot = ANIMATION_ONCANCEL_SLOT, init = "null")]
    oncancel: (),
    #[webapi(slot = ANIMATION_ONREMOVE_SLOT, init = "null")]
    onremove: (),
    #[webapi(slot = ANIMATION_FINISH_TOKEN_SLOT, constructor_default)]
    finish_token: f64,
    #[webapi(slot = ANIMATION_READY_SLOT)]
    ready: Option<v8::Local<'s, v8::PromiseResolver>>,
    #[webapi(slot = ANIMATION_FINISHED_SLOT)]
    finished: Option<v8::Local<'s, v8::PromiseResolver>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::KeyframeEffect)]
struct KeyframeEffectObjectDeclaration<'s> {
    #[webapi(slot = KEYFRAME_EFFECT_TARGET_SLOT)]
    target: v8::Local<'s, v8::Value>,
    #[webapi(slot = KEYFRAME_EFFECT_PSEUDO_ELEMENT_SLOT)]
    pseudo_element: v8::Local<'s, v8::Value>,
    #[webapi(slot = KEYFRAME_EFFECT_KEYFRAMES_SLOT)]
    keyframes: v8::Local<'s, v8::Value>,
    #[webapi(slot = KEYFRAME_EFFECT_COMPOSITE_SLOT)]
    composite: v8::Local<'s, v8::String>,
    #[webapi(slot = KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT)]
    iteration_composite: v8::Local<'s, v8::String>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
struct KeyframeEffectPrototypeDeclaration {
    #[webapi(method, length = 0, callback = keyframe_effect_get_keyframes_callback)]
    get_keyframes: (),

    #[webapi(method, length = 1, callback = keyframe_effect_set_keyframes_callback, receiver = false)]
    set_keyframes: (),

    #[webapi(accessor_property, getter = keyframe_effect_composite_getter, setter = keyframe_effect_composite_setter)]
    composite: (),

    #[webapi(accessor_property, getter = keyframe_effect_iteration_composite_getter, setter = keyframe_effect_iteration_composite_setter)]
    iteration_composite: (),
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
        getter = animation_onfinish_getter,
        setter = animation_onfinish_setter
    )]
    onfinish: (),
    #[webapi(
        accessor_property,
        getter = animation_oncancel_getter,
        setter = animation_oncancel_setter
    )]
    oncancel: (),
    #[webapi(
        accessor_property,
        getter = animation_onremove_getter,
        setter = animation_onremove_setter
    )]
    onremove: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Animation, enumerable)]
struct StandaloneAnimationTimelineDeclaration {
    #[webapi(
        accessor_property,
        getter = animation_timeline_getter,
        setter = animation_timeline_setter
    )]
    timeline: (),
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
        .unwrap_or_else(|| v8str(scope, "").into());
    rv.set(id);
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
    let id = match webidl::convert::<webidl::DomString16>(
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
    store_animation_id(scope, args.this(), &id);
}

fn store_animation_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    id: &[u16],
) {
    if let Some(id) = v8_string_from_utf16_units(scope, id) {
        set_private_value(scope, animation, ANIMATION_ID_SLOT, id.into());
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

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "KeyframeEffect")]
struct KeyframeEffectConstructorArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::Element)]
    target: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required)]
    keyframes: v8::Local<'s, v8::Value>,
}

pub fn keyframe_effect_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    construct_keyframe_effect(scope, args, rv, false);
}

pub fn dom_keyframe_effect_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    construct_keyframe_effect(scope, args, rv, true);
}

fn construct_keyframe_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    validate_dom_arguments: bool,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'KeyframeEffect': Please use the 'new' operator.",
        );
        return;
    }
    let source = args.get(0).try_cast::<v8::Object>().ok().filter(|&source| {
        args.length() == 1 && web_api_interfaces::KeyframeEffect::is_instance(scope, source)
    });
    let (declaration, timing) = if let Some(source) = source {
        let Some(source) = moli_webapi_declare::web_api_object_target(scope, source) else {
            return;
        };
        update_style_for_keyframe_effect(scope, source);
        let frames =
            read_effect_keyframes(scope, source).map_or_else(|| v8::null(scope).into(), Into::into);
        let declaration = KeyframeEffectObjectDeclaration::new(
            animation_slot_value(scope, source, KEYFRAME_EFFECT_TARGET_SLOT),
            keyframe_effect_pseudo_element(scope, source),
            frames,
            read_composite_mode(scope, source, KEYFRAME_EFFECT_COMPOSITE_SLOT),
            read_composite_mode(scope, source, KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT),
        );
        (declaration, EffectTiming::read(scope, source))
    } else {
        let frames_context = webidl::Context::argument("KeyframeEffect", 2);
        let (target, keyframes) = if validate_dom_arguments {
            let Some(parsed) = webidl::parse_args::<KeyframeEffectConstructorArgs>(scope, &args)
            else {
                return;
            };
            if let Err(error) = webidl::dictionary_value(parsed.keyframes, frames_context) {
                webidl::throw_error(scope, &error);
                return;
            }
            (
                parsed
                    .target
                    .map_or_else(|| v8::null(scope).into(), Into::into),
                parsed.keyframes,
            )
        } else {
            (args.get(0), args.get(1))
        };
        match KeyframeEffectOptions::convert(
            scope,
            args.get(2),
            webidl::Context::argument("KeyframeEffect", 3),
        )
        .and_then(|options| options.prepare(scope, target, keyframes, frames_context))
        {
            Ok(effect) => effect,
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    };
    declaration
        .initialize(scope, args.this())
        .expect("KeyframeEffect declaration should initialize object");
    timing.store(scope, args.this());
    rv.set(args.this().into());
}

pub fn new_keyframe_effect_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    pseudo_element: v8::Local<'s, v8::Value>,
    keyframes: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let replace = v8str(scope, "replace");
    let effect =
        KeyframeEffectObjectDeclaration::new(target, pseudo_element, keyframes, replace, replace)
            .bind(scope)
            .ok()?;
    EffectTiming::default().store(scope, effect);
    Some(effect)
}

fn keyframe_effect_get_keyframes_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    if let Some(frames) = read_effect_keyframes(scope, effect) {
        if let Some(snapshot) = keyframes::snapshot(scope, frames) {
            rv.set(snapshot.into());
        }
    } else {
        rv.set(v8::Array::new(scope, 0).into());
    }
}

fn read_effect_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    update_style_for_keyframe_effect(scope, effect);
    stored_effect_keyframes(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)
        .or_else(|| stored_effect_keyframes(scope, effect, KEYFRAME_EFFECT_CSS_KEYFRAMES_SLOT))
}

fn stored_effect_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<v8::Local<'s, v8::Array>> {
    v8::Local::<v8::Array>::try_from(get_private_value(scope, effect, slot)?).ok()
}

pub fn update_css_effect_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    frames: Vec<CssKeyframe>,
) {
    if let Some(frames) = keyframes::store_css_frames(scope, frames) {
        set_private_value(
            scope,
            effect,
            KEYFRAME_EFFECT_CSS_KEYFRAMES_SLOT,
            frames.into(),
        );
    }
}

pub fn preserve_css_effect_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) {
    if let Some(frames) = stored_effect_keyframes(scope, effect, KEYFRAME_EFFECT_CSS_KEYFRAMES_SLOT)
    {
        set_private_value(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT, frames.into());
    }
}

fn keyframe_effect_set_keyframes_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = webidl::Context::argument("KeyframeEffect.setKeyframes", 1);
    if args.length() == 0 {
        webidl::throw_error(scope, &webidl::WebIdlError::missing_required(context));
        return;
    }
    match keyframes::parse(scope, args.get(0), context) {
        Ok(frames) => {
            let effect = args.this();
            set_private_value(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT, frames.into());
            if let Some(hook) = scope.get_slot::<KeyframeEffectChangeHook>().copied() {
                (hook.0)(scope, effect);
            }
        }
        Err(error) => webidl::throw_error(scope, &error),
    }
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

pub fn synchronize_css_effect_composition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    composition: AnimationComposition,
) {
    let value = v8str(
        scope,
        match composition {
            AnimationComposition::Replace => "replace",
            AnimationComposition::Add => "add",
            AnimationComposition::Accumulate => "accumulate",
        },
    )
    .into();
    // An assignment to effect.composite survives unrelated style changes.
    if get_private_value(scope, effect, KEYFRAME_EFFECT_CSS_COMPOSITION_SLOT)
        .is_some_and(|original| original.strict_equals(value))
    {
        return;
    }
    set_private_value(scope, effect, KEYFRAME_EFFECT_CSS_COMPOSITION_SLOT, value);
    set_private_value(scope, effect, KEYFRAME_EFFECT_COMPOSITE_SLOT, value);
}

pub fn css_effect_composition_override<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<AnimationComposition> {
    let css_composition = get_private_value(scope, effect, KEYFRAME_EFFECT_CSS_COMPOSITION_SLOT)?;
    let composition = get_private_value(scope, effect, KEYFRAME_EFFECT_COMPOSITE_SLOT)?;
    if composition.strict_equals(css_composition) {
        return None;
    }
    style_composition(&composition.to_rust_string_lossy(scope))
}

pub struct KeyframeEffectStyle {
    pub keyframes: Vec<StyleKeyframe>,
    pub accumulate_iterations: bool,
}

pub fn keyframe_effect_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<KeyframeEffectStyle> {
    let frames = stored_effect_keyframes(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)
        .or_else(|| stored_effect_keyframes(scope, effect, KEYFRAME_EFFECT_CSS_KEYFRAMES_SLOT))?;
    let composite = read_composite_mode(scope, effect, KEYFRAME_EFFECT_COMPOSITE_SLOT);
    let composite = style_composition(&composite.to_rust_string_lossy(scope))
        .unwrap_or(AnimationComposition::Replace);
    let keyframes = keyframes::style_keyframes(scope, frames, composite);
    if keyframes.is_empty() {
        return None;
    }
    let iteration_composite =
        read_composite_mode(scope, effect, KEYFRAME_EFFECT_ITERATION_COMPOSITE_SLOT);
    Some(KeyframeEffectStyle {
        keyframes,
        accumulate_iterations: iteration_composite.to_rust_string_lossy(scope) == "accumulate",
    })
}

pub fn parse_animation_pseudo_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selector: Option<&str>,
    context: webidl::Context,
) -> Result<v8::Local<'s, v8::Value>, webidl::WebIdlError> {
    let Some(selector) = selector else {
        return Ok(v8::null(scope).into());
    };
    let url =
        style::stylesheets::UrlExtraData::from(url::Url::parse("about:blank").expect("static URL"));
    if let Ok(selectors) =
        style::selector_parser::SelectorParser::parse_author_origin_no_namespace(selector, &url)
        && let [selector] = selectors.slice()
        // Stylo stores the implicit originating-element combinator as well.
        && selector.iter_raw_match_order().len() == 2
        && let Some(pseudo) = selector.pseudo_element()
    {
        let selector = cssparser::ToCss::to_css_string(pseudo);
        return v8::String::new(scope, &selector)
            .map(Into::into)
            .ok_or_else(|| webidl::WebIdlError::cannot_convert(context, "CSSOMString"));
    }
    moli_v8_util::throw_dom_exception(
        scope,
        "SyntaxError",
        "The pseudo-element selector is invalid.",
    );
    Err(webidl::WebIdlError::pending_exception(context))
}

pub fn keyframe_effect_pseudo_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    animation_slot_value(scope, effect, KEYFRAME_EFFECT_PSEUDO_ELEMENT_SLOT)
}

fn style_composition(token: &str) -> Option<AnimationComposition> {
    match token {
        "replace" => Some(AnimationComposition::Replace),
        "add" => Some(AnimationComposition::Add),
        "accumulate" => Some(AnimationComposition::Accumulate),
        _ => None,
    }
}

fn keyframe_effect_composite_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    update_style_for_keyframe_effect(scope, effect);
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
        Ok(mode) => {
            let affects_css_composition = slot == KEYFRAME_EFFECT_COMPOSITE_SLOT
                && get_private_value(scope, effect, KEYFRAME_EFFECT_CSS_COMPOSITION_SLOT).is_some();
            if affects_css_composition {
                update_style_for_keyframe_effect(scope, effect);
            }
            let value = v8str(scope, mode.0.snapshot_token()).into();
            set_private_value(scope, effect, slot, value);
            if affects_css_composition
                && let Some(hook) = scope.get_slot::<KeyframeEffectChangeHook>().copied()
            {
                (hook.0)(scope, effect);
            }
        }
        Err(error) => webidl::throw_error(scope, &error),
    }
}

fn update_style_for_keyframe_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) {
    if let Some(hook) = scope.get_slot::<AnimationStyleUpdateHook>().copied()
        && let Some(animation) = get_private_object(scope, effect, KEYFRAME_EFFECT_ANIMATION_SLOT)
    {
        (hook.0)(scope, animation);
    }
}

pub fn initialize_animation_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Value>,
    timeline: v8::Local<'s, v8::Value>,
) {
    let creation_order = NEXT_ANIMATION_CREATION_ORDER.fetch_add(1, Ordering::Relaxed);
    let ready = v8::PromiseResolver::new(scope);
    let finished = v8::PromiseResolver::new(scope);
    AnimationObjectDeclaration::new(creation_order as f64, effect, timeline, ready, finished)
        .initialize(scope, animation)
        .expect("Animation declaration should initialize object");
    if let Some(ready) = ready {
        let _ = ready.resolve(scope, animation.into());
    }
}

pub fn animation_creation_order<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> u64 {
    get_private_value(scope, animation, ANIMATION_CREATION_ORDER_SLOT)
        .and_then(|value| value.number_value(scope))
        .unwrap_or_default() as u64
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

fn animation_with_current_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> v8::Local<'s, v8::Object> {
    let animation = args.this();
    if let Some(hook) = scope.get_slot::<AnimationStyleUpdateHook>().copied() {
        (hook.0)(scope, animation);
    }
    animation
}

fn animation_play_state_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    rv.set(animation_play_state_value(scope, animation));
}

fn animation_pending_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    rv.set_bool(
        get_private_value(scope, animation, ANIMATION_PENDING_TASK_SLOT)
            .is_some_and(|value| !value.is_null_or_undefined()),
    );
}

fn animation_ready_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    if let Some(resolver) = AnimationPromise::Ready.resolver(scope, animation) {
        rv.set(resolver.get_promise(scope).into());
    }
}

fn animation_finished_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    if let Some(resolver) = AnimationPromise::Finished.resolver(scope, animation) {
        rv.set(resolver.get_promise(scope).into());
    }
}

pub fn animation_effect_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    rv.set(animation_slot_value(
        scope,
        animation,
        ANIMATION_EFFECT_SLOT,
    ));
}

pub fn animation_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    rv.set(animation_slot_value(
        scope,
        animation,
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

fn animation_oncancel_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    rv.set(animation_slot_value(
        scope,
        animation,
        ANIMATION_ONCANCEL_SLOT,
    ));
}

fn animation_onremove_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    rv.set(animation_slot_value(
        scope,
        animation,
        ANIMATION_ONREMOVE_SLOT,
    ));
}

pub fn animation_start_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = animation_with_current_style(scope, &args);
    rv.set(animation_slot_value(
        scope,
        animation,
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

#[derive(Clone, Copy)]
pub enum AnimationPromise {
    Ready,
    Finished,
}

impl AnimationPromise {
    fn slot(self) -> &'static str {
        match self {
            Self::Ready => ANIMATION_READY_SLOT,
            Self::Finished => ANIMATION_FINISHED_SLOT,
        }
    }

    fn resolver<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::PromiseResolver>> {
        let value = get_private_value(scope, animation, self.slot())?;
        let resolver = v8::Local::<v8::Object>::try_from(value).ok()?;
        // Both private slots are written only with native PromiseResolvers.
        Some(unsafe { v8::Local::cast_unchecked(resolver) })
    }

    pub fn replace<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) {
        if let Some(context) = animation.get_creation_context(scope) {
            let scope = &mut v8::ContextScope::new(scope, context);
            if let Some(resolver) = v8::PromiseResolver::new(scope) {
                set_private_value(scope, animation, self.slot(), resolver.into());
            }
        }
    }

    pub fn resolve<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) {
        if let Some(context) = animation.get_creation_context(scope) {
            let scope = &mut v8::ContextScope::new(scope, context);
            if let Some(resolver) = self.resolver(scope, animation) {
                let _ = resolver.resolve(scope, animation.into());
            }
        }
    }

    pub fn enqueue_resolution<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) {
        let Some(context) = animation.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let Some(resolver) = self.resolver(scope, animation) else {
            return;
        };
        let data = v8::Array::new_with_elements(scope, &[resolver.into(), animation.into()]);
        if let Some(callback) = v8::Function::builder(resolve_animation_promise_microtask)
            .data(data.into())
            .build(scope)
        {
            scope.enqueue_microtask(callback);
        }
    }

    pub fn is_pending<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.resolver(scope, animation).is_some_and(|resolver| {
            resolver.get_promise(scope).state() == v8::PromiseState::Pending
        })
    }

    pub fn reject_for_cancel<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) {
        if let Some(context) = animation.get_creation_context(scope) {
            let scope = &mut v8::ContextScope::new(scope, context);
            if let Some(resolver) = self.resolver(scope, animation) {
                let promise = resolver.get_promise(scope);
                if promise.state() == v8::PromiseState::Pending {
                    promise.mark_as_handled();
                    let reason = crate::dom_exception::new_dom_exception_value(
                        scope,
                        "The animation was canceled.",
                        "AbortError",
                    );
                    let _ = resolver.reject(scope, reason);
                }
            }
        }
    }
}

fn resolve_animation_promise_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Ok(data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let (Some(resolver), Some(animation)) = (data.get_index(scope, 0), data.get_index(scope, 1))
    {
        // The native payload captures the resolver for this particular task.
        let resolver = unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(resolver) };
        let _ = resolver.resolve(scope, animation);
    }
}

pub fn install_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "Animation" => {
            install_animation_value_template_bindings(scope, prototype);
            StandaloneAnimationTimelineDeclaration::initialize_prototype_template(scope, prototype);
        }
        "KeyframeEffect" => {
            KeyframeEffectPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => (),
    }
}

pub fn install_animation_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    AnimationValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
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

fn animation_oncancel_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    simple_object_event_set_handler(
        scope,
        animation,
        "cancel",
        ANIMATION_ONCANCEL_SLOT,
        args.get(0),
    );
}

fn animation_onremove_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    simple_object_event_set_handler(
        scope,
        animation,
        "remove",
        ANIMATION_ONREMOVE_SLOT,
        args.get(0),
    );
}

pub fn set_animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    let value = if value.is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        value
    };
    if get_private_value(scope, animation, ANIMATION_TIMELINE_SLOT)
        .is_some_and(|previous| previous.strict_equals(value))
    {
        return false;
    }
    set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
    true
}

pub fn convert_animation_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: webidl::Context,
) -> Result<v8::Local<'s, v8::Value>, webidl::WebIdlError> {
    if value.is_null_or_undefined() {
        return Ok(v8::null(scope).into());
    }
    webidl::convert_with_options::<webidl::InterfaceObject>(
        scope,
        value,
        context,
        &webidl::InterfaceOptions {
            name: web_api_interfaces::AnimationTimeline::NAME,
            brand_check: web_api_interfaces::AnimationTimeline::is_instance,
        },
    )
    .map(|object| object.0.into())
}
