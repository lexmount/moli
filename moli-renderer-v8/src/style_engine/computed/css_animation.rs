use std::collections::{HashMap, HashSet};

use moli_selector::StyloElement;
use style::{
    animation::{Animation, AnimationState, ElementAnimationSet, KeyframesIterationState},
    context::{CascadeInputs, SharedStyleContext, StyleContext},
    dom::{TElement, TNode},
    properties::{
        ComputedValues, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
        StyleBuilder,
        longhands::animation_fill_mode::computed_value::single_value::T as AnimationFillMode,
    },
    rule_tree::{CascadeLevel, CascadeOrigin},
    servo_arc::Arc as ServoArc,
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
    CssAnimationPhase, CssAnimationSample, DomHandle, DomHost, MoliStyleEngine,
    StyloComputedStyleSnapshot, with_resolution_context,
};

impl MoliStyleEngine {
    /// Sample keyframes against the same DOM and cascade as the observed style.
    /// Keyframe values see the latest sibling order even when the base style is retained.
    pub(crate) fn css_animated_property_from_current_observation(
        &self,
        host: &DomHost,
        handle: DomHandle,
        style: &StyloComputedStyleSnapshot,
        property: &str,
        samples: &[CssAnimationSample],
    ) -> Option<String> {
        let base = &style.primary;
        let ui = base.get_ui();
        if !ui.specifies_animations() || base.get_box().clone_display().is_none() {
            return None;
        }
        let property_id = PropertyId::parse_enabled_for_all_content(property).ok()?;
        let declaration = match &property_id {
            PropertyId::NonCustom(id) => PropertyDeclarationId::Longhand(id.as_longhand()?),
            PropertyId::Custom(name) => PropertyDeclarationId::Custom(name),
        }
        .to_physical(base.writing_mode);
        let world = self.active_owner_document_world(host, handle)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            with_resolution_context(&world, adapter, |mut resolution| {
                let stylist = resolution.stylist();
                let mut animates_property = false;
                let mut animates_custom_property = false;
                for name in ui.animation_name_iter() {
                    let Some(keyframes) = name
                        .as_atom()
                        .and_then(|name| stylist.lookup_keyframes(name, element))
                    else {
                        continue;
                    };
                    for id in keyframes.properties_changed.iter() {
                        animates_property |= id.to_physical(base.writing_mode) == declaration;
                        animates_custom_property |= matches!(id, PropertyDeclarationId::Custom(_));
                    }
                }
                if !animates_property && !animates_custom_property {
                    return None;
                }
                let is_text_size_adjust =
                    declaration.as_longhand() == Some(LonghandId::TextSizeAdjust);
                let declaration = declaration.to_owned();
                resolution.with_stylo(|context| {
                    let shared = context.shared;
                    context.thread_local.current_dom_depth = element.as_node().depth();
                    let mut resolver = StyleResolverForElement::new(
                        element,
                        context,
                        RuleInclusion::All,
                        PseudoElementResolution::IfApplicable,
                    );
                    let mut animations = style_animations(element, shared, base, &mut resolver);
                    if animations.animations.is_empty() {
                        return None;
                    }
                    apply_sample_times(&mut animations, samples);
                    let sampled = animations.get_value_map_for_active_animations(0.0);
                    let Some(sampled) = sampled.filter(|values| {
                        values.contains_key(&declaration)
                            || values.keys().any(|id| {
                                matches!(id.as_borrowed(), PropertyDeclarationId::Custom(_))
                            })
                    }) else {
                        return if animates_property {
                            style.resolved_property_value(property)
                        } else {
                            None
                        };
                    };

                    let block = PropertyDeclarationBlock::from_animation_value_map(&sampled);
                    let block = ServoArc::new(adapter.shared_lock().wrap(block));
                    let mut inputs = CascadeInputs::new_from_style(base);
                    inputs.rules = Some(shared.stylist.rule_tree().update_rule_at_level(
                        CascadeLevel::new(CascadeOrigin::Animations),
                        LayerOrder::root(),
                        Some(block.borrow_arc()),
                        base.rules(),
                        &shared.guards,
                        &mut false,
                    )?);
                    let computed = resolver
                        .cascade_style_and_visited_with_default_parents(inputs)
                        .0;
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

fn style_animations<'dom>(
    element: StyloElement<'dom>,
    context: &SharedStyleContext,
    base: &ServoArc<ComputedValues>,
    resolver: &mut StyleResolverForElement<StyloElement<'dom>>,
) -> ElementAnimationSet {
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

fn apply_sample_times(animations: &mut ElementAnimationSet, samples: &[CssAnimationSample]) {
    let mut by_name = HashMap::<&str, Vec<&CssAnimationSample>>::new();
    for sample in samples {
        by_name.entry(&sample.name).or_default().push(sample);
    }
    for animation in animations.animations.iter_mut().rev() {
        // CSS preserves the last matching animation first when names repeat.
        let Some(sample) = by_name
            .get_mut::<str>(animation.name.as_ref())
            .and_then(Vec::pop)
        else {
            apply_sample_time(animation, 0.0);
            continue;
        };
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
