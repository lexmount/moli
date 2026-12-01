use std::collections::{HashMap, HashSet};

use moli_selector::StyloElement;
use style::{
    animation::{Animation, AnimationState, ElementAnimationSet, KeyframesIterationState},
    context::{CascadeInputs, SharedStyleContext, StyleContext},
    dom::{TElement, TNode},
    properties::{
        ComputedValues, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
        StyleBuilder,
        animated_properties::AnimationValueMap,
        longhands::{
            animation_composition::computed_value::List as AnimationCompositionList,
            animation_fill_mode::computed_value::single_value::T as AnimationFillMode,
        },
    },
    rule_tree::{CascadeLevel, CascadeOrigin},
    selector_parser::PseudoElement,
    servo_arc::Arc as ServoArc,
    shared_lock::SharedRwLock,
    style_resolver::{PseudoElementResolution, StyleResolverForElement},
    stylesheets::{container_rule::ContainerSizeQuery, layer_rule::LayerOrder},
    stylist::RuleInclusion,
    values::{
        computed::{self, ToComputedValue},
        specified::{
            TextSizeAdjust,
            animation::{AnimationDirection, AnimationName},
        },
    },
};
use style_traits::ToCss;

use super::{
    CssAnimationPhase, CssAnimationPosition, CssAnimationSample, DomHandle, DomHost,
    MoliStyleEngine, ScriptAnimationSample, StyloComputedStyleSnapshot,
    script_animation::{animation_base_url, apply_script_animations},
    with_resolution_context,
};

pub(crate) enum AnimationStyleTarget<'a> {
    Element(&'a StyloComputedStyleSnapshot),
    PseudoElement {
        style: &'a StyloComputedStyleSnapshot,
        pseudo: &'a PseudoElement,
        originating_style: &'a ComputedValues,
    },
}

