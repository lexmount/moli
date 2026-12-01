use super::*;
use moli_webapi::animation::{
    KEYFRAME_EFFECT_ANIMATION_SLOT, KeyframeEffectChangeHook, effect_timing::EffectTiming,
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AnimationEffect, enumerable)]
pub(super) struct AnimationEffectPrototypeDeclaration {
    #[webapi(method, length = 0, callback = get_timing)]
    get_timing: (),
    #[webapi(method, length = 0, callback = get_computed_timing)]
    get_computed_timing: (),
    #[webapi(method, length = 0, callback = update_timing)]
    update_timing: (),
}

fn get_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated AnimationEffect receiver validation");
    associated_animation(scope, effect);
    let timing = EffectTiming::read(scope, effect);
    rv.set(timing.specified_snapshot(scope).into());
}

fn get_computed_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated AnimationEffect receiver validation");
    let animation = associated_animation(scope, effect);
    let local_time = animation.and_then(|animation| read_animation_current_time(scope, animation));
    let backwards =
        animation.is_some_and(|animation| animation_playback_rate(scope, animation) < 0.0);
    let timing = EffectTiming::read(scope, effect);
    rv.set(
        timing
            .computed_snapshot(scope, local_time, backwards)
            .into(),
    );
}

fn update_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated AnimationEffect receiver validation");
    if let Err(error) = EffectTiming::update(scope, effect, args.get(0)) {
        webidl::throw_error(scope, &error);
        return;
    }
    if let Some(animation) = associated_animation(scope, effect) {
        update_animation_after_effect_change(scope, animation);
    }
}

pub(super) fn associated_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let animation = get_private_object(scope, effect, KEYFRAME_EFFECT_ANIMATION_SLOT)?;
    css_registry::synchronize_animation(scope, animation);
    Some(animation)
}

pub(super) fn convert_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: webidl::Context,
) -> Result<Option<v8::Local<'s, v8::Object>>, webidl::WebIdlError> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    webidl::convert_with_options::<webidl::InterfaceObject>(
        scope,
        value,
        context,
        &webidl::InterfaceOptions {
            name: web_api_interfaces::AnimationEffect::NAME,
            brand_check: web_api_interfaces::AnimationEffect::is_instance,
        },
    )
    .map(|object| Some(object.0))
}

pub(super) fn attach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    animation: v8::Local<'s, v8::Object>,
) {
    if scope.get_slot::<KeyframeEffectChangeHook>().is_none() {
        scope.set_slot(KeyframeEffectChangeHook(effect_style_changed));
    }
    if let Some(previous) = get_private_object(scope, effect, KEYFRAME_EFFECT_ANIMATION_SLOT)
        && !previous.strict_equals(animation.into())
    {
        set_animation_effect_value(scope, previous, None);
    }
    set_private_value(
        scope,
        effect,
        KEYFRAME_EFFECT_ANIMATION_SLOT,
        animation.into(),
    );
}

fn effect_style_changed<'s>(scope: &mut v8::PinScope<'s, '_>, effect: v8::Local<'s, v8::Object>) {
    let Some(animation) = associated_animation(scope, effect) else {
        return;
    };
    if get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) != Some(effect) {
        return;
    }
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some() {
        if has_script_keyframes(scope, effect)
            && (matches!(
                animation_play_state(scope, animation).as_str(),
                "running" | "paused"
            ) || has_script_animation_effect(scope, animation))
        {
            element_registry::register(scope, animation);
        }
        request_css_animation_sample(scope, animation);
    } else {
        replacement::track(scope, animation);
    }
}

pub(super) fn detach<'s>(scope: &mut v8::PinScope<'s, '_>, effect: v8::Local<'s, v8::Object>) {
    set_private_value(
        scope,
        effect,
        KEYFRAME_EFFECT_ANIMATION_SLOT,
        v8::null(scope).into(),
    );
}
