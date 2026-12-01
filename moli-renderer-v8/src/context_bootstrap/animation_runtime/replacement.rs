use std::collections::{HashMap, HashSet};

use moli_selector::{GetComputedStylePseudoElement, get_computed_style_pseudo_element};
use style::logical_geometry::WritingMode;
use style::properties::{LonghandId, OwnedPropertyDeclarationId, PropertyId};

use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{PageScriptHost, node_runtime_and_handle_from_object_or_detached};

const ANIMATION_REPLACE_STATE_SLOT: &str = "__moliAnimationReplaceState";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplaceState {
    Active,
    Removed,
    Persisted,
}

fn state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> ReplaceState {
    match private_number(scope, animation, ANIMATION_REPLACE_STATE_SLOT) {
        Some(1.0) => ReplaceState::Removed,
        Some(2.0) => ReplaceState::Persisted,
        _ => ReplaceState::Active,
    }
}

fn set_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    state: ReplaceState,
) {
    let value = match state {
        ReplaceState::Active => 0,
        ReplaceState::Removed => 1,
        ReplaceState::Persisted => 2,
    };
    let value = v8::Integer::new(scope, value);
    set_private_value(scope, animation, ANIMATION_REPLACE_STATE_SLOT, value.into());
}

pub(super) fn is_removed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    state(scope, animation) == ReplaceState::Removed
}

pub(super) fn replace_state_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    let value = match state(scope, animation) {
        ReplaceState::Active => "active",
        ReplaceState::Removed => "removed",
        ReplaceState::Persisted => "persisted",
    };
    rv.set(v8str(scope, value).into());
}

pub(super) fn persist_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    let removed = is_removed(scope, animation);
    set_state(scope, animation, ReplaceState::Persisted);
    if removed
        && match animation_play_state(scope, animation).as_str() {
            "finished" => has_script_animation_effect(scope, animation),
            "idle" => false,
            _ => true,
        }
    {
        element_registry::register(scope, animation);
    }
}

fn replaceable_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if animation_play_state(scope, animation) != "finished"
        || get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some()
        || animation_playback_document(scope, animation).is_none()
    {
        return None;
    }
    let (effect, _, _) = script_animation_progress(scope, animation)?;
    get_private_object(scope, effect, KEYFRAME_EFFECT_KEYFRAMES_SLOT)?;
    Some(effect)
}

pub(super) fn track<'s>(scope: &mut v8::PinScope<'s, '_>, animation: v8::Local<'s, v8::Object>) {
    if replaceable_effect(scope, animation).is_none() {
        return;
    }
    let Some(target) = element_registry::effect_target(scope, animation) else {
        return;
    };
    if let Ok((host, element)) = node_runtime_and_handle_from_object_or_detached(scope, target) {
        unsafe { &mut *host }.track_animation_replacement_target(scope, element);
    }
}

pub(crate) fn remove_replaced_animations_on_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: *mut PageScriptHost,
    element: DomHandle,
) -> bool {
    let candidates = element_registry::for_node(scope, host, element)
        .into_iter()
        .filter_map(|animation| {
            let effect = replaceable_effect(scope, animation)?;
            Some((animation, effect))
        })
        .collect::<Vec<_>>();
    if candidates.len() <= 1
        || !unsafe { &*host }
            .dom_host()
            .is_connected_to_document(element)
    {
        return !candidates.is_empty();
    }
    let mut by_target = HashMap::<_, (Option<WritingMode>, HashSet<_>)>::new();
    for (animation, effect) in candidates.into_iter().rev() {
        let pseudo =
            v8::Local::<v8::String>::try_from(keyframe_effect_pseudo_element(scope, effect))
                .ok()
                .map(|selector| selector.to_rust_string_lossy(scope));
        let (writing_mode, covered) = by_target.entry(pseudo.clone()).or_default();
        let mut physical = |property: LonghandId| {
            let mode = writing_mode.get_or_insert_with(|| {
                let read = ComputedStyleRead::new(unsafe { &*host }, element);
                let style = match pseudo.as_deref().map(get_computed_style_pseudo_element) {
                    Some(GetComputedStylePseudoElement::PseudoElement(pseudo)) => {
                        read.pseudo_computed_values(&pseudo)
                    }
                    _ => read.computed_values(),
                };
                style.map_or_else(WritingMode::empty, |style| style.writing_mode)
            });
            property.to_physical(*mode)
        };
        let mut properties = HashSet::new();
        for (property, _) in keyframe_effect_style(scope, effect)
            .into_iter()
            .flat_map(|style| style.keyframes)
            .flat_map(|frame| frame.declarations)
        {
            match property {
                PropertyId::Custom(name) => {
                    properties.insert(OwnedPropertyDeclarationId::Custom(name));
                }
                PropertyId::NonCustom(property) => match property.longhand_or_shorthand() {
                    Ok(longhand) => {
                        insert_longhand(&mut properties, longhand, &mut physical);
                    }
                    Err(shorthand) => {
                        for longhand in shorthand.longhands() {
                            insert_longhand(&mut properties, longhand, &mut physical);
                        }
                    }
                },
            }
        }
        if state(scope, animation) == ReplaceState::Active && properties.is_subset(covered) {
            set_state(scope, animation, ReplaceState::Removed);
            element_registry::unregister(scope, animation);
            let current = read_animation_current_time(scope, animation);
            let now = timeline_time(scope, animation);
            queue_animation_playback_event(scope, animation, "remove", current, now, now);
        } else {
            covered.extend(properties);
        }
    }
    true
}

fn insert_longhand(
    properties: &mut HashSet<OwnedPropertyDeclarationId>,
    property: LonghandId,
    physical: &mut impl FnMut(LonghandId) -> LonghandId,
) {
    if property.is_animatable() {
        let property = if property.is_logical() {
            physical(property)
        } else {
            property
        };
        properties.insert(OwnedPropertyDeclarationId::Longhand(property));
    }
}
