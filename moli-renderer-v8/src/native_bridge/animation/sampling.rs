use super::{css, service};
use crate::{
    animation_model::{Animation, AnimationKind, EffectSample},
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, WindowDocumentOwner, element::ComputedStyleRead},
    style_engine::{
        AnimationStyleContext, StyloComputedStyleSnapshot, sampled_root_font_basis_changed,
    },
};
use moli_animation::SamplingMode;
use std::{collections::HashSet, rc::Rc, time::Instant};
use style::{
    device::Device,
    properties::{ComputedValues, PropertyDeclaration, PropertyDeclarationId},
    servo_arc::Arc as StyleArc,
};

/// Effect target lookup is independent of its timeline's Document owner. CSS
/// associations supply declaration order; the weak index supplies script and
/// retargeted effects without becoming a second owner of their lifetime.
fn effects_for_element(runtime: &PageScriptHost, handle: DomHandle) -> Vec<Animation> {
    if !runtime.animation_service().has_effects() {
        return Vec::new();
    }
    let mut css = runtime.animation_service().effects_for_target(handle);
    if let Some(owner) = service::animation_owner_for_node(runtime, handle)
        && let Some(document) = runtime.animation_service().css(owner)
        && let Some(state) = document.elements.get(&handle)
    {
        css.extend(state.effects().cloned());
    }
    let mut seen = std::collections::HashSet::new();
    css.retain(|a| {
        let a = a.borrow();
        a.target() == Some(handle) && seen.insert(a.playback.id())
    });
    sort_in_composite_order(runtime, &mut css);
    css
}

fn sort_in_composite_order(runtime: &PageScriptHost, effects: &mut [Animation]) {
    effects.sort_by(|left, right| {
        left.borrow()
            .composite_order()
            .compare(right.borrow().composite_order(), runtime.dom_host())
    });
}

fn observe_effect_owners<'a>(
    runtime: &PageScriptHost,
    handle: DomHandle,
    effects: impl IntoIterator<Item = &'a Animation>,
    now: Instant,
    mut observe: impl FnMut(DomHandle),
) -> bool {
    let mut owners = HashSet::new();
    for effect in effects {
        let owner = effect.borrow().css_owner();
        if let Some(owner) = owner.filter(|owner| *owner != handle && owners.insert(*owner)) {
            // Transition comparisons already hold an old effect stack.
            if owners.len() == 1
                && service::animation_owner_for_node(runtime, handle)
                    .is_some_and(|owner| runtime.animation_service().is_reconciling_style(owner))
            {
                return false;
            }
            let _sample = runtime.common.animation_clock.enter_script_time(now);
            observe(owner);
        }
    }
    !owners.is_empty()
}

fn observed_effects_for_element(
    runtime: &PageScriptHost,
    handle: DomHandle,
    now: Instant,
    observe: impl FnMut(DomHandle),
) -> Vec<Animation> {
    let effects = effects_for_element(runtime, handle);
    if observe_effect_owners(runtime, handle, &effects, now, observe) {
        // CSS reconciliation can remove this association or change its order.
        effects_for_element(runtime, handle)
    } else {
        effects
    }
}

