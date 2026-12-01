use super::*;
use crate::{
    dom::native::Node,
    native_bridge::element::{
        commit_animation_style_declarations, rendered_style_for_animation_commit,
    },
};
use euclid::default::Rect;
use style::{
    properties::{ComputedValues, PropertyDeclaration, animated_properties::AnimationValue},
    values::{
        animated::{Animate, Procedure},
        computed::{
            Length,
            transform::{Matrix3D, Transform, TransformBox, TransformOperation},
        },
        generics::transform::GenericTransform,
    },
};

pub(super) fn animation_commit_styles_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let animation = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated Animation receiver validation");
    css_registry::synchronize_animation(scope, animation);
    let Some(effect) = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT) else {
        return;
    };
    let Some(target) = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT) else {
        return;
    };
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, target) else {
        return;
    };
    let supports_inline_style = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            matches!(
                element.namespace(),
                "http://www.w3.org/1999/xhtml"
                    | "http://www.w3.org/2000/svg"
                    | "http://www.w3.org/1998/Math/MathML"
            )
        });
    if !supports_inline_style || !keyframe_effect_pseudo_element(scope, effect).is_null() {
        moli_v8_util::throw_dom_exception(
            scope,
            "NoModificationAllowedError",
            "The animation's target has no inline style.",
        );
        return;
    }

    let css = css_animations_for_element(scope, target);
    let Some(base) = rendered_style_for_animation_commit(unsafe { &*runtime_ptr }, handle) else {
        moli_v8_util::throw_dom_exception(
            scope,
            "InvalidStateError",
            "The animation's target is not rendered.",
        );
        return;
    };
    let Some(effect_style) = keyframe_effect_style(scope, effect) else {
        return;
    };
    let lower = lower_animation_samples(scope, animation, runtime_ptr, handle, css);
    let timing = sample_including_endpoints(scope, animation, effect);
    let runtime = unsafe { &*runtime_ptr };
    let Some(values) =
        runtime.committed_animation_style(handle, &base, &lower, &effect_style, timing)
    else {
        return;
    };
    let declarations = values
        .into_iter()
        .filter_map(|value| committed_declaration(runtime, handle, &base, value))
        .collect();
    commit_animation_style_declarations(scope, runtime_ptr, handle, declarations);
}

fn lower_animation_samples<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    mut animations: Vec<v8::Local<'s, v8::Object>>,
) -> Vec<ScriptAnimationSample> {
    for scripted in element_registry::for_node(scope, runtime_ptr, handle) {
        if !animations.contains(&scripted) {
            if let Some((_, owner_runtime, owner_handle)) = css_animation_owner(scope, scripted)
                && (owner_runtime != runtime_ptr || owner_handle != handle)
            {
                css_registry::synchronize_animation(scope, scripted);
            }
            animations.push(scripted);
        }
    }
    let key = |scope: &mut v8::PinScope<'s, '_>, animation| {
        (
            css_animation_position(scope, animation, runtime_ptr),
            animation_creation_order(scope, animation),
        )
    };
    let compare = |left: &(Option<CssAnimationPosition>, u64),
                   right: &(Option<CssAnimationPosition>, u64)| {
        compare_css_animation_positions(left.0, right.0, unsafe { &*runtime_ptr })
            .then_with(|| left.1.cmp(&right.1))
    };
    let commit_order = key(scope, animation);
    let mut lower = animations
        .into_iter()
        .filter_map(|animation| {
            let order = key(scope, animation);
            if !compare(&order, &commit_order).is_lt() || replacement::is_removed(scope, animation)
            {
                return None;
            }
            let effect = get_private_object(scope, animation, ANIMATION_EFFECT_SLOT)?;
            let target = get_private_object(scope, effect, KEYFRAME_EFFECT_TARGET_SLOT)?;
            if !keyframe_effect_pseudo_element(scope, effect).is_null()
                || node_runtime_and_handle_from_object(scope, target).ok()
                    != Some((runtime_ptr, handle))
            {
                return None;
            }
            let (iteration, progress) = sample_including_endpoints(scope, animation, effect)?;
            let effect = keyframe_effect_style(scope, effect)?;
            Some((
                order,
                ScriptAnimationSample {
                    css_position: order.0,
                    progress,
                    iteration,
                    effect,
                },
            ))
        })
        .collect::<Vec<_>>();
    lower.sort_by(|(left, _), (right, _)| compare(left, right));
    lower.into_iter().map(|(_, sample)| sample).collect()
}

