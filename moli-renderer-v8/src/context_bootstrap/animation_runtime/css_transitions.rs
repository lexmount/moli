use moli_webapi::animation::effect_timing::EffectPhase;
use style::{
    animation::{AnimationState, Transition},
    properties::{ComputedValues, animated_properties::AnimationValue},
    values::specified::animation::TransitionBehavior,
};
use style_traits::ToCss;

use super::*;

const CSS_TRANSITION_OWNER_SLOT: &str = "__moliCssTransitionOwner";
const CSS_TRANSITION_PSEUDO_ELEMENT_SLOT: &str = "__moliCssTransitionPseudoElement";
const CSS_TRANSITION_CANCEL_TIME_SLOT: &str = "__moliCssTransitionCancelTime";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSTransition, require_prototype)]
struct CssTransitionObjectDeclaration<'s> {
    #[webapi(slot = CSS_TRANSITION_PROPERTY_SLOT)]
    property: v8::Local<'s, v8::String>,
}

pub(crate) fn owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, animation, CSS_TRANSITION_OWNER_SLOT)
}

pub(crate) fn pseudo_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<CssAnimationPseudoElement> {
    let index = animation_time_slot(scope, animation, CSS_TRANSITION_PSEUDO_ELEMENT_SLOT)?;
    CssAnimationPseudoElement::from_index(index as u32)
}

fn pseudo_selector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pseudo: Option<CssAnimationPseudoElement>,
) -> v8::Local<'s, v8::Value> {
    match pseudo {
        Some(pseudo) => v8str(scope, pseudo.selector()).into(),
        None => v8::null(scope).into(),
    }
}

pub(crate) fn style_change_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let timeline = timeline::element_timeline(scope, target)?;
    timeline::current_time(scope, timeline).map(|milliseconds| milliseconds / 1000.0)
}

pub(crate) fn synchronize_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    model: &mut Transition,
    now: f64,
) {
    if let Some(time) = read_animation_current_time(scope, animation) {
        model.start_time = now + model.delay - time / 1000.0;
        model.state = if animation_play_state(scope, animation) == "finished" {
            AnimationState::Finished
        } else {
            AnimationState::Running
        };
    } else {
        model.state = AnimationState::Canceled;
    }
}

pub(crate) fn displayed_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
    pseudo: Option<CssAnimationPseudoElement>,
) -> Option<ScriptAnimationSample> {
    let (effect, iteration, progress) = script_animation_progress(scope, animation)?;
    let selector = pseudo_selector(scope, pseudo);
    if get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) != Some(target)
        || !keyframe_effect_pseudo_element(scope, effect).strict_equals(selector)
    {
        return None;
    }
    Some(ScriptAnimationSample {
        css_position: None,
        progress,
        iteration,
        effect: keyframe_effect_style(scope, effect)?,
    })
}

pub(crate) fn base_effects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: *mut PageScriptHost,
    handle: DomHandle,
    pseudo: Option<CssAnimationPseudoElement>,
) -> Vec<ScriptAnimationSample> {
    let mut animations = element_registry::for_node(scope, host, handle);
    animations.retain(|animation| owner(scope, *animation).is_none());
    let selector = pseudo_selector(scope, pseudo);
    collect_script_animation_samples(scope, host, animations, selector)
}

