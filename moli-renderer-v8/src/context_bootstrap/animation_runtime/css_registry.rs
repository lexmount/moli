use super::*;
use std::collections::HashMap;

const ELEMENT_CSS_ANIMATIONS_SLOT: &str = "__moliElementCssAnimations";

pub(super) fn synchronize_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some(target) = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT) {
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
    let mut indices_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, animation) in previous.iter().enumerate() {
        if let Some(name) = get_private_value(scope, *animation, CSS_ANIMATION_NAME_SLOT) {
            indices_by_name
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
        let existing = indices_by_name.get_mut(&metadata.name).and_then(Vec::pop);
        if let Some(index) = existing {
            retained[index] = true;
            let animation = previous[index];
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
        } else if let Some(animation) = new_css_animation(scope, target, metadata, timeline) {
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

    // Publish the new association before settling promises. Resolving a ready
    // promise can read an author-defined then property on the animation.
    let mut ready = Vec::new();
    for (animation, retained) in previous.into_iter().zip(retained) {
        if retained {
            continue;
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
