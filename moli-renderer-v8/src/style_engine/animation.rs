//! Project sampled effects onto a derived style. Canonical before-change style
//! stays unanimated; layout and paint receive the sampled, typed Stylo values.
use super::MoliStyleEngine;
use crate::{
    animation_model::{AnimationKind, Easing, EffectSample},
    document_runtime::DomHandle,
    dom::native::DomHost,
};
use moli_animation::CssTime;
use selectors::Element as _;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};
use style::{
    computed_value_flags::ComputedValueFlags,
    context::{CascadeInputs, TreeCountingCaches},
    custom_properties::{
        Name, PropertyDependencyLookup, custom_property_dependencies_ready,
        substitute_with_property_lookup,
    },
    device::Device,
    dom::{AttributeTracker, DummyElementContext, ElementContext, TElement, TNode},
    properties::{
        CSSWideKeyword, ComputedValues, CustomDeclaration, CustomDeclarationValue, Importance,
        LonghandIdSet, OwnedPropertyDeclarationId, PrioritaryPropertyId, PropertyDeclaration,
        PropertyDeclarationBlock, PropertyDeclarationId, StyleBuilder,
        animated_properties::AnimationValue,
        cascade::{FirstLineReparenting, apply_animation_declaration},
    },
    properties_and_values::value::{AllowComputationallyDependent, SpecifiedValue},
    rule_cache::RuleCacheConditions,
    rule_tree::{CascadeLevel, CascadeOrigin, RuleCascadeFlags, RuleTree},
    servo_arc::Arc,
    shared_lock::StylesheetGuards,
    stylesheets::{container_rule::ContainerSizeQuery, layer_rule::LayerOrder},
    values::{
        animated::{Animate, Procedure},
        computed::{Context, ToComputedValue},
    },
};

mod dependencies;

pub(crate) struct AnimationStyleContext<'a> {
    pub(crate) parent: Option<&'a Arc<ComputedValues>>,
    pub(crate) device: Option<&'a Device>,
    pub(crate) container_sizes: Option<Rc<moli_selector::QueryContainerSizes>>,
    /// Include the `@starting-style` rules, which no other cascade applies.
    pub(crate) is_starting_style: bool,
}

pub(crate) fn has_starting_style(style: &ComputedValues) -> bool {
    RuleTree::has_starting_style(style.rules())
}

pub(crate) fn sampled_root_font_basis_changed(
    base: &Arc<ComputedValues>,
    sampled: &Arc<ComputedValues>,
) -> bool {
    if Arc::ptr_eq(base, sampled)
        || !sampled
            .flags
            .contains(ComputedValueFlags::IS_ROOT_ELEMENT_STYLE)
    {
        return false;
    }
    let base_font = base.get_font();
    let sampled_font = sampled.get_font();
    base.effective_zoom != sampled.effective_zoom
        || base.writing_mode != sampled.writing_mode
        || (!std::ptr::eq(base_font, sampled_font) && base_font != sampled_font)
}

pub(crate) struct TransitionDeclaration {
    pub(crate) property: OwnedPropertyDeclarationId,
    pub(crate) allow_discrete: bool,
    pub(crate) delay: CssTime,
    pub(crate) duration: Duration,
    pub(crate) easing: Rc<Easing>,
}

pub(crate) fn transition_declarations(values: &ComputedValues) -> Vec<TransitionDeclaration> {
    use style::values::computed::TransitionBehavior;
    let ui = values.get_ui();
    let easings = ui
        .transition_timing_function_iter()
        .map(|function| Rc::new(Easing::from_computed(function)))
        .collect::<Vec<_>>();
    super::property_metadata::transition_property_longhands(
        ui.transition_property_iter(),
        values.writing_mode,
    )
    .into_iter()
    .map(|(property, index)| TransitionDeclaration {
        property,
        allow_discrete: ui.transition_behavior_mod(index) == TransitionBehavior::AllowDiscrete,
        delay: CssTime::from_seconds(f64::from(ui.transition_delay_mod(index).seconds()))
            .unwrap_or_default(),
        duration: moli_animation::duration(f64::from(ui.transition_duration_mod(index).seconds())),
        easing: Rc::clone(&easings[index % easings.len()]),
    })
    .collect()
}