pub(crate) fn new_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    styled_target: (&ComputedValues, Option<CssAnimationPseudoElement>),
    model: &mut Transition,
    from: AnimationValue,
    replaced: Option<(&Transition, &EffectTiming)>,
    now: f64,
) -> Option<(v8::Local<'s, v8::Object>, EffectTiming)> {
    let (style, pseudo) = styled_target;
    let context = target.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let id = model.property_animation.property_id();
    let property = id.to_css_string();
    let index = style
        .transition_properties()
        .filter(|entry| entry.property.as_borrowed().to_physical(style.writing_mode) == id)
        .last()?
        .index;
    let ui = style.get_ui();
    let easing = ui.transition_timing_function_mod(index).to_css_string();
    let to = AnimationValue::from_computed_values(id, style)?;
    if from == to
        || (ui.transition_behavior_mod(index) != TransitionBehavior::AllowDiscrete
            && !from.interpolable_with(&to))
    {
        return None;
    }
    if let Some((previous, timing)) = replaced
        && previous.reversing_adjusted_start_value == to
    {
        // The original timing drives the reversal even if script changed the effect.
        let local_time = (now + previous.delay - previous.start_time) * 1000.0;
        let (_, progress) =
            timing.sample_including_endpoints(local_time.min(timing.end_time()), false)?;
        let previous_factor = previous.reversing_shortening_factor;
        let factor = (progress * previous_factor + (1.0 - previous_factor))
            .abs()
            .clamp(0.0, 1.0);
        model.reversing_shortening_factor = factor;
        model.property_animation.duration =
            f64::from(ui.transition_duration_mod(index).seconds()) * factor;
        if model.delay < 0.0 {
            model.delay *= factor;
        }
        model.start_time = now + model.delay;
    } else {
        model.reversing_adjusted_start_value = from.clone();
    }
    let animation = CssTransitionObjectDeclaration::new(v8_string(scope, &property)?)
        .bind(scope)
        .ok()?;
    let timeline = timeline::element_timeline(scope, target)?;
    let selector = pseudo_selector(scope, pseudo);
    let options = v8::null(scope).into();
    let effect = moli_webapi::animation::new_keyframe_effect_object(
        scope,
        target.into(),
        selector,
        options,
    )?;
    let frames = [(0.0, from), (1.0, to)]
        .into_iter()
        .map(|(offset, value)| {
            let mut css = String::new();
            value.uncompute().to_css(&mut css).ok()?;
            Some(CssKeyframe {
                offset,
                easing: "linear".to_owned(),
                composite: None,
                declarations: vec![(property.clone(), css)],
            })
        })
        .collect::<Option<Vec<_>>>()?;
    update_css_effect_keyframes(scope, effect, frames);
    let timing = EffectTiming::for_css_transition(
        model.delay * 1000.0,
        model.property_animation.duration * 1000.0,
        easing,
    );
    timing.initialize_css(scope, effect);
    initialize_animation_object(scope, animation, effect.into(), timeline.into());
    effect_timing::attach(scope, effect, animation);
    set_private_value(scope, animation, CSS_TRANSITION_OWNER_SLOT, target.into());
    if let Some(pseudo) = pseudo {
        let index = v8::Integer::new_from_unsigned(scope, pseudo as u32).into();
        set_private_value(scope, animation, CSS_TRANSITION_PSEUDO_ELEMENT_SLOT, index);
    }
    if scope.get_slot::<AnimationStyleUpdateHook>().is_none() {
        scope.set_slot(AnimationStyleUpdateHook(
            css_registry::synchronize_animation,
        ));
    }
    playback::play(scope, animation, true).ok()?;
    playback::schedule_if_needed(scope, animation);
    request_sample(scope, animation);
    Some((animation, timing))
}

pub(crate) fn disassociate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    let reset_ready = cancel_animation(scope, animation);
    set_private_value(
        scope,
        animation,
        CSS_TRANSITION_OWNER_SLOT,
        v8::null(scope).into(),
    );
    reset_ready
}

pub(crate) fn enqueue_canceled_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    // Resolving the promise can read an author-defined then property. Let the
    // ongoing DOM mutation or style observation finish before running script.
    AnimationPromise::Ready.enqueue_resolution(scope, animation);
}

pub(super) fn request_sample<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some(target) = owner(scope, animation)
        && let Ok((host, handle)) = node_runtime_and_handle_from_object(scope, target)
    {
        unsafe { &mut *host }.queue_css_animation_events_for_node(scope, handle);
    }
}

pub(super) fn record_cancellation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if owner(scope, animation).is_some()
        && let Some(time) = read_animation_current_time(scope, animation)
    {
        let timing = transition_timing(scope, animation);
        let elapsed = (time - timing.delay()).clamp(0.0, timing.active_duration());
        let value = v8::Number::new(scope, elapsed);
        set_private_value(
            scope,
            animation,
            CSS_TRANSITION_CANCEL_TIME_SLOT,
            value.into(),
        );
        request_sample(scope, animation);
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum TransitionPhase {
    #[default]
    Idle,
    Pending,
    Before,
    Active,
    After,
}

pub(crate) struct TransitionEvent {
    pub name: &'static str,
    pub elapsed_time: f64,
    pub scheduled_time: Option<f64>,
}

pub(crate) struct TransitionSample {
    pub phase: TransitionPhase,
    pub needs_frame: bool,
    pub events: Vec<TransitionEvent>,
}

fn transition_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> EffectTiming {
    get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)
        .map(|effect| EffectTiming::read(scope, effect))
        .unwrap_or_default()
}

