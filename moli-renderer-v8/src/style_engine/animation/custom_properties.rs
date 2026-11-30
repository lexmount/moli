use super::*;
use std::collections::HashSet;
use style::custom_properties::Name;

struct PropertyStack<'a> {
    name: &'a Name,
    samples: Vec<&'a EffectSample>,
    next: usize,
    underlying: Option<AnimationValue>,
    depth: Option<usize>,
}

impl PropertyStack<'_> {
    fn complete(&self) -> bool {
        self.next == self.samples.len()
    }
}

pub(super) fn sample(
    values: &[EffectSample],
    important: Option<&HashSet<Name>>,
    projection: &mut AnimationProjection,
    context: &mut Context,
    base: &ComputedValues,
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
                samples: Vec::new(),
                next: 0,
                underlying: None,
                depth: None,
            });
            index
        });
        let samples = &mut stacks[index].samples;
        // A complete replacement with known endpoints cannot use any of the
        // lower effects. Their variable references do not participate in sampling.
        if sample.from.as_ref().is_some_and(independent_endpoint)
            && sample.to.as_ref().is_some_and(independent_endpoint)
        {
            samples.clear();
        }
        samples.push(sample);
    }

    let mut active = Vec::new();
    for root in 0..stacks.len() {
        if stacks[root].complete() {
            continue;
        }
        stacks[root].depth = Some(0);
        active.push(root);
        while let Some(index) = active.last().copied() {
            let stack = &stacks[index];
            let Some(sample) = stack.samples.get(stack.next).copied() else {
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
                    .filter(|&i| !stacks[i].complete());
                deferred.is_none()
            };
            let value = interpolate_sample(
                sample,
                PropertyDeclarationId::Custom(stack.name),
                context,
                base,
                attributes,
                stack.underlying.as_ref(),
                Some(&mut lookup),
            );
            if let Some(dependency) = deferred {
                if let Some(depth) = stacks[dependency].depth {
                    // All properties on the active path back to this lookup
                    // are cyclic. Expose their invalid-at-computed-time value
                    // before resuming any dependents outside the cycle.
                    for cyclic in active.drain(depth..) {
                        let stack = &mut stacks[cyclic];
                        let declaration = PropertyDeclaration::Custom(CustomDeclaration {
                            name: stack.name.clone(),
                            value: CustomDeclarationValue::CSSWideKeyword(CSSWideKeyword::Unset),
                        });
                        let value = animation_value_from_declaration(
                            &declaration,
                            context,
                            base,
                            attributes,
                            None,
                        )
                        .expect("unset custom property value");
                        projection.apply(value, stack.samples.last().unwrap().kind, context);
                        stack.next = stack.samples.len();
                        stack.depth = None;
                    }
                } else {
                    stacks[dependency].depth = Some(active.len());
                    active.push(dependency);
                }
                continue;
            }
            let stack = &mut stacks[index];
            stack.next += 1;
            if let Some(value) = value {
                if !stack.complete() {
                    stack.underlying = Some(value.clone());
                }
                projection.apply(value, sample.kind, context);
            }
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