/// Resolve the complete dependency context through this effect before
/// extracting its properties. Higher effects never enter the projection.
pub(crate) fn sample_animation_properties_through(
    runtime: &PageScriptHost,
    handle: DomHandle,
    animation: &Animation,
) -> Option<Vec<PropertyDeclaration>> {
    let now = runtime.animation_time();
    let _sample = runtime.common.animation_clock.enter_script_time(now);
    // Retargeted effects can still receive timing and removal updates from
    // their CSS owners. Reconcile those owners before reading the effect stack.
    observe_effect_owners(
        runtime,
        handle,
        std::iter::once(animation).chain(&effects_for_element(runtime, handle)),
        now,
        |owner| {
            let _style = ComputedStyleRead::new(runtime, owner);
        },
    );
    let read = ComputedStyleRead::new(runtime, handle);
    let dom = runtime.dom_host();
    if !dom
        .owner_document_handle(handle)
        .is_some_and(|document| runtime.document_is_fully_active(document))
        || !runtime.is_rendered_after_style_observation(handle)
    {
        return None;
    }
    let committing = animation.borrow().playback.id();
    let collect_samples = || {
        let mut effects = effects_for_element(runtime, handle);
        // A no-fill effect may have left the target index after finishing. Its
        // wrapper still owns it and commitStyles must include its exact endpoint.
        if !effects
            .iter()
            .any(|effect| std::rc::Rc::ptr_eq(effect, animation))
        {
            effects.push(animation.clone());
            sort_in_composite_order(runtime, &mut effects);
        }
        let index = effects
            .iter()
            .position(|effect| std::rc::Rc::ptr_eq(effect, animation))
            .expect("the committing animation is in the effect stack");
        sample_effect_values_for(runtime, &effects[..=index], None, now, Some(committing))
    };
    let samples = collect_samples();
    if samples.is_empty() {
        return Some(Vec::new());
    }
    let mut projected = read.project_animation_samples(&samples)?;
    if read.sample_uses_container_units(&projected)
        && let Some(measured) = read.read_after_measuring_containers()
    {
        if !runtime.is_rendered_after_style_observation(handle) {
            return None;
        }
        let samples = collect_samples();
        if samples.is_empty() {
            return Some(Vec::new());
        }
        projected = measured.project_animation_samples(&samples)?;
    }
    let computed = projected.computed_values();
    let properties = {
        let animation = animation.borrow();
        let Some(effect) = animation.playback.effect() else {
            return Some(Vec::new());
        };
        effect
            .borrow()
            .frames
            .iter()
            .map(|frame| frame.property.clone())
            .collect::<Vec<_>>()
    };
    let mut seen = HashSet::new();
    Some(
        properties
            .iter()
            .map(|property| property.as_borrowed().to_physical(computed.writing_mode))
            .filter(|id| seen.insert(*id))
            .filter_map(|id| committed_declaration(runtime, handle, &computed, id))
            .collect(),
    )
}

fn committed_declaration(
    runtime: &PageScriptHost,
    handle: DomHandle,
    computed: &ComputedValues,
    id: PropertyDeclarationId<'_>,
) -> Option<PropertyDeclaration> {
    use style::properties::{
        CustomDeclaration, CustomDeclarationValue, LonghandId, PropertyId,
        animated_properties::AnimationValue,
    };
    use style::values::computed::TransformOperation;
    use style::values::resolved::{Context, ToResolvedValue};

    match id {
        PropertyDeclarationId::Longhand(longhand) => {
            if longhand == LonghandId::Transform {
                // Internal matrix operations cannot be written as CSS transform functions.
                let operations = &computed.get_box().transform.0;
                if operations
                    .iter()
                    .any(|op| matches!(op, TransformOperation::AccumulateMatrix { .. }))
                {
                    return None;
                }
                if operations
                    .iter()
                    .any(|op| matches!(op, TransformOperation::InterpolateMatrix { .. }))
                {
                    return crate::native_bridge::element::committed_transform(
                        runtime, handle, computed,
                    );
                }
            }
            if computed.effective_zoom.is_one() {
                return Some(computed.computed_or_resolved_declaration(longhand, None));
            }
            // The sampled style contains zoomed lengths. Stylo's animation
            // conversion restores CSS units while preserving computed values
            // such as a unitless line-height across another cascade.
            Some(AnimationValue::from_computed_values(id, computed)?.uncompute())
        }
        PropertyDeclarationId::Custom(name) => {
            let value = computed.custom_properties().get_for_cssom(name)?;
            // Inline custom properties remain token streams for attributeStyleMap
            // and must be interpreted under the registration active at cascade time.
            let value = if value.as_universal().is_some() {
                value.to_declared_value()
            } else {
                let resolved = value.clone().to_resolved_value(&Context {
                    style: computed,
                    for_property: PropertyId::Custom(name.clone()),
                    current_longhand: None,
                });
                let mut tokens = resolved.to_variable_value();
                tokens.explicitly_attr_tainted |= resolved.attr_tainted;
                CustomDeclarationValue::Unparsed(StyleArc::new(tokens))
            };
            Some(PropertyDeclaration::Custom(CustomDeclaration {
                name: name.clone(),
                value,
            }))
        }
    }
}

pub(super) fn sample_transition_value(
    style: &ComputedStyleRead<'_>,
    base: &StyleArc<ComputedValues>,
    context: AnimationStyleContext<'_>,
    property: style::properties::PropertyDeclarationId<'_>,
    sample: crate::animation_model::SpecifiedSample,
) -> Option<style::properties::animated_properties::AnimationValue> {
    let sample = crate::animation_model::EffectSample {
        value: sample,
        kind: AnimationKind::CssTransition,
    };
    let projected = style.project_animation_samples_from(base, &[sample], context);
    crate::style_engine::transition_endpoint(property, &projected.computed_values())
}

