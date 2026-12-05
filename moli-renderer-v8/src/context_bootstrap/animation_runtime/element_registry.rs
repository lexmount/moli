use super::*;

const ELEMENT_ANIMATIONS_SLOT: &str = "__moliElementAnimations";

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
    if let Some(effect) = moli_webapi_declare::web_api_object_target(scope, args.this())
        && let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)
    {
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
    let Some(effect) = moli_webapi_declare::web_api_object_target(scope, args.this()) else {
        return;
    };
    let value = args.get(0);
    let target = if value.is_null_or_undefined() {
        None
    } else {
        match webidl::convert_with_options::<webidl::InterfaceObject>(
            scope,
            value,
            webidl::Context::member("KeyframeEffect", "target"),
            &webidl::InterfaceOptions {
                name: web_api_interfaces::Element::NAME,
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
    if target == get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) {
        return;
    }
    let current = get_private_object(scope, effect, EFFECT_ANIMATION_SLOT).filter(|&animation| {
        matches!(
            animation_play_state(scope, animation).as_str(),
            "running" | "paused"
        )
    });
    if let Some(animation) = current {
        unregister(scope, animation);
        if animation_effect_style_property(
            scope,
            animation,
            &["backgroundImage", "background-image"],
        )
        .is_some()
        {
            clear_animation_effect_style(scope, animation);
        }
    }
    let value = target.map_or_else(|| v8::null(scope).into(), Into::into);
    set_private_value(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT, value);
    if let Some(animation) = current {
        register(scope, animation);
        apply_animation_effect_style(scope, animation);
    }
}

pub(super) fn for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(animations) = get_private_value(scope, target, ELEMENT_ANIMATIONS_SLOT)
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
    let Some(target) = effect_target(scope, animation) else {
        return;
    };
    let mut animations = for_element(scope, target);
    if animations
        .iter()
        .any(|candidate| candidate.strict_equals(animation.into()))
    {
        return;
    }
    animations.push(animation);
    store(scope, target, &animations);
}

pub(super) fn unregister<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    let Some(target) = effect_target(scope, animation) else {
        return;
    };
    let mut animations = for_element(scope, target);
    let original_len = animations.len();
    animations.retain(|candidate| !candidate.strict_equals(animation.into()));
    if animations.len() != original_len {
        store(scope, target, &animations);
    }
}

fn effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)
}

fn store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    animations: &[v8::Local<'s, v8::Object>],
) {
    let values = animations
        .iter()
        .copied()
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    let array = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, target, ELEMENT_ANIMATIONS_SLOT, array.into());
}
