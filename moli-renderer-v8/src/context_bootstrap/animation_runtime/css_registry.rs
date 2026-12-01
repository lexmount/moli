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
    let timeline = if metadata.is_empty() {
        None
    } else {
        timeline::element_timeline(scope, target)
    };
    let now = timeline.and_then(|timeline| timeline::current_time(scope, timeline));
    let timeline = timeline.map_or_else(|| v8::null(scope).into(), Into::into);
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
        let existing = indices_by_name.get_mut(&metadata.name).and_then(Vec::pop);
        if let Some(index) = existing {
            retained[index] = true;
            update_css_animation_timing(scope, previous[index], metadata, now);
            animations.push(previous[index]);
        } else if let Some(animation) = new_css_animation(scope, target, metadata, timeline, now) {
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