pub(crate) fn sample_animation_values(
    runtime: &PageScriptHost,
    handle: DomHandle,
    pseudo: Option<style::selector_parser::PseudoElement>,
    now: Instant,
    observe: impl FnMut(DomHandle),
) -> Vec<crate::animation_model::EffectSample> {
    let effects = observed_effects_for_element(runtime, handle, now, observe);
    sample_effect_values(runtime, &effects, pseudo, now)
}

pub(super) fn sample_before_reconciliation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    pseudo: Option<style::selector_parser::PseudoElement>,
    now: Instant,
) -> Vec<crate::animation_model::EffectSample> {
    sample_effect_values(runtime, &effects_for_element(runtime, handle), pseudo, now)
}

/// Replay an element's resolved ancestry using the same parent order as Stylo.
pub(in crate::native_bridge) fn animation_ancestors(
    runtime: &PageScriptHost,
    mut current: DomHandle,
) -> impl Iterator<Item = (DomHandle, StyloComputedStyleSnapshot)> + '_ {
    std::iter::from_fn(move || {
        let parent = runtime.animation_parent_style(current)?;
        current = parent.0;
        Some(parent)
    })
}

/// Carries the inherited result and isolated root font basis down the tree.
/// Presentation and transition comparisons choose their own bases and effects.
#[derive(Default)]
pub(in crate::native_bridge) struct AnimationProjection {
    pub(in crate::native_bridge) style: Option<StyleArc<ComputedValues>>,
    pub(in crate::native_bridge) root_device: Option<Rc<Device>>,
}

impl AnimationProjection {
    pub(in crate::native_bridge) fn context(&self) -> AnimationStyleContext<'_> {
        AnimationStyleContext {
            parent: self.style.as_ref(),
            device: self.root_device.as_deref(),
            container_sizes: None,
            is_starting_style: false,
        }
    }

    pub(in crate::native_bridge) fn project(
        &mut self,
        runtime: &PageScriptHost,
        document: DomHandle,
        handle: DomHandle,
        base: &StyleArc<ComputedValues>,
        samples: &[EffectSample],
    ) -> StyleArc<ComputedValues> {
        let sampled =
            runtime.project_animation_values(document, handle, base, samples, self.context());
        if sampled_root_font_basis_changed(base, &sampled) {
            if let Some(device) = self.root_device.as_mut().and_then(Rc::get_mut) {
                device.update_root_font_relative_state(&sampled);
            } else {
                self.root_device = runtime
                    .animation_device_for_root_style(document, &sampled)
                    .map(Rc::new);
            }
        }
        self.style = Some(sampled.clone());
        sampled
    }
}

pub(super) fn animation_origin_samples(samples: &[EffectSample]) -> &[EffectSample] {
    &samples[..samples.partition_point(|sample| sample.kind != AnimationKind::CssTransition)]
}

pub(super) fn transition_parent_styles(
    runtime: &PageScriptHost,
    handle: DomHandle,
    owner: WindowDocumentOwner,
    now: Instant,
    needs_before: bool,
    originating_element: Option<&StyloComputedStyleSnapshot>,
) -> (AnimationProjection, AnimationProjection) {
    let mut before = AnimationProjection::default();
    let mut after = AnimationProjection::default();
    let state = runtime.animation_service();
    if !state.has_effects()
        && state
            .css(owner)
            .is_none_or(|css| css.before_change_styles.is_empty())
    {
        return (before, after);
    }
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return (before, after);
    };
    let ancestors = originating_element
        .map(|style| (handle, style.clone()))
        .into_iter()
        .chain(animation_ancestors(runtime, handle))
        .collect::<Vec<_>>();
    let root = ancestors.last().map(|(handle, _)| *handle);
    for (parent, snapshot) in ancestors.into_iter().rev() {
        let canonical = snapshot.computed_values();
        let (retained, previous) = state
            .css(owner)
            .map(|css| {
                let retained = css.before_change_styles.get(&parent).cloned();
                let previous = needs_before
                    .then(|| {
                        retained
                            .as_deref()
                            .map(|snapshot| snapshot.canonical.computed_values())
                            .or_else(|| {
                                css.before_styles
                                    .get(&parent)
                                    .map(StyloComputedStyleSnapshot::computed_values)
                            })
                    })
                    .flatten();
                (retained, previous)
            })
            .unwrap_or_default();
        if Some(parent) == root
            && let Some(previous) = previous.as_ref()
        {
            before.root_device = runtime
                .animation_device_for_root_style(document, previous)
                .map(Rc::new);
        }
        let live_samples;
        let values = if let Some(retained) = retained.as_deref() {
            retained.samples.as_slice()
        } else {
            let mut effects = effects_for_element(runtime, parent);
            if !needs_before {
                effects.retain(|effect| {
                    effect.borrow().composite_kind() != AnimationKind::CssTransition
                });
            }
            live_samples = sample_effect_values(runtime, &effects, None, now);
            live_samples.as_slice()
        };
        // A recascade of an old descendant can require its old parent even
        // if that parent had no animation samples of its own.
        let base = previous.as_ref().unwrap_or(&canonical);
        if needs_before
            && (!values.is_empty() || before.style.is_some() || !StyleArc::ptr_eq(base, &canonical))
        {
            before.project(runtime, document, parent, base, values);
        }
        // The after-change style keeps the previous declarative animations
        // and excludes transitions.
        let values = animation_origin_samples(values);
        if !values.is_empty() || after.style.is_some() {
            after.project(runtime, document, parent, &canonical, values);
        }
    }
    (before, after)
}

