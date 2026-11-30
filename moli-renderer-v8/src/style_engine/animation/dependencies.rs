use super::*;
use style::{
    custom_properties::{
        VariableValue, handle_invalid_at_computed_value_time, resolve_cascaded_custom_property,
    },
    properties::cascade::AnimationDependencyDeclarations,
};

struct PropertyStack<'a> {
    id: PropertyDeclarationId<'a>,
    work: Option<PropertyWork<'a>>,
    depth: Option<usize>,
}

enum PropertyWork<'a> {
    Effects(Effects<'a>),
    CustomDeclaration(&'a Arc<VariableValue>),
    PrioritaryDeclaration(PrioritaryPropertyId),
}

#[derive(Default)]
struct Effects<'a> {
    samples: Vec<&'a EffectSample>,
    next: usize,
    underlying: Option<AnimationValue>,
}

impl<'a> Effects<'a> {
    fn push(&mut self, sample: &'a EffectSample) {
        // Try the highest complete replacement first. Its endpoints can read
        // other properties during substitution, without using the lower stack.
        if has_both_endpoints(sample) {
            self.next = self.samples.len();
        }
        self.samples.push(sample);
    }

    fn retry_lower_effects(&mut self) -> bool {
        if self.next == 0
            || self.underlying.is_some()
            || !has_both_endpoints(self.samples[self.next])
        {
            return false;
        }
        // This candidate yielded no value. Drop it and try the next complete
        // sample below it, keeping the upper samples with missing endpoints.
        self.samples.remove(self.next);
        self.next = self.samples[..self.next]
            .iter()
            .rposition(|sample| has_both_endpoints(sample))
            .unwrap_or(0);
        true
    }
}

fn has_both_endpoints(sample: &EffectSample) -> bool {
    sample.from.is_some() && sample.to.is_some()
}

pub(super) fn sample(
    values: &[EffectSample],
    important: &ImportantProperties,
    projection: &mut AnimationProjection,
    context: &mut Context,
    base: &ComputedValues,
    guards: &StylesheetGuards,
    attributes: &mut AttributeTracker,
) {
    let mut indices = HashMap::new();
    let mut stacks = Vec::new();
    for sample in values {
        let id = sample.property.as_borrowed();
        if matches!(id, PropertyDeclarationId::Longhand(id) if PrioritaryPropertyId::from_longhand(id).is_none())
            || important.overrides(id, sample.kind)
        {
            continue;
        }
        let index = *indices.entry(id).or_insert_with(|| {
            let index = stacks.len();
            stacks.push(PropertyStack {
                id,
                work: Some(PropertyWork::Effects(Effects::default())),
                depth: None,
            });
            index
        });
        let Some(PropertyWork::Effects(effects)) = &mut stacks[index].work else {
            unreachable!("animation property stack");
        };
        effects.push(sample);
    }
    if stacks.is_empty() {
        return;
    }

    // A cascaded declaration such as --alias: var(--animated) must see the
    // sampled value, even if the alias is never animated itself.
    let declarations = AnimationDependencyDeclarations::new(context, base, guards);
    for (name, value) in &declarations.custom {
        add_cascaded_property(
            PropertyDeclarationId::Custom(name),
            PropertyWork::CustomDeclaration(value),
            &mut indices,
            &mut stacks,
        );
    }
    for id in PrioritaryPropertyId::each().filter(|&id| declarations.has_prioritary(id)) {
        add_cascaded_property(
            PropertyDeclarationId::Longhand(id.to_longhand()),
            PropertyWork::PrioritaryDeclaration(id),
            &mut indices,
            &mut stacks,
        );
    }

    let stylist = context.builder.stylist.expect("animation stylist");
    let mut active = Vec::new();
    for root in 0..stacks.len() {
        if stacks[root].work.is_none() {
            continue;
        }
        stacks[root].depth = Some(0);
        active.push(root);
        while let Some(index) = active.last().copied() {
            let stack = &stacks[index];
            let Some(work) = &stack.work else {
                stacks[index].depth = None;
                active.pop();
                continue;
            };

            // Follow Stylo's static priority dependencies and the references
            // found during actual substitution and registered value resolution.
            let mut deferred = None;
            let mut lookup = |id: PropertyDeclarationId<'_>| {
                if deferred.is_some() {
                    return false;
                }
                deferred = indices
                    .get(&id)
                    .copied()
                    .filter(|&i| stacks[i].work.is_some());
                deferred.is_none()
            };
            let priority = stack
                .id
                .as_longhand()
                .and_then(PrioritaryPropertyId::from_longhand);
            let ready = priority.is_none_or(|id| {
                id.dependencies()
                    .iter()
                    .all(|dep| lookup(PropertyDeclarationId::Longhand(dep.to_longhand())))
            });
            let value = if !ready {
                None
            } else {
                match work {
                    PropertyWork::Effects(effects) => interpolate_sample(
                        effects.samples[effects.next],
                        stack.id,
                        context,
                        base,
                        attributes,
                        effects.underlying.as_ref(),
                        Some(&mut lookup),
                    ),
                    PropertyWork::CustomDeclaration(value) => {
                        let PropertyDeclarationId::Custom(name) = stack.id else {
                            unreachable!("cascaded custom property id")
                        };
                        resolve_cascaded_custom_property(
                            name,
                            value,
                            stylist,
                            context,
                            attributes,
                            &mut lookup,
                        );
                        None
                    }
                    PropertyWork::PrioritaryDeclaration(id) => {
                        declarations.apply_prioritary(*id, context, attributes, &mut lookup);
                        None
                    }
                }
            };
            if let Some(dependency) = deferred {
                if let Some(depth) = stacks[dependency].depth {
                    // All properties on the active path back to this lookup
                    // are cyclic. Expose their invalid-at-computed-time value
                    // before resuming any dependents outside the cycle.
                    for cyclic in active.drain(depth..) {
                        let stack = &mut stacks[cyclic];
                        let work = stack.work.take().expect("active dependency");
                        invalidate_dependency(
                            stack.id, work, important, projection, context, base, attributes,
                        );
                        stack.depth = None;
                    }
                } else {
                    stacks[dependency].depth = Some(active.len());
                    active.push(dependency);
                }
                continue;
            }
            let stack = &mut stacks[index];
            if let Some(PropertyWork::Effects(effects)) = &mut stack.work {
                if value.is_none() && effects.retry_lower_effects() {
                    continue;
                }
                let kind = effects.samples[effects.next].kind;
                effects.next += 1;
                let complete = effects.next == effects.samples.len();
                if let Some(value) = value {
                    if !complete {
                        effects.underlying = Some(value.clone());
                    }
                    projection.apply(value, kind, context);
                }
                if !complete {
                    continue;
                }
            }
            stack.work = None;
        }
    }
}

