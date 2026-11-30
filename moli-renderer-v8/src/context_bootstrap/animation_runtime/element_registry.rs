use super::*;
use crate::document_runtime::DomHandle;
use crate::dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT;
use crate::native_bridge::PageScriptHost;

const ELEMENT_ANIMATIONS_SLOT: &str = "__moliElementAnimations";
const ELEMENT_PENDING_ANIMATIONS_SLOT: &str = "__moliElementPendingAnimations";

pub(crate) fn resume_pending_animations_after_adoption<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    nodes: impl IntoIterator<Item = DomHandle>,
) {
    for handle in nodes {
        let wrappers = unsafe { &*host_ptr }
            .native_bridge()
            .cached_handle_wrappers_in_worlds(scope, handle);
        for wrapper in wrappers {
            let paired = get_private_object(scope, wrapper, DOM_PARSER_FOREIGN_NODE_SLOT);
            for target in [Some(wrapper), paired].into_iter().flatten() {
                for animation in registered_on(scope, target, ELEMENT_PENDING_ANIMATIONS_SLOT) {
                    playback::schedule_if_needed(scope, animation);
                }
            }
        }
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
    update_membership(scope, animation, ELEMENT_ANIMATIONS_SLOT, true);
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