fn sample_including_endpoints<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<(f64, f64)> {
    let time = read_animation_current_time(scope, animation)?;
    let backwards = animation_playback_rate(scope, animation) < 0.0;
    EffectTiming::read(scope, effect).sample_including_endpoints(time, backwards)
}

fn committed_declaration(
    runtime: &PageScriptHost,
    handle: DomHandle,
    base: &ComputedValues,
    mut value: AnimationValue,
) -> Option<PropertyDeclaration> {
    if let AnimationValue::Transform(transform) = &mut value
        && transform.0.iter().any(|op| {
            matches!(
                op,
                TransformOperation::InterpolateMatrix { .. }
                    | TransformOperation::AccumulateMatrix { .. }
            )
        })
    {
        // Matrix interpolation between different transform functions can
        // retain percentages until the target's reference box is known.
        let reference_box = transform_reference_box(runtime, handle, base);
        *transform = resolve_transform_matrices(transform, reference_box.as_ref())?;
    }
    Some(value.uncompute())
}

fn resolve_transform_matrices(
    transform: &Transform,
    reference_box: Option<&Rect<Length>>,
) -> Option<Transform> {
    let operations = transform
        .0
        .iter()
        .map(|operation| {
            let (from, to, procedure) = match operation {
                TransformOperation::InterpolateMatrix {
                    from_list,
                    to_list,
                    progress,
                } => (
                    from_list,
                    to_list,
                    Procedure::Interpolate {
                        progress: f64::from(progress.0),
                    },
                ),
                TransformOperation::AccumulateMatrix {
                    from_list,
                    to_list,
                    count,
                } => (
                    from_list,
                    to_list,
                    Procedure::Accumulate {
                        count: u64::try_from(*count).ok()?,
                    },
                ),
                operation => return Some(operation.clone()),
            };
            let from = resolve_transform_matrices(from, reference_box)?
                .to_transform_3d_matrix(reference_box)
                .ok()?
                .0;
            let to = resolve_transform_matrices(to, reference_box)?
                .to_transform_3d_matrix(reference_box)
                .ok()?
                .0;
            let matrix = Matrix3D::from(from)
                .animate(&Matrix3D::from(to), procedure)
                .ok()?;
            Some(if matrix.is_3d() {
                TransformOperation::Matrix3D(matrix)
            } else {
                TransformOperation::Matrix(matrix.into_2d().ok()?)
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(GenericTransform(operations.into()))
}

fn transform_reference_box(
    runtime: &PageScriptHost,
    handle: DomHandle,
    base: &ComputedValues,
) -> Option<Rect<Length>> {
    let content_box = matches!(
        base.clone_transform_box(),
        TransformBox::ContentBox | TransformBox::FillBox
    );
    let sampled = runtime
        .layout_document_for_source(handle)
        .and_then(|document| {
            if !runtime.layout_policy().uses_real_layout() {
                return None;
            }
            runtime.ensure_observable_layout().ok()?;
            runtime
                .with_latest_layout_tree_for_document(document, |tree| {
                    let geometry = tree.box_geometry(tree.source_output(handle)?.principal_box?)?;
                    let rect = if content_box {
                        geometry.content_box
                    } else {
                        geometry.border_box
                    };
                    let zoom = geometry.effective_zoom;
                    Some((rect.width / zoom, rect.height / zoom))
                })
                .flatten()
        });
    let (width, height) = sampled.or_else(|| {
        let mut observation = crate::native_bridge::element::StyleObservation::new(runtime);
        let style = observation.read(handle);
        let px = |property| {
            style
                .property(property)
                .strip_suffix("px")?
                .parse::<f32>()
                .ok()
        };
        let width = px("width")?;
        let height = px("height")?;
        let from_content_box = base.clone_box_sizing()
            == style::properties::longhands::box_sizing::computed_value::T::ContentBox;
        if content_box == from_content_box {
            return Some((width, height));
        }
        let horizontal = px("padding-left")?
            + px("padding-right")?
            + px("border-left-width")?
            + px("border-right-width")?;
        let vertical = px("padding-top")?
            + px("padding-bottom")?
            + px("border-top-width")?
            + px("border-bottom-width")?;
        let adjustment = if content_box { -1.0 } else { 1.0 };
        Some((
            (width + adjustment * horizontal).max(0.0),
            (height + adjustment * vertical).max(0.0),
        ))
    })?;
    Some(Rect::new(
        euclid::default::Point2D::new(Length::new(0.0), Length::new(0.0)),
        euclid::default::Size2D::new(Length::new(width), Length::new(height)),
    ))
}
