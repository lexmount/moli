use super::*;
use crate::document_runtime::DomHandle;
use crate::dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT;
use crate::native_bridge::PageScriptHost;

const ELEMENT_ANIMATIONS_SLOT: &str = "__moliElementAnimations";
const ELEMENT_PENDING_ANIMATIONS_SLOT: &str = "__moliElementPendingAnimations";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::KeyframeEffect, enumerable)]
pub(super) struct KeyframeEffectTargetDeclaration {
    #[webapi(accessor_property, getter = target_getter, setter = target_setter)]
    target: (),
    #[webapi(accessor_property = "pseudoElement", getter = pseudo_element_getter, setter = pseudo_element_setter)]
    pseudo_element: (),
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
    if get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) == target {
        return;
    }
    let value = target.map_or_else(|| v8::null(scope).into(), Into::into);
    retarget_effect(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT, value);
}

fn pseudo_element_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    rv.set(keyframe_effect_pseudo_element(scope, effect));
}

fn pseudo_element_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let effect = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated KeyframeEffect receiver validation");
    let value = args.get(0);
    let context = webidl::Context::member("KeyframeEffect", "pseudoElement");
    let selector = if value.is_null_or_undefined() {
        None
    } else {
        match webidl::convert::<webidl::DomString>(scope, value, context) {
            Ok(value) => Some(value.0),
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    };
    let Ok(value) = parse_animation_pseudo_element(scope, selector.as_deref(), context) else {
        return;
    };
    if !keyframe_effect_pseudo_element(scope, effect).strict_equals(value) {
        retarget_effect(scope, effect, KEYFRAME_EFFECT_PSEUDO_ELEMENT_SLOT, value);
    }
}

fn retarget_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
    slot: &str,
    value: v8::Local<'s, v8::Value>,
) {
    let animation = effect_timing::associated_animation(scope, effect);
    let current = animation.filter(|animation| {
        matches!(
            animation_play_state(scope, *animation).as_str(),
            "running" | "paused"
        )
    });
    let scripted = current.filter(|animation| {
        get_private_object(scope, *animation, CSS_ANIMATION_TARGET_SLOT).is_none()
    });
    let pending = animation.filter(|animation| playback::pending_task(scope, *animation).is_some());
    if let Some(pending) = pending {
        set_pending_membership(scope, pending, false);
    }
    if let Some(animation) = animation {
        unregister(scope, animation);
    }
    if let Some(scripted) = scripted
        && animation_effect_style_property(
            scope,
            scripted,
            &["backgroundImage", "background-image"],
        )
        .is_some()
    {
        clear_animation_effect_style(scope, scripted);
    }
    set_private_value(scope, effect, slot, value);
    if let Some(pending) = pending {
        set_pending_membership(scope, pending, true);
    }
    if let Some(scripted) = scripted {
        apply_animation_effect_style(scope, scripted);
    }
    if let Some(animation) = animation {
        if current.is_some() || has_script_animation_effect(scope, animation) {
            register(scope, animation);
        }
        request_css_animation_sample(scope, animation);
        playback::schedule_if_needed(scope, animation);
    }
}

pub(crate) fn resume_pending_animations_after_adoption<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    nodes: impl IntoIterator<Item = DomHandle>,
) {
    for handle in nodes {
        for animation in
            registered_on_node(scope, host_ptr, handle, ELEMENT_PENDING_ANIMATIONS_SLOT)
        {
            playback::schedule_if_needed(scope, animation);
        }
        for animation in for_node(scope, host_ptr, handle) {
            replacement::track(scope, animation);
        }
    }
}

pub(super) fn for_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Vec<v8::Local<'s, v8::Object>> {
    registered_on_node(scope, host_ptr, handle, ELEMENT_ANIMATIONS_SLOT)
}

fn registered_on_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    slot: &str,
) -> Vec<v8::Local<'s, v8::Object>> {
    let wrappers = unsafe { &*host_ptr }
        .native_bridge()
        .cached_handle_wrappers_in_worlds(scope, handle);
    let mut animations = Vec::new();
    for wrapper in wrappers {
        let paired = get_private_object(scope, wrapper, DOM_PARSER_FOREIGN_NODE_SLOT);
        for target in [Some(wrapper), paired].into_iter().flatten() {
            animations.extend(registered_on(scope, target, slot));
        }
    }
    animations.sort_by_cached_key(|animation| animation_creation_order(scope, *animation));
    animations.dedup_by(|left, right| left.strict_equals((*right).into()));
    animations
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
    slot: &str,
) -> Vec<v8::Local<'s, v8::Object>> {
    let target = animation_registry_target(scope, target);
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
    if replacement::is_removed(scope, animation) {
        return;
    }
    update_membership(scope, animation, ELEMENT_ANIMATIONS_SLOT, true);
    replacement::track(scope, animation);
}

pub(super) fn unregister<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    update_membership(scope, animation, ELEMENT_ANIMATIONS_SLOT, false);
}

pub(super) fn set_pending_membership<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    pending: bool,
) {
    update_membership(scope, animation, ELEMENT_PENDING_ANIMATIONS_SLOT, pending);
}

pub(super) fn effect_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
    get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)
}

fn update_membership<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    slot: &str,
    present: bool,
) {
    let Some(target) = effect_target(scope, animation) else {
        return;
    };
    let target = animation_registry_target(scope, target);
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

fn animation_registry_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if target.is_proxy() {
        moli_webapi_declare::web_api_object_target(scope, target).unwrap_or(target)
    } else {
        target
    }
}