impl MoliStyleEngine {
    /// Sample keyframes against the same DOM and cascade as the observed style.
    /// Keyframe values see the latest sibling order even when the base style is retained.
    pub(crate) fn animated_property_from_current_observation(
        &self,
        host: &DomHost,
        handle: DomHandle,
        target: AnimationStyleTarget<'_>,
        property: &str,
        css_samples: &[CssAnimationSample],
        script_samples: &[ScriptAnimationSample],
    ) -> Option<String> {
        let (style, pseudo) = match target {
            AnimationStyleTarget::Element(style) => (style, None),
            AnimationStyleTarget::PseudoElement {
                style,
                pseudo,
                originating_style,
            } => (style, Some((pseudo, originating_style))),
        };
        let base = &style.primary;
        let ui = base.get_ui();
        let has_css_animations = pseudo.is_none()
            && ui.specifies_animations()
            && !base.get_box().clone_display().is_none();
        if !has_css_animations && script_samples.is_empty() {
            return None;
        }
        let property_id = PropertyId::parse_enabled_for_all_content(property).ok()?;
        let matches_property = |declaration: PropertyDeclarationId<'_>| {
            let declaration = declaration.to_physical(base.writing_mode);
            match &property_id {
                PropertyId::NonCustom(id) => {
                    let Some(longhand) = declaration.as_longhand() else {
                        return false;
                    };
                    if let Some(id) = id.as_longhand() {
                        id.to_physical(base.writing_mode) == longhand
                    } else {
                        id.as_shorthand().is_some_and(|id| {
                            id.longhands()
                                .any(|id| id.to_physical(base.writing_mode) == longhand)
                        })
                    }
                }
                PropertyId::Custom(name) => declaration == PropertyDeclarationId::Custom(name),
            }
        };
        if script_samples.is_empty() && property_id.as_shorthand().is_ok() {
            return None;
        }
        let world = self.active_owner_document_world(host, handle)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            with_resolution_context(&world, adapter, |mut resolution| {
                let stylist = resolution.stylist();
                let mut animates_property = false;
                let mut animates_custom_property = false;
                for name in ui.animation_name_iter().filter(|_| has_css_animations) {
                    let Some(keyframes) = name
                        .as_atom()
                        .and_then(|name| stylist.lookup_keyframes(name, element))
                    else {
                        continue;
                    };
                    for id in keyframes.properties_changed.iter() {
                        animates_property |= matches_property(id);
                        animates_custom_property |= matches!(id, PropertyDeclarationId::Custom(_));
                    }
                }
                if !animates_property && !animates_custom_property && script_samples.is_empty() {
                    return None;
                }
                let is_text_size_adjust = matches!(
                    &property_id,
                    PropertyId::NonCustom(id) if id.as_longhand() == Some(LonghandId::TextSizeAdjust)
                );
                resolution.with_stylo(|context| {
                    let shared = context.shared;
                    context.thread_local.current_dom_depth = element.as_node().depth();
                    let mut sampled = AnimationValueMap::default();
                    let url = (!script_samples.is_empty()).then(|| animation_base_url(host, handle));
                    let transition_count = script_samples.partition_point(|sample| {
                        sample.css_position.is_some_and(|position| position.is_transition)
                    });
                    let (transition_samples, mut script_samples) =
                        script_samples.split_at(transition_count);
                    if has_css_animations {
                        let mut resolver = StyleResolverForElement::new(
                            element,
                            context,
                            RuleInclusion::All,
                            PseudoElementResolution::IfApplicable,
                        );
                        let mut animations = style_animations(element, shared, base, css_samples, &mut resolver);
                        if animations.animations.is_empty()
                            && script_samples.is_empty()
                            && transition_samples.is_empty()
                        {
                            return None;
                        }
                        if let Some(url) = &url
                            && script_samples.first().is_some_and(|sample| sample.css_position.is_some())
                        {
                            // A replaced effect stays in its CSS animation's composite order.
                            // Sample each consecutive group of stylesheet effects as a batch.
                            let mut indices = (0..animations.animations.len()).collect::<Vec<_>>();
                            apply_sample_times(&mut animations, css_samples, Some(&mut indices));
                            let mut batch = ElementAnimationSet::default();
                            for (animation, index) in animations.animations.into_iter().zip(indices) {
                                let position = CssAnimationPosition {
                                    is_transition: false, owner: handle, pseudo_element: None, index,
                                };
                                let before = script_samples.partition_point(|sample| {
                                    sample.css_position.is_some_and(|script| script.compare(position, host).is_lt())
                                });
                                if before != 0 {
                                    sampled.extend(
                                        batch.get_value_map_for_active_animations(0.0).unwrap_or_default(),
                                    );
                                    batch.animations.clear();
                                    apply_script_animations(
                                        context, element, base, None, url, &script_samples[..before], &mut sampled,
                                    );
                                    script_samples = &script_samples[before..];
                                }
                                batch.animations.push(animation);
                            }
                            sampled.extend(
                                batch.get_value_map_for_active_animations(0.0).unwrap_or_default(),
                            );
                        } else {
                            apply_sample_times(&mut animations, css_samples, None);
                            sampled = animations.get_value_map_for_active_animations(0.0).unwrap_or_default();
                        }
                    }
                    let mut transitioned = AnimationValueMap::default();
                    if let Some(url) = url {
                        if !script_samples.is_empty() {
                            apply_script_animations(
                                context, element, base, pseudo.map(|(_, parent)| parent),
                                &url, script_samples, &mut sampled,
                            );
                        }
                        if !transition_samples.is_empty() {
                            apply_script_animations(
                                context, element, base, pseudo.map(|(_, parent)| parent),
                                &url, transition_samples, &mut transitioned,
                            );
                        }
                    }
                    if !sampled.keys().chain(transitioned.keys()).any(|id| {
                        let id = id.as_borrowed();
                        matches_property(id) || matches!(id, PropertyDeclarationId::Custom(_))
                    }) {
                        return if animates_property {
                            style.resolved_property_value(property)
                        } else {
                            None
                        };
                    }

                    let computed = cascade_animation_values(
                        context, element, adapter.shared_lock(), base, pseudo,
                        [(CascadeOrigin::Animations, sampled), (CascadeOrigin::Transitions, transitioned)],
                    )?;
                    if is_text_size_adjust
                        && let Some(value) = computed_text_size_adjust(context, element, &computed)
                    {
                        return Some(value);
                    }
                    StyloComputedStyleSnapshot::from_primary(computed)
                        .resolved_property_value(property)
                })
            })
        })
    }
}

