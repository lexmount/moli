use std::collections::{BTreeMap, HashSet};

use moli_selector::StyloElement;
use moli_webapi::animation::CssKeyframe;
use style::{
    context::{CascadeInputs, SharedStyleContext, StyleContext},
    dom::{TElement, TNode},
    properties::{
        ComputedValues, Importance, PropertyDeclaration, PropertyDeclarationBlock,
        PropertyDeclarationId, PropertyId,
    },
    properties_and_values::rule::Descriptors,
    rule_tree::{CascadeLevel, CascadeOrigin},
    selector_parser::PseudoElement,
    servo_arc::Arc,
    shared_lock::{Locked, SharedRwLock},
    style_resolver::{PseudoElementResolution, StyleResolverForElement},
    stylesheets::{
        keyframes_rule::{KeyframesAnimation, KeyframesStepValue},
        layer_rule::LayerOrder,
    },
    stylist::RuleInclusion,
    values::{
        computed::{Filter as ComputedFilter, Percentage, easing::TimingFunction},
        resolved::{self, ToResolvedValue},
        specified::animation::AnimationComposition,
    },
};
use style_traits::ToCss;

use super::{
    CssAnimationMetadata, DomHandle, DomHost, MoliStyleEngine,
    install_shadow_cascade_data_for_resolution, with_resolution_context,
};

impl MoliStyleEngine {
    pub(crate) fn css_keyframes_from_current_observation(
        &self,
        host: &DomHost,
        handle: DomHandle,
        metadata: &CssAnimationMetadata,
    ) -> Option<Vec<CssKeyframe>> {
        let base = &metadata.base_style;
        let index = metadata.index;
        let ui = base.get_ui();
        if index >= ui.animation_name_count() {
            return None;
        }
        let name = ui.animation_name_at(index);
        let name = name.as_atom()?;
        let name_text: &str = name.as_ref();
        if name_text != metadata.name {
            return None;
        }
        let easing = ui.animation_timing_function_mod(index);
        let pseudo = metadata
            .pseudo
            .as_ref()
            .map(|(pseudo, origin)| (pseudo.stylo(), &**origin));
        let world = self.active_owner_document_world(host, handle)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            install_shadow_cascade_data_for_resolution(&world, adapter);
            with_resolution_context(&world, adapter, |mut resolution| {
                resolution.with_stylo(|context| {
                    let animation = context.shared.stylist.lookup_keyframes(name, element)?;
                    context.thread_local.current_dom_depth = element.as_node().depth();
                    Some(compute_keyframes(
                        context,
                        element,
                        adapter.shared_lock(),
                        base,
                        animation,
                        easing,
                        pseudo.as_ref().map(|(pseudo, origin)| (pseudo, *origin)),
                    ))
                })
            })
        })
    }
}

struct KeyframeGroup {
    offset: f64,
    easing: TimingFunction,
    composite: Option<AnimationComposition>,
    declarations: PropertyDeclarationBlock,
}