fn animation_value_from_declaration(
    declaration: &PropertyDeclaration,
    context: &mut Context,
    base: &ComputedValues,
    attributes: &mut AttributeTracker,
    mut lookup: Option<PropertyDependencyLookup<'_>>,
) -> Option<AnimationValue> {
    let stylist = context.builder.stylist.expect("animation stylist");
    let substituted;
    let declaration = if let PropertyDeclaration::Custom(custom) = declaration
        && let CustomDeclarationValue::Unparsed(value) = &custom.value
        && let registration = stylist.get_custom_property_registration(&custom.name)
        && let Some(syntax) = registration.syntax.as_ref()
        && !syntax.is_universal()
    {
        if value.has_references() {
            // Substitution determines both the selected variable dependencies
            // and the units needed to compute the resulting registered value.
            let resolved = substitute_with_property_lookup(
                value,
                &context.builder.substitution_functions,
                stylist,
                context,
                attributes,
                lookup
                    .as_mut()
                    .map(|lookup| &mut **lookup as PropertyDependencyLookup<'_>),
            );
            let parsed = resolved.ok().and_then(|result| {
                let mut input = cssparser::Parser::new(&result.css);
                if let Ok(keyword) = input.try_parse(CSSWideKeyword::parse)
                    && input.is_exhausted()
                {
                    return Some(CustomDeclarationValue::CSSWideKeyword(keyword));
                }
                if let Some(lookup) = lookup.as_mut()
                    && !custom_property_dependencies_ready(
                        registration,
                        value,
                        &result.css,
                        context.is_root_element(),
                        &mut **lookup,
                    )
                {
                    return None;
                }
                let mut input = cssparser::Parser::new(&result.css);
                let parsed = SpecifiedValue::parse(
                    &mut input,
                    syntax,
                    &value.url_data,
                    None,
                    AllowComputationallyDependent::Yes,
                    result.attr_taint,
                )
                .ok()?;
                input
                    .is_exhausted()
                    .then(|| CustomDeclarationValue::Parsed(Arc::new(parsed)))
            });
            substituted = PropertyDeclaration::Custom(CustomDeclaration {
                name: custom.name.clone(),
                value: parsed.unwrap_or(CustomDeclarationValue::CSSWideKeyword(
                    CSSWideKeyword::Unset,
                )),
            });
            &substituted
        } else {
            if let Some(lookup) = lookup.as_mut()
                && !custom_property_dependencies_ready(
                    registration,
                    value,
                    &value.css,
                    context.is_root_element(),
                    &mut **lookup,
                )
            {
                return None;
            }
            declaration
        }
    } else {
        declaration
    };
    AnimationValue::from_declaration_with_property_lookup(
        declaration,
        context,
        base,
        stylist.device().default_computed_values(),
        attributes,
        lookup,
    )
}

fn interpolate_sample(
    sample: &EffectSample,
    id: PropertyDeclarationId<'_>,
    context: &mut Context,
    base: &ComputedValues,
    attributes: &mut AttributeTracker,
    underlying: Option<&AnimationValue>,
    mut lookup: Option<PropertyDependencyLookup<'_>>,
) -> Option<AnimationValue> {
    let mut resolve = |value: Option<&PropertyDeclaration>| {
        if let Some(value) = value {
            animation_value_from_declaration(
                value,
                context,
                base,
                attributes,
                lookup
                    .as_mut()
                    .map(|lookup| &mut **lookup as PropertyDependencyLookup<'_>),
            )
        } else {
            underlying
                .cloned()
                .or_else(|| AnimationValue::from_computed_values(id, base))
        }
    };
    let (left, right) = resolve(sample.from.as_ref()).zip(resolve(sample.to.as_ref()))?;
    Some(if sample.progress == 0.0 {
        left
    } else if sample.progress == 1.0 {
        right
    } else {
        left.animate(
            &right,
            Procedure::Interpolate {
                progress: sample.progress,
            },
        )
        .unwrap_or(if sample.progress < 0.5 { left } else { right })
    })
}

#[derive(Default)]
struct AnimationProjection {
    animations: PropertyDeclarationBlock,
    transitions: PropertyDeclarationBlock,
    recascade: bool,
}

impl AnimationProjection {
    fn apply(&mut self, computed: AnimationValue, kind: AnimationKind, context: &mut Context) {
        let declaration = computed.uncompute();
        match &declaration {
            PropertyDeclaration::CSSWideKeyword(_) | PropertyDeclaration::WithVariables(_) => {
                return;
            }
            PropertyDeclaration::Custom(custom) => {
                self.recascade = true;
                let registration = context
                    .builder
                    .stylist
                    .expect("animation stylist")
                    .get_custom_property_registration(&custom.name);
                let value = match &custom.value {
                    CustomDeclarationValue::Parsed(value) => Some(value.to_computed_value(context)),
                    CustomDeclarationValue::Unparsed(value) => Some(
                        style::properties_and_values::value::ComputedValue::universal(Arc::clone(
                            value,
                        )),
                    ),
                    // AnimationValue uncomputes the guaranteed-invalid value as `initial`.
                    CustomDeclarationValue::CSSWideKeyword(_) => None,
                };
                let properties = &mut context.builder.substitution_functions.custom_properties;
                if let Some(value) = value {
                    properties.insert(registration, &custom.name, value);
                } else {
                    properties.remove(registration, &custom.name);
                }
            }
            _ => self.recascade |= apply_animation_declaration(&declaration, context),
        }
        let block = if kind == AnimationKind::CssTransition {
            &mut self.transitions
        } else {
            &mut self.animations
        };
        block.push(declaration, Importance::Normal);
    }
}

pub(crate) fn transition_endpoints(
    property: PropertyDeclarationId<'_>,
    before: &ComputedValues,
    after: &ComputedValues,
) -> Option<(AnimationValue, AnimationValue)> {
    if !AnimationValue::is_different_for(property, before, after) {
        return None;
    }
    Some((
        transition_endpoint(property, before)?,
        transition_endpoint(property, after)?,
    ))
}

pub(crate) fn transition_endpoint(
    property: PropertyDeclarationId<'_>,
    style: &ComputedValues,
) -> Option<AnimationValue> {
    if let PropertyDeclarationId::Custom(name) = property {
        style.custom_properties().get_for_cssom(name)?;
    }
    AnimationValue::from_computed_values(property, style)
}

struct ImportantProperties {
    longhands: LonghandIdSet,
    custom: Option<HashSet<Name>>,
}

impl ImportantProperties {
    fn overrides(&self, id: PropertyDeclarationId<'_>, kind: AnimationKind) -> bool {
        kind != AnimationKind::CssTransition
            && match id {
                PropertyDeclarationId::Longhand(id) => self.longhands.contains(id),
                PropertyDeclarationId::Custom(name) => self
                    .custom
                    .as_ref()
                    .is_some_and(|names| names.contains(name)),
            }
    }
}

impl MoliStyleEngine {
    pub(crate) fn animation_parent_style(
        &self,
        host: &DomHost,
        handle: DomHandle,
    ) -> Option<(DomHandle, super::StyloComputedStyleSnapshot)> {
        self.dom_adapter.with_bound_host(host, |adapter| {
            let parent = adapter.element(host, handle)?.traversal_parent()?;
            let values = super::StyloComputedStyleSnapshot::from_element_styles(
                &parent.borrow_data()?.styles,
            );
            Some((DomHandle::new(parent.as_node().debug_id()), values))
        })
    }

    pub(crate) fn animation_device_for_root_style(
        &self,
        document: DomHandle,
        root: &Arc<ComputedValues>,
    ) -> Option<Device> {
        if !root
            .flags
            .contains(ComputedValueFlags::IS_ROOT_ELEMENT_STYLE)
        {
            return None;
        }
        let world = self.world_for_document(document);
        world.document_state.with_retained_style_system(|retained| {
            let current = retained.stylist.device();
            if current.has_root_style(root) {
                return None;
            }
            let key = &retained.key;
            let device = super::stylesheet::new_style_device_with_viewport(
                key.style_viewport(),
                key.environment,
                key.quirks_mode,
            );
            device.set_body_text_color(current.body_text_color());
            device.update_root_font_relative_state(root);
            Some(device)
        })
    }

    pub(crate) fn project_animation_values(
        &self,
        host: &DomHost,
        document: DomHandle,
        handle: DomHandle,
        base: &Arc<ComputedValues>,
        values: &[EffectSample],
        inputs: AnimationStyleContext<'_>,
    ) -> Arc<ComputedValues> {
        let parent_override = inputs.parent;
        if values.is_empty() && parent_override.is_none() && !inputs.is_starting_style {
            return base.clone();
        }
        let cascade_inputs = |style: &ComputedValues| {
            let mut cascade = CascadeInputs::new_from_style(style);
            if inputs.is_starting_style {
                cascade.included_cascade_flags = RuleCascadeFlags::STARTING_STYLE;
            }
            cascade
        };
        let world = self.world_for_document(document);
        self.dom_adapter.with_bound_host(host, |adapter| {
            if let Some(sizes) = inputs.container_sizes {
                adapter.use_frozen_container_sizes(document, sizes);
            }
            world.document_state.with_retained_style_system(|retained| {
                let _thread = moli_selector::StyloLayoutThreadGuard::enter();
                // Function calls in keyframes are resolved when sampling their values.
                adapter.use_shadow_cascades(&retained.shadow_cascade_data);
                let stylist = &retained.stylist;
                let device = inputs.device.unwrap_or_else(|| stylist.device());
                let parent = adapter.element(host, handle).and_then(|e| {
                    if base.pseudo().is_some() {
                        e.borrow_data().map(|data| data.styles.primary().clone())
                    } else {
                        e.traversal_parent()
                            .and_then(|e| e.borrow_data().map(|data| data.styles.primary().clone()))
                    }
                });
                let parent_changed = parent_override.is_some_and(|sampled| {
                    parent
                        .as_ref()
                        .is_none_or(|base| !Arc::ptr_eq(base, sampled))
                });
                let needs_new_base = parent_changed || inputs.is_starting_style;
                if values.is_empty() && !needs_new_base {
                    return base.clone();
                }
                let parent = parent_override.or(parent.as_ref());
                let mut conditions = RuleCacheConditions::default();
                let mut trees = TreeCountingCaches::default();
                // Re-cascade from the retained rule node, without changing the
                // canonical baseline. This handles inherited values, explicit
                // overrides and dependencies such as em/currentColor together.
                let inherited_base = if needs_new_base {
                    let guard = adapter.shared_lock().read();
                    stylist.cascade_style_and_visited_with_device(
                        device,
                        adapter.element(host, handle),
                        base.pseudo().as_ref(),
                        &cascade_inputs(base),
                        &StylesheetGuards::same(&guard),
                        parent.map(|v| &**v),
                        parent.map(|v| &**v),
                        FirstLineReparenting::No,
                        &Default::default(),
                        None,
                        &mut conditions,
                        &mut trees,
                    )
                } else {
                    base.clone()
                };
                let base = &inherited_base;
                let element = adapter.element(host, handle);
                let element_context = element
                    .as_ref()
                    .map_or(&DummyElementContext {} as &dyn ElementContext, |element| {
                        element
                    });
                let mut builder = StyleBuilder::for_derived_style(
                    device,
                    Some(stylist),
                    base,
                    parent.map(|v| &**v),
                );
                builder.is_root_element =
                    base.pseudo().is_none() && element.is_some_and(|e| e.is_root());
                let mut context = Context::new_for_animation(
                    builder,
                    stylist.quirks_mode(),
                    &mut conditions,
                    ContainerSizeQuery::for_option_element(
                        element,
                        parent.map(|style| &**style),
                        base.pseudo().is_some(),
                    ),
                    element_context,
                    &mut trees,
                );
                let mut attributes = AttributeTracker::new(element_context);
                let guard = adapter.shared_lock().read();
                let guards = StylesheetGuards::same(&guard);
                let overriding = base.rules().get_properties_overriding_animations(&guards);
                let mut important_longhands = LonghandIdSet::new();
                for id in overriding.0.iter() {
                    important_longhands.insert(id.to_physical(context.builder.writing_mode));
                }
                let important_custom = overriding.1.then(|| {
                    let mut names = std::collections::HashSet::new();
                    for node in base
                        .rules()
                        .self_and_ancestors()
                        .skip_while(|node| {
                            node.cascade_level().origin() == CascadeOrigin::Transitions
                        })
                        .take_while(|node| {
                            node.cascade_level() > CascadeLevel::new(CascadeOrigin::Animations)
                        })
                    {
                        let Some(source) = node.style_source() else {
                            continue;
                        };
                        for (declaration, importance) in source
                            .read(node.cascade_level().guard(&guards))
                            .declaration_importance_iter()
                        {
                            if importance.important()
                                && let PropertyDeclarationId::Custom(name) = declaration.id()
                            {
                                names.insert(name.clone());
                            }
                        }
                    }
                    names
                });
                let important = ImportantProperties {
                    longhands: important_longhands,
                    custom: important_custom,
                };
                let mut projection = AnimationProjection::default();
                dependencies::sample(
                    values,
                    &important,
                    &mut projection,
                    &mut context,
                    base,
                    &guards,
                    &mut attributes,
                );
                let uses_underlying = values.iter().any(|v| v.from.is_none() || v.to.is_none());
                let mut composited = HashMap::new();
                for sample in values {
                    let PropertyDeclarationId::Longhand(id) = sample.property.as_borrowed() else {
                        continue;
                    };
                    if PrioritaryPropertyId::from_longhand(id).is_some() {
                        continue;
                    }
                    // Explicit endpoints resolve logical declarations through
                    // Stylo. Use the same physical ID for underlying values.
                    let id = id.to_physical(context.builder.writing_mode);
                    if important.overrides(PropertyDeclarationId::Longhand(id), sample.kind) {
                        continue;
                    }
                    let Some(value) = interpolate_sample(
                        sample,
                        PropertyDeclarationId::Longhand(id),
                        &mut context,
                        base,
                        &mut attributes,
                        composited.get(&id),
                        None,
                    ) else {
                        continue;
                    };
                    if uses_underlying {
                        composited.insert(id, value.clone());
                    }
                    projection.apply(value, sample.kind, &mut context);
                }
                if !projection.recascade {
                    // for_derived_style leaves the rule node empty. SVG paint still
                    // needs the original declarations for local URLs and attribute overrides.
                    context.builder.rules = base.rules.clone();
                    return context.builder.build();
                }
                // Recompute dependent values and repeat style adjustment from
                // the authored declarations. Keep the canonical rule node intact.
                let container_units =
                    context.builder.flags.get() & ComputedValueFlags::USES_CONTAINER_UNITS;
                drop(context);
                let guard = adapter.shared_lock().read();
                let guards = StylesheetGuards::same(&guard);
                let mut inputs = cascade_inputs(base);
                for (origin, block) in [
                    (CascadeOrigin::Animations, projection.animations),
                    (CascadeOrigin::Transitions, projection.transitions),
                ] {
                    if block.is_empty() {
                        continue;
                    }
                    let sampled = Arc::new(adapter.shared_lock().wrap(block));
                    let rules = inputs
                        .rules
                        .take()
                        .unwrap_or_else(|| stylist.rule_tree().root().clone());
                    inputs.rules = Some(
                        stylist
                            .rule_tree()
                            .update_rule_at_level(
                                CascadeLevel::new(origin),
                                LayerOrder::root(),
                                Some(sampled.borrow_arc()),
                                &rules,
                                &guards,
                                &mut false,
                            )
                            .unwrap_or(rules),
                    );
                }
                let mut sampled_style = stylist.cascade_style_and_visited_with_device(
                    device,
                    adapter.element(host, handle),
                    base.pseudo().as_ref(),
                    &inputs,
                    &guards,
                    parent.map(|v| &**v),
                    parent.map(|v| &**v),
                    FirstLineReparenting::No,
                    &Default::default(),
                    None,
                    &mut conditions,
                    &mut trees,
                );
                // Interpolated declarations contain absolute lengths. Keep
                // the dependency on the container size used for those values.
                if !sampled_style.flags.contains(container_units) {
                    Arc::make_mut(&mut sampled_style)
                        .flags
                        .insert(container_units);
                }
                // Observations run serially on the Document owner. Temporary
                // animation rule nodes enter Stylo's free list when the sample
                // is dropped; periodically collect them even without a new
                // DOM/style reconciliation. Live sampled styles retain theirs.
                stylist.rule_tree().maybe_gc();
                sampled_style
            })
        })
    }
}