fn sample_effect_values(
    runtime: &PageScriptHost,
    effects: &[Animation],
    pseudo: Option<style::selector_parser::PseudoElement>,
    now: Instant,
) -> Vec<crate::animation_model::EffectSample> {
    sample_effect_values_for(runtime, effects, pseudo, now, None)
}

fn sample_effect_values_for(
    runtime: &PageScriptHost,
    effects: &[Animation],
    pseudo: Option<style::selector_parser::PseudoElement>,
    now: Instant,
    committing: Option<moli_animation::AnimationId>,
) -> Vec<crate::animation_model::EffectSample> {
    // Transitions have their own cascade origin. Apply that origin after
    // animations while retaining composite order within each origin.
    let transitions = effects
        .partition_point(|effect| effect.borrow().composite_kind() == AnimationKind::CssTransition);
    let mut values = Vec::new();
    for animation in effects[transitions..].iter().chain(&effects[..transitions]) {
        if animation.borrow().effect_pseudo() != pseudo {
            continue;
        }
        service::refresh_animation_timeline(runtime, animation);
        let animation = animation.borrow();
        // Endpoint inclusion belongs to the committing animation. Lower effects
        // supply the same underlying values as ordinary presentation.
        let mode = if committing == Some(animation.playback.id()) {
            SamplingMode::CommitStyles
        } else {
            SamplingMode::Presentation
        };
        let Some(progress) = animation.playback.progress_for_sample(now, mode) else {
            continue;
        };
        let effect = animation
            .playback
            .effect()
            .expect("sampled animation has an effect")
            .borrow();
        for frame in &effect.frames {
            if let Some(value) = effect.sample_interval(frame, progress) {
                values.push(crate::animation_model::EffectSample {
                    value,
                    kind: animation.composite_kind(),
                });
            }
        }
    }
    values
}

/// The query scope is a DOM subtree. A shadow host includes its light children
/// and a ShadowRoot includes its own children, regardless of slot assignment.
pub(crate) fn get_animations(
    runtime: &PageScriptHost,
    root: DomHandle,
    subtree: bool,
) -> Vec<Animation> {
    use crate::native_bridge::element::StyleObservation;
    let host = runtime.dom_host();
    if !host.is_connected(root) {
        return Vec::new();
    }
    let now = runtime.animation_time();
    let _sample = runtime.common.animation_clock.enter_script_time(now);
    let mut observation = StyleObservation::new(runtime);
    let mut effects = Vec::new();
    let mut collect = |handle, observation: &mut StyleObservation<'_>| {
        effects.extend(observed_effects_for_element(
            runtime,
            handle,
            now,
            |owner| {
                observation.read(owner);
            },
        ));
    };
    if subtree {
        let Some(document) = host.owner_document_handle(root) else {
            return effects;
        };
        let Some(owner) = service::animation_owner_for_node(runtime, document) else {
            return effects;
        };
        css::ensure_animation_styles_current(&mut observation, root, document, owner);
        for handle in runtime.animation_service().effect_targets(owner) {
            if host.dom().contains(root, handle) {
                collect(handle, &mut observation);
            }
        }
        sort_in_composite_order(runtime, &mut effects);
    } else {
        observation.read(root);
        collect(root, &mut observation);
    }
    effects.retain(|a| {
        let a = a.borrow();
        (subtree || a.effect_pseudo().is_none()) && a.playback.is_relevant(now)
    });
    effects
}