pub(crate) fn sample<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    previous: TransitionPhase,
) -> TransitionSample {
    use TransitionPhase::*;
    let pending = playback::pending_task(scope, animation).is_some();
    let time = read_animation_current_time(scope, animation);
    let timing = transition_timing(scope, animation);
    let rate = animation_playback_rate(scope, animation);
    let has_effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT).is_some();
    let phase = match time {
        None => Idle,
        Some(time) if !has_effect => {
            if time < 0.0 {
                Before
            } else {
                After
            }
        }
        Some(_) if pending && matches!(previous, Idle | Pending) => Pending,
        Some(time) => match timing.phase(time, rate < 0.0, false) {
            EffectPhase::Before => Before,
            EffectPhase::Active => Active,
            EffectPhase::After => After,
        },
    };
    let cancel_time = animation_time_slot(scope, animation, CSS_TRANSITION_CANCEL_TIME_SLOT);
    if cancel_time.is_some() {
        set_private_value(
            scope,
            animation,
            CSS_TRANSITION_CANCEL_TIME_SLOT,
            v8::null(scope).into(),
        );
    }
    let interval_start = (-timing.delay()).clamp(0.0, timing.active_duration());
    let interval_end = (timing.end_time() - timing.delay()).clamp(0.0, timing.active_duration());
    let start_time = animation_start_time(scope, animation);
    let event = |name, time: f64| TransitionEvent {
        name,
        // Clamping an interval endpoint can leave a negative zero.
        elapsed_time: time.abs() / 1000.0,
        scheduled_time: start_time
            .filter(|_| rate != 0.0)
            .map(|start| start + (timing.delay() + time) / rate),
    };
    let was_canceled = cancel_time.is_some();
    let before_sample = if was_canceled { Idle } else { previous };
    let mut events = match (before_sample, phase) {
        (Idle, Pending | Before) => vec![event("transitionrun", interval_start)],
        (Idle, Active) => vec![
            event("transitionrun", interval_start),
            event("transitionstart", interval_start),
        ],
        (Idle, After) => vec![
            event("transitionrun", interval_start),
            event("transitionstart", interval_start),
            event("transitionend", interval_end),
        ],
        (Pending | Before, Active) => vec![event("transitionstart", interval_start)],
        (Pending | Before, After) => vec![
            event("transitionstart", interval_start),
            event("transitionend", interval_end),
        ],
        (Active, After) => vec![event("transitionend", interval_end)],
        (Active, Before) => vec![event("transitionend", interval_start)],
        (After, Active) => vec![event("transitionstart", interval_end)],
        (After, Before) => vec![
            event("transitionstart", interval_end),
            event("transitionend", interval_start),
        ],
        _ => Vec::new(),
    };
    if matches!(previous, Pending | Before | Active) && (was_canceled || phase == Idle) {
        events.insert(
            0,
            TransitionEvent {
                name: "transitioncancel",
                elapsed_time: cancel_time.unwrap_or_default().abs() / 1000.0,
                scheduled_time: None,
            },
        );
    }
    if let Some((first, rest)) = events.split_first_mut() {
        for event in rest {
            event.scheduled_time = first.scheduled_time;
        }
    }
    let needs_frame = pending
        || (matches!(phase, Before | Active)
            && rate != 0.0
            && animation_play_state(scope, animation) == "running");
    TransitionSample {
        phase,
        needs_frame,
        events,
    }
}

pub(crate) fn construct_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    event: &TransitionEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = animation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let property = get_private_value(scope, animation, CSS_TRANSITION_PROPERTY_SLOT)?;
    let selector = pseudo_element(scope, animation).map_or("", CssAnimationPseudoElement::selector);
    let pseudo = v8str(scope, selector);
    super::super::events::construct_css_transition_event(
        scope,
        animation,
        property.try_into().ok()?,
        pseudo,
        event.name,
        event.elapsed_time,
    )
}
