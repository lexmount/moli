use super::*;
use std::collections::HashMap;

const ELEMENT_CSS_ANIMATIONS_SLOT: &str = "__moliElementCssAnimations";
const ELEMENT_CSS_KEYFRAME_STYLE_SLOT: &str = "__moliElementCssKeyframeStyle";

pub(super) fn synchronize_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some(target) = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT)
        .or_else(|| css_transitions::owner(scope, animation))
    {
        css_animations_for_element(scope, target);
    }
}

pub(super) fn registered_animations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    get_private_value(scope, target, ELEMENT_CSS_ANIMATIONS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .map(|array| {
            (0..array.length())
                .filter_map(|index| array.get_index(scope, index))
                .filter_map(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

pub(super) fn synchronize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    metadata: &[crate::style_engine::CssAnimationMetadata],
) -> Vec<v8::Local<'s, v8::Object>> {
    let previous = registered_animations(scope, target);
    if previous.is_empty() && metadata.is_empty() {
        return previous;
    }
    let owner = if metadata.is_empty() {
        None
    } else {
        node_runtime_and_handle_from_object(scope, target).ok()
    };
    let style_stamp = metadata.first().and_then(|animation| {
        v8::BigInt::new_from_words(scope, false, &animation.keyframe_style_stamp)
    });
    let refresh_keyframes = style_stamp.is_none_or(|stamp| {
        !get_private_value(scope, target, ELEMENT_CSS_KEYFRAME_STYLE_SLOT)
            .is_some_and(|current| current.strict_equals(stamp.into()))
    });
    let read_keyframes = |metadata: &CssAnimationMetadata| {
        let (host, handle) = owner?;
        unsafe { &*host }.css_keyframes_from_current_observation(handle, metadata)
    };
    let document_timeline = if metadata
        .iter()
        .any(|metadata| metadata.uses_document_timeline)
    {
        timeline::element_timeline(scope, target)
    } else {
        None
    };
    let no_timeline = v8::null(scope).into();
    let document_timeline = document_timeline.map_or(no_timeline, Into::into);
    let mut indices_by_target: HashMap<_, HashMap<String, Vec<usize>>> = HashMap::new();
    for (index, animation) in previous.iter().enumerate() {
        if let Some(name) = get_private_value(scope, *animation, CSS_ANIMATION_NAME_SLOT) {
            indices_by_target
                .entry(css_animation_pseudo_element(scope, *animation))
                .or_default()
                .entry(name.to_rust_string_lossy(scope))
                .or_default()
                .push(index);
        }
    }
    let mut retained = vec![false; previous.len()];
    let mut animations = Vec::with_capacity(metadata.len());
    // CSS Animations matches duplicate names from the end of both lists.
    // Reordering or inserting a name must preserve existing animation identity.
    for metadata in metadata.iter().rev() {
        let timeline = if metadata.uses_document_timeline {
            document_timeline
        } else {
            no_timeline
        };
        let existing = indices_by_target
            .get_mut(&metadata.pseudo_element())
            .and_then(|names| names.get_mut(&metadata.name))
            .and_then(Vec::pop);
        if let Some(index) = existing {
            retained[index] = true;
            let animation = previous[index];
            let order = animation_creation_order(scope, animation);
            // Keep the latest observed rule with the effect so cancellation
            // can leave it usable after that rule or animation-name is gone.
            if refresh_keyframes
                && let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)
                && uses_stylesheet_keyframes(scope, effect, order)
                && let Some(frames) = read_keyframes(metadata)
            {
                update_css_effect_keyframes(scope, effect, frames);
            }
            let timeline_changed =
                !get_private_value(scope, animation, CSS_ANIMATION_TIMELINE_OVERRIDE_SLOT)
                    .is_some_and(|value| value.is_true())
                    && !get_private_value(scope, animation, ANIMATION_TIMELINE_SLOT)
                        .is_some_and(|value| value.strict_equals(timeline))
                    && update_animation_timeline(scope, animation, timeline);
            update_css_animation_timing(scope, animation, metadata);
            if timeline_changed {
                playback::schedule_if_needed(scope, animation);
            }
            animations.push(animation);
        } else if let Some(animation) =
            new_css_animation(scope, target, metadata, timeline, read_keyframes(metadata))
        {
            animations.push(animation);
        }
    }
    animations.reverse();
    let values = animations
        .iter()
        .copied()
        .map(Into::into)
        .collect::<Vec<_>>();
    let array = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, target, ELEMENT_CSS_ANIMATIONS_SLOT, array.into());
    if refresh_keyframes && let Some(stamp) = style_stamp {
        set_private_value(scope, target, ELEMENT_CSS_KEYFRAME_STYLE_SLOT, stamp.into());
    }

    // The last CSS effect may have been sampled before the style change.
    // Refresh the cached samples while its owner is still available.
    if animations.is_empty()
        && let Some(animation) = previous.first()
    {
        request_css_animation_sample(scope, *animation);
    }

    // Publish the new association before settling promises. Resolving a ready
    // promise can read an author-defined then property on the animation.
    let mut ready = Vec::new();
    for (animation, retained) in previous.into_iter().zip(retained) {
        if retained {
            continue;
        }
        let order = animation_creation_order(scope, animation);
        if let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)
            && uses_stylesheet_keyframes(scope, effect, order)
        {
            preserve_css_effect_keyframes(scope, effect);
        }
        if cancel_animation(scope, animation) {
            ready.push(animation);
        }
        set_private_value(
            scope,
            animation,
            CSS_ANIMATION_TARGET_SLOT,
            v8::null(scope).into(),
        );
    }
    for animation in ready {
        AnimationPromise::Ready.resolve(scope, animation);
    }
    animations
}