pub(super) fn cascade_animation_values<'dom>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    lock: &SharedRwLock,
    base: &ComputedValues,
    pseudo: Option<(&PseudoElement, &ComputedValues)>,
    samples: impl IntoIterator<Item = (CascadeOrigin, AnimationValueMap)>,
) -> Option<ServoArc<ComputedValues>> {
    let shared = context.shared;
    let mut inputs = CascadeInputs::new_from_style(base);
    for (origin, values) in samples {
        if values.is_empty() {
            continue;
        }
        let block = PropertyDeclarationBlock::from_animation_value_map(&values);
        let block = ServoArc::new(lock.wrap(block));
        let rules = inputs.rules.as_ref().unwrap_or_else(|| base.rules());
        inputs.rules = Some(shared.stylist.rule_tree().update_rule_at_level(
            CascadeLevel::new(origin),
            LayerOrder::root(),
            Some(block.borrow_arc()),
            rules,
            &shared.guards,
            &mut false,
        )?);
    }
    if let Some((pseudo, originating_style)) = pseudo {
        return Some(shared.stylist.compute_pseudo_element_style_with_inputs(
            inputs,
            pseudo,
            &shared.guards,
            Some(originating_style),
            Some(element),
        ));
    }
    let mut resolver = StyleResolverForElement::new(
        element,
        context,
        RuleInclusion::All,
        PseudoElementResolution::IfApplicable,
    );
    Some(
        resolver
            .cascade_style_and_visited_with_default_parents(inputs)
            .0,
    )
}

fn style_animations<'dom>(
    element: StyloElement<'dom>,
    context: &SharedStyleContext,
    base: &ServoArc<ComputedValues>,
    samples: &[CssAnimationSample],
    resolver: &mut StyleResolverForElement<StyloElement<'dom>>,
) -> ElementAnimationSet {
    let overrides = style_with_composition_overrides(base, samples);
    let base = overrides.as_ref().unwrap_or(base);
    let ui = base.get_ui();
    let mut names = HashSet::new();
    let has_duplicate_names = ui
        .animation_name_iter()
        .filter_map(|name| name.as_atom().cloned())
        .any(|name| !names.insert(name));
    let mut animations = ElementAnimationSet::default();
    if !has_duplicate_names {
        animations.update_animations_for_new_style(element, context, base, resolver);
        return animations;
    }

    // Stylo's mutable animation set matches existing effects by name.
    // Build each duplicate separately and retain its original list index so
    // the other animation longhands still cycle against the right entry.
    let names = ui.clone_animation_name();
    for (index, name) in names.0.iter().enumerate() {
        if name.as_atom().is_none() {
            continue;
        }
        let mut selected_names = names.clone();
        for (slot, name) in selected_names.0.iter_mut().enumerate() {
            if slot != index {
                *name = AnimationName::none();
            }
        }
        let mut style = base.clone();
        ServoArc::make_mut(&mut style)
            .mutate_ui()
            .set_animation_name(selected_names);
        let mut effect = ElementAnimationSet::default();
        effect.update_animations_for_new_style(element, context, &style, resolver);
        animations.animations.append(&mut effect.animations);
    }
    animations
}

fn style_with_composition_overrides(
    base: &ServoArc<ComputedValues>,
    samples: &[CssAnimationSample],
) -> Option<ServoArc<ComputedValues>> {
    let ui = base.get_ui();
    let count = ui.animation_name_count();
    let mut overrides = samples
        .iter()
        .filter(|sample| sample.pseudo_element.is_none())
        .filter_map(|sample| Some((sample.index, sample.effect_composition?)))
        .filter(|(index, _)| *index < count);
    let (first_index, first_composition) = overrides.next()?;
    let mut compositions = (0..count)
        .map(|index| ui.animation_composition_mod(index))
        .collect::<smallvec::SmallVec<_>>();
    compositions[first_index] = first_composition;
    for (index, composition) in overrides {
        compositions[index] = composition;
    }
    let mut style = base.clone();
    ServoArc::make_mut(&mut style)
        .mutate_ui()
        .set_animation_composition(AnimationCompositionList(compositions));
    Some(style)
}