fn compute_keyframes<'dom>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    lock: &SharedRwLock,
    base: &Arc<ComputedValues>,
    animation: &KeyframesAnimation,
    default_easing: TimingFunction,
    pseudo: Option<(&PseudoElement, &ComputedValues)>,
) -> Vec<CssKeyframe> {
    let shared = context.shared;
    let mut properties: BTreeMap<_, _> = animation
        .properties_changed
        .iter()
        .map(|id| id.to_physical(base.writing_mode))
        .filter(|id| match id {
            PropertyDeclarationId::Longhand(_) => true,
            PropertyDeclarationId::Custom(name) => !std::ptr::eq(
                shared.stylist.get_custom_property_registration(name),
                Descriptors::unregistered(),
            ),
        })
        .map(|id| (id.name().into_owned(), id))
        .collect();
    if properties.is_empty() {
        return Vec::new();
    }

    let guard = shared.guards.author;
    let mut groups: Vec<KeyframeGroup> = Vec::new();
    for step in &animation.steps {
        let KeyframesStepValue::Declarations { block } = &step.value else {
            continue;
        };
        let offset = f64::from(step.start_offset.percentage.0);
        let easing = step
            .get_animation_timing_function(guard)
            .and_then(|easing| easing.to_computed_value_without_context())
            .unwrap_or_else(|| default_easing.clone());
        let composite = step.get_animation_composition(guard);
        let existing = groups
            .iter_mut()
            .rev()
            .take_while(|group| group.offset == offset)
            .find(|group| group.easing == easing && group.composite == composite);
        let group = if let Some(group) = existing {
            group
        } else {
            groups.push(KeyframeGroup {
                offset,
                easing,
                composite,
                declarations: PropertyDeclarationBlock::new(),
            });
            groups.last_mut().expect("new keyframe group")
        };

        for declaration in block.read_with(guard).normal_declaration_iter() {
            if declaration.id().is_animatable() {
                group.declarations.push(
                    declaration.to_physical(base.writing_mode),
                    Importance::Normal,
                );
            }
        }
    }

    let mut resolver = StyleResolverForElement::new(
        element,
        context,
        RuleInclusion::All,
        PseudoElementResolution::IfApplicable,
    );
    let mut frames: Vec<_> = groups
        .into_iter()
        .map(|group| {
            let has_properties = group
                .declarations
                .normal_declaration_iter()
                .any(|decl| properties.contains_key(decl.id().name().as_ref()));
            let declarations = if has_properties {
                let block = Arc::new(lock.wrap(group.declarations));
                let style = resolve_keyframe(&mut resolver, shared, element, base, &block, pseudo);
                block
                    .read_with(guard)
                    .normal_declaration_iter()
                    .filter_map(|decl| {
                        let name = decl.id().name();
                        if properties.contains_key(name.as_ref()) {
                            Some((
                                name.into_owned(),
                                serialize_keyframe_declaration(decl, &style),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            CssKeyframe {
                offset: group.offset,
                easing: group.easing.to_css_string(),
                composite: group.composite,
                declarations,
            }
        })
        .collect();

    // The stylesheet's property set also includes named timeline ranges.
    // Only percentage keyframes contribute on a document timeline.
    let declared: HashSet<_> = frames
        .iter()
        .flat_map(|frame| frame.declarations.iter().map(|(name, _)| name.as_str()))
        .collect();
    properties.retain(|name, _| declared.contains(name.as_str()));
    if properties.is_empty() {
        return Vec::new();
    }
    let easing = default_easing.to_css_string();
    fill_endpoint(&mut frames, 0.0, &easing, base, &properties);
    fill_endpoint(&mut frames, 1.0, &easing, base, &properties);
    frames
}

fn resolve_keyframe<'dom>(
    resolver: &mut StyleResolverForElement<StyloElement<'dom>>,
    shared: &SharedStyleContext,
    element: StyloElement<'dom>,
    base: &Arc<ComputedValues>,
    block: &Arc<Locked<PropertyDeclarationBlock>>,
    pseudo: Option<(&PseudoElement, &ComputedValues)>,
) -> Arc<ComputedValues> {
    // Compute the values declared by this keyframe while keeping the element's
    // inherited values, variables, and rule context. The sampling cascade will
    // decide later whether the animated values win over important declarations.
    let mut inputs = CascadeInputs::new_from_style(base);
    let rules = shared.stylist.rule_tree().update_rule_at_level(
        CascadeLevel::new(CascadeOrigin::Transitions),
        LayerOrder::root(),
        Some(block.borrow_arc()),
        base.rules(),
        &shared.guards,
        &mut false,
    );
    if let Some(rules) = rules {
        inputs.rules = Some(rules);
        if let Some((pseudo, origin)) = pseudo {
            shared.stylist.compute_pseudo_element_style_with_inputs(
                inputs,
                pseudo,
                &shared.guards,
                Some(origin),
                Some(element),
            )
        } else {
            resolver
                .cascade_style_and_visited_with_default_parents(inputs)
                .0
        }
    } else {
        base.clone()
    }
}

fn serialize_keyframe_declaration(decl: &PropertyDeclaration, style: &ComputedValues) -> String {
    let id = decl.id();
    let (specified, computed) = match decl {
        PropertyDeclaration::Filter(filters) => (&filters.0, style.clone_filter().0),
        PropertyDeclaration::BackdropFilter(filters) => {
            (&filters.0, style.clone_backdrop_filter().0)
        }
        _ => return style.computed_value_to_string(id),
    };
    if specified.is_empty() || specified.len() != computed.len() {
        return style.computed_value_to_string(id);
    }
    let context = resolved::Context {
        style,
        for_property: PropertyId::NonCustom(id.as_longhand().expect("filter longhand").into()),
        current_longhand: id.as_longhand(),
    };
    // Stylo normalizes percentages for interpolation. Preserve a declared
    // percentage when serializing the keyframe, with other arguments resolved.
    computed
        .iter()
        .cloned()
        .zip(specified.iter())
        .map(|(computed, specified)| {
            if let Some((name, factor)) = filter_factor(&computed)
                && specified.to_css_string().contains('%')
            {
                return format!("{name}({})", Percentage(factor).to_css_string());
            }
            computed.to_resolved_value(&context).to_css_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn filter_factor(filter: &ComputedFilter) -> Option<(&'static str, f32)> {
    Some(match filter {
        ComputedFilter::Brightness(value) => ("brightness", value.0),
        ComputedFilter::Contrast(value) => ("contrast", value.0),
        ComputedFilter::Grayscale(value) => ("grayscale", value.0),
        ComputedFilter::Invert(value) => ("invert", value.0),
        ComputedFilter::Opacity(value) => ("opacity", value.0),
        ComputedFilter::Saturate(value) => ("saturate", value.0),
        ComputedFilter::Sepia(value) => ("sepia", value.0),
        _ => return None,
    })
}

fn fill_endpoint(
    frames: &mut Vec<CssKeyframe>,
    offset: f64,
    easing: &str,
    base: &ComputedValues,
    properties: &BTreeMap<String, PropertyDeclarationId<'_>>,
) {
    let start = frames.partition_point(|frame| frame.offset < offset);
    let end = frames.partition_point(|frame| frame.offset <= offset);
    let declared: HashSet<_> = frames[start..end]
        .iter()
        .flat_map(|frame| frame.declarations.iter().map(|(name, _)| name.as_str()))
        .collect();
    let missing: Vec<_> = properties
        .iter()
        .filter(|(name, _)| !declared.contains(name.as_str()))
        .map(|(name, id)| (name.clone(), base.computed_value_to_string(*id)))
        .collect();
    if missing.is_empty() {
        return;
    }
    if let Some(frame) = frames[start..end]
        .iter_mut()
        .find(|frame| frame.easing == easing && frame.composite.is_none())
    {
        frame.declarations.extend(missing);
    } else {
        frames.insert(
            end,
            CssKeyframe {
                offset,
                easing: easing.to_owned(),
                composite: Some(AnimationComposition::Replace),
                declarations: missing,
            },
        );
    }
}