fn add_cascaded_property<'a>(
    id: PropertyDeclarationId<'a>,
    work: PropertyWork<'a>,
    indices: &mut HashMap<PropertyDeclarationId<'a>, usize>,
    stacks: &mut Vec<PropertyStack<'a>>,
) {
    indices.entry(id).or_insert_with(|| {
        let index = stacks.len();
        stacks.push(PropertyStack {
            id,
            work: Some(work),
            depth: None,
        });
        index
    });
}

fn invalidate_dependency(
    id: PropertyDeclarationId<'_>,
    work: PropertyWork<'_>,
    important: &ImportantProperties,
    projection: &mut AnimationProjection,
    context: &mut Context,
    base: &ComputedValues,
    attributes: &mut AttributeTracker,
) {
    let declaration = match id {
        PropertyDeclarationId::Custom(name) => {
            if matches!(work, PropertyWork::CustomDeclaration(_)) {
                let stylist = context.builder.stylist.expect("animation stylist");
                handle_invalid_at_computed_value_time(
                    name,
                    stylist.get_custom_property_registration(name),
                    context,
                );
                return;
            }
            PropertyDeclaration::Custom(CustomDeclaration {
                name: name.clone(),
                value: CustomDeclarationValue::CSSWideKeyword(CSSWideKeyword::Unset),
            })
        }
        PropertyDeclarationId::Longhand(id) => {
            PropertyDeclaration::css_wide_keyword(id, CSSWideKeyword::Unset)
        }
    };
    if let Some(value) =
        animation_value_from_declaration(&declaration, context, base, attributes, None)
    {
        let kind = match work {
            PropertyWork::Effects(effects) => effects.samples.last().unwrap().kind,
            // Preserve an unset cascaded priority value through the final
            // recascade, where the already-resolved variables hide the cycle.
            _ if important.overrides(id, AnimationKind::Script) => AnimationKind::CssTransition,
            _ => AnimationKind::Script,
        };
        projection.apply(value, kind, context);
    }
}