fn apply_sample_times(
    animations: &mut ElementAnimationSet,
    samples: &[CssAnimationSample],
    mut indices: Option<&mut [usize]>,
) {
    let mut by_name = HashMap::<&str, Vec<&CssAnimationSample>>::new();
    for sample in samples
        .iter()
        .filter(|sample| sample.pseudo_element.is_none())
    {
        by_name.entry(&sample.name).or_default().push(sample);
    }
    for (index, animation) in animations.animations.iter_mut().enumerate().rev() {
        // CSS preserves the last matching animation first when names repeat.
        let Some(sample) = by_name
            .get_mut::<str>(animation.name.as_ref())
            .and_then(Vec::pop)
        else {
            apply_sample_time(animation, 0.0);
            continue;
        };
        if let Some(indices) = indices.as_deref_mut() {
            indices[index] = sample.index;
        }
        if let Some(progress) = sample.effect_progress {
            animation.state = match progress {
                Some(progress) => {
                    animation.current_direction = AnimationDirection::Normal;
                    animation.fill_mode = AnimationFillMode::Both;
                    AnimationState::Paused(progress)
                }
                None => AnimationState::Canceled,
            };
            continue;
        }
        let fill = animation.fill_mode;
        let applies = match sample.phase {
            CssAnimationPhase::Idle => false,
            CssAnimationPhase::Before => {
                matches!(fill, AnimationFillMode::Backwards | AnimationFillMode::Both)
            }
            CssAnimationPhase::After => {
                matches!(fill, AnimationFillMode::Forwards | AnimationFillMode::Both)
            }
            CssAnimationPhase::Active { .. } => {
                // Stylo's forward clock considers the end exclusive. This
                // sample is active even at that endpoint when playing backwards.
                animation.fill_mode = AnimationFillMode::Both;
                true
            }
        };
        if applies && let Some(time) = sample.current_time {
            apply_sample_time(animation, time);
        } else {
            animation.state = AnimationState::Canceled;
        }
    }
}

fn apply_sample_time(animation: &mut Animation, time: f64) {
    let progress = (time - animation.delay) / animation.duration;
    let iteration = progress.floor().max(0.0);
    let iteration = match animation.iteration_state {
        KeyframesIterationState::Finite(_, count) => {
            let iteration = iteration.min((count.ceil() - 1.0).max(0.0));
            animation.iteration_state = KeyframesIterationState::Finite(iteration, count);
            iteration
        }
        KeyframesIterationState::Infinite(_) => {
            animation.iteration_state = KeyframesIterationState::Infinite(iteration);
            iteration
        }
    };
    let odd_iteration = iteration % 2.0 == 1.0;
    animation.current_direction = match animation.direction {
        AnimationDirection::Normal => AnimationDirection::Normal,
        AnimationDirection::Reverse => AnimationDirection::Reverse,
        AnimationDirection::Alternate if odd_iteration => AnimationDirection::Reverse,
        AnimationDirection::Alternate => AnimationDirection::Normal,
        AnimationDirection::AlternateReverse if odd_iteration => AnimationDirection::Normal,
        AnimationDirection::AlternateReverse => AnimationDirection::Reverse,
    };
    // Each reconstructed effect is sampled at its own local time. Stylo's
    // progress state keeps that position independent of its construction time.
    animation.state = AnimationState::Paused(progress - iteration);
}

fn computed_text_size_adjust<'dom>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    style: &ComputedValues,
) -> Option<String> {
    // Stylo retains the specified percentage in its text-size-adjust value.
    let TextSizeAdjust::Percentage(percentage) =
        style.get_inherited_text().clone_text_size_adjust()
    else {
        return None;
    };
    let percentage = percentage.0;
    if !percentage.is_calc() {
        return None;
    }
    let stylist = context.shared.stylist;
    let parent = element
        .traversal_parent()
        .and_then(|parent| parent.borrow_data()?.styles.get_primary().cloned());
    let parent = parent.as_deref();
    let mut conditions = Default::default();
    let computation = computed::Context::new_for_animation(
        StyleBuilder::for_derived_style(stylist.device(), Some(stylist), style, parent),
        stylist.quirks_mode(),
        &mut conditions,
        ContainerSizeQuery::for_element(element, parent, false),
        &element,
        &mut context.thread_local.tree_counting_caches,
    );
    Some(percentage.to_computed_value(&computation).to_css_string())
}
