use super::*;
use std::collections::HashSet;
use style::{
    custom_properties::{
        Name, VariableValue, handle_invalid_at_computed_value_time,
        resolve_cascaded_custom_property,
    },
    properties::cascade::custom_properties_with_references,
};

struct PropertyStack<'a> {
    name: &'a Name,
    work: Option<PropertyWork<'a>>,
    depth: Option<usize>,
}

enum PropertyWork<'a> {
    Effects(Effects<'a>),
    Declaration(&'a Arc<VariableValue>),
}

#[derive(Default)]
struct Effects<'a> {
    samples: Vec<&'a EffectSample>,
    next: usize,
    underlying: Option<AnimationValue>,
}

pub(super) fn sample(
    values: &[EffectSample],
    important: Option<&HashSet<Name>>,
    projection: &mut AnimationProjection,
    context: &mut Context,
    base: &ComputedValues,
    guards: &StylesheetGuards,
    attributes: &mut AttributeTracker,
) {
    let mut indices = HashMap::new();
    let mut stacks = Vec::new();
    for sample in values {
        let PropertyDeclarationId::Custom(name) = sample.property.as_borrowed() else {
            continue;
        };
        if sample.kind != AnimationKind::CssTransition
            && important.is_some_and(|names| names.contains(name))
        {
            continue;
        }
        let index = *indices.entry(name).or_insert_with(|| {
            let index = stacks.len();
            stacks.push(PropertyStack {
                name,
                work: Some(PropertyWork::Effects(Effects::default())),
                depth: None,
            });
            index
        });
        let Some(PropertyWork::Effects(effects)) = &mut stacks[index].work else {
            unreachable!("animation property stack");
        };
        let samples = &mut effects.samples;
        // A complete replacement with known endpoints cannot use any of the
        // lower effects. Their variable references do not participate in sampling.
        if sample.from.as_ref().is_some_and(independent_endpoint)
            && sample.to.as_ref().is_some_and(independent_endpoint)
        {
            samples.clear();
        }
        samples.push(sample);
    }
    if stacks.is_empty() {
        return;
    }

    // A cascaded declaration such as --alias: var(--animated) must see the
    // sampled value, even if the alias is never animated itself.
    let aliases = custom_properties_with_references(context, base, guards);
    for (name, value) in &aliases {
        indices.entry(name).or_insert_with(|| {
            let index = stacks.len();
            stacks.push(PropertyStack {
                name,
                work: Some(PropertyWork::Declaration(value)),
                depth: None,
            });
            index
        });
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

            // Let Stylo discover the dependencies using the variable names
            // and fallbacks it actually evaluates. Resume this sample after
            // the referenced property has finished its whole effect stack.
            let mut deferred = None;
            let mut lookup = |name: &Name| {
                if deferred.is_some() {
                    return false;
                }
                deferred = indices
                    .get(name)
                    .copied()
                    .filter(|&i| stacks[i].work.is_some());
                deferred.is_none()
            };
            let value = match work {
                PropertyWork::Effects(effects) => interpolate_sample(
                    effects.samples[effects.next],
                    PropertyDeclarationId::Custom(stack.name),
                    context,
                    base,
                    attributes,
                    effects.underlying.as_ref(),
                    Some(&mut lookup),
                ),
                PropertyWork::Declaration(value) => {
                    resolve_cascaded_custom_property(
                        stack.name,
                        value,
                        stylist,
                        context,
                        attributes,
                        &mut lookup,
                    );
                    None
                }
            };
            if let Some(dependency) = deferred {
                if let Some(depth) = stacks[dependency].depth {
                    // All properties on the active path back to this lookup
                    // are cyclic. Expose their invalid-at-computed-time value
                    // before resuming any dependents outside the cycle.
                    for cyclic in active.drain(depth..) {
                        let stack = &mut stacks[cyclic];
                        if let Some(PropertyWork::Effects(effects)) = stack.work.take() {
                            let declaration = PropertyDeclaration::Custom(CustomDeclaration {
                                name: stack.name.clone(),
                                value: CustomDeclarationValue::CSSWideKeyword(
                                    CSSWideKeyword::Unset,
                                ),
                            });
                            let value = animation_value_from_declaration(
                                &declaration,
                                context,
                                base,
                                attributes,
                                None,
                            )
                            .expect("unset custom property value");
                            projection.apply(value, effects.samples.last().unwrap().kind, context);
                        } else {
                            handle_invalid_at_computed_value_time(
                                stack.name,
                                stylist.get_custom_property_registration(stack.name),
                                context,
                            );
                        }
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

fn independent_endpoint(declaration: &PropertyDeclaration) -> bool {
    let PropertyDeclaration::Custom(custom) = declaration else {
        return false;
    };
    match &custom.value {
        CustomDeclarationValue::Parsed(_) => true,
        CustomDeclarationValue::Unparsed(value) => !value.has_references(),
        CustomDeclarationValue::CSSWideKeyword(keyword) => !matches!(
            keyword,
            CSSWideKeyword::Revert | CSSWideKeyword::RevertRule | CSSWideKeyword::RevertLayer
        ),
    }
}
