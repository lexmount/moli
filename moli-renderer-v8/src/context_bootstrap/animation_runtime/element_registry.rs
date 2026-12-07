use super::*;
use moli_webidl as webidl;

const ELEMENT_ANIMATIONS_SLOT: &str = "__moliElementAnimations";
const EFFECT_ANIMATIONS_SLOT: &str = "__moliEffectAnimations";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
pub(super) struct KeyframeEffectTargetDeclaration {
    #[webapi(accessor_property, getter = target_getter, setter = target_setter)]
    target: (),
}

fn target_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    if let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) {
        rv.set(target.into());
    } else {
        rv.set_null();
    }
}

fn target_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    let target = if args.get(0).is_null_or_undefined() {
        None
    } else {
        match webidl::convert_with_options::<webidl::InterfaceObject>(
            scope,
            args.get(0),
            webidl::Context::member("KeyframeEffect", "target"),
            &webidl::InterfaceOptions {
                name: "Element",
                brand_check: web_api_interfaces::Element::is_instance,
            },
        ) {
            Ok(target) => Some(target.0),
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    };
    let previous_target = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT);
    if target == previous_target {
        return;
    }

    let animations = registered_on(scope, effect, EFFECT_ANIMATIONS_SLOT);
    for &animation in &animations {
        if let Some(previous_target) = previous_target {
            update_membership(
                scope,
                previous_target,
                ELEMENT_ANIMATIONS_SLOT,
                animation,
                false,
            );
        }
        if let Some(target) = target {
            update_membership(scope, target, ELEMENT_ANIMATIONS_SLOT, animation, true);
        }
    }
    let value = target.map_or_else(|| v8::null(scope).into(), Into::into);
    set_private_value(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT, value);
    if animations.is_empty() {
        return;
    }

    // Update membership before reading keyframes, whose getters may reenter this setter.
    let Some(background_image) = get_private_object(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)
        .and_then(|keyframes| {
            keyframes_style_value(scope, keyframes, &["backgroundImage", "background-image"])
        })
    else {
        return;
    };
    if let Some(previous_target) = previous_target
        && get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) != Some(previous_target)
    {
        set_target_background_image(scope, previous_target, "");
    }
    if let Some(target) = target
        && get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) == Some(target)
        && !registered_on(scope, effect, EFFECT_ANIMATIONS_SLOT).is_empty()
    {
        set_target_background_image(scope, target, &background_image);
    }
}

pub(super) fn for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    registered_on(scope, target, ELEMENT_ANIMATIONS_SLOT)
}

fn registered_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(animations) = get_private_value(scope, target, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        return Vec::new();
    };
    (0..animations.length())
        .filter_map(|index| animations.get_index(scope, index))
        .filter_map(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .collect()
}

pub(super) fn register<'s>(scope: &mut v8::PinScope<'s, '_>, animation: v8::Local<'s, v8::Object>) {
    set_registered(scope, animation, true);
}

pub(super) fn unregister<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    set_registered(scope, animation, false);
}

fn set_registered<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    present: bool,
) {
    let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) else {
        return;
    };
    update_membership(scope, effect, EFFECT_ANIMATIONS_SLOT, animation, present);
    if let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) {
        update_membership(scope, target, ELEMENT_ANIMATIONS_SLOT, animation, present);
    }
}

fn update_membership<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    slot: &'static str,
    animation: v8::Local<'s, v8::Object>,
    present: bool,
) {
    let mut animations = registered_on(scope, target, slot);
    let existing = animations
        .iter()
        .position(|candidate| candidate.strict_equals(animation.into()));
    match (present, existing) {
        (true, None) => animations.push(animation),
        (false, Some(index)) => {
            animations.remove(index);
        }
        _ => return,
    }
    let values = animations
        .into_iter()
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    let array = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, target, slot, array.into());
}
