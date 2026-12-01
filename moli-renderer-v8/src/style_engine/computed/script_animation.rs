use std::{cmp::Ordering, collections::HashMap};

use moli_selector::StyloElement;
use moli_webapi::animation::{KeyframeEffectStyle, StyleKeyframe};
use style::{
    context::StyleContext,
    dom::{AttributeTracker, TElement},
    properties::{
        ComputedValues, LonghandId, OwnedPropertyDeclarationId, PropertyId,
        SourcePropertyDeclaration, StyleBuilder,
        animated_properties::{AnimationValue, AnimationValueMap},
        parse_one_declaration_into,
    },
    stylesheets::{CssRuleType, Origin, UrlExtraData, container_rule::ContainerSizeQuery},
    values::{
        animated::{Animate, Procedure},
        computed::{self, easing::TimingFunction},
        generics::easing::BeforeFlag,
        specified::animation::AnimationComposition,
    },
};
use style_traits::ParsingMode;

use super::{CssAnimationPseudoElement, DomHandle, DomHost};

#[derive(Clone, Copy)]
pub(crate) struct CssAnimationPosition {
    pub owner: DomHandle,
    pub pseudo_element: Option<CssAnimationPseudoElement>,
    pub index: usize,
}

impl CssAnimationPosition {
    pub(crate) fn compare(self, other: Self, host: &DomHost) -> Ordering {
        if self.owner == other.owner {
            return (self.pseudo_element, self.index).cmp(&(other.pseudo_element, other.index));
        }
        host.compare_handles_in_shadow_including_tree_order(self.owner, other.owner)
    }
}

pub(crate) struct ScriptAnimationSample {
    pub css_position: Option<CssAnimationPosition>,
    pub progress: f64,
    pub iteration: f64,
    pub effect: KeyframeEffectStyle,
}

pub(super) fn apply_script_animations<'dom>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    base: &ComputedValues,
    originating_style: Option<&ComputedValues>,
    url: &UrlExtraData,
    samples: &[ScriptAnimationSample],
    values: &mut AnimationValueMap,
) {
    let stylist = context.shared.stylist;
    let parent = if originating_style.is_some() {
        None
    } else {
        element
            .traversal_parent()
            .and_then(|parent| parent.borrow_data()?.styles.get_primary().cloned())
    };
    let parent = originating_style.or(parent.as_deref());
    let initial = stylist.device().default_computed_values();
    let mut conditions = Default::default();
    let mut computation = computed::Context::new_for_animation(
        StyleBuilder::for_derived_style(stylist.device(), Some(stylist), base, parent),
        stylist.quirks_mode(),
        &mut conditions,
        ContainerSizeQuery::for_element(element, parent, false),
        &element,
        &mut context.thread_local.tree_counting_caches,
    );
    let mut attributes = AttributeTracker::new(&element);
    for sample in samples {
        let mut tracks = HashMap::<OwnedPropertyDeclarationId, Vec<PropertyKeyframe>>::new();
        for frame in &sample.effect.keyframes {
            for (id, value) in computed_keyframe_values(
                frame,
                &mut computation,
                base,
                initial,
                url,
                &mut attributes,
                stylist.quirks_mode(),
            ) {
                tracks.entry(id).or_default().push(PropertyKeyframe {
                    offset: frame.offset,
                    easing: Some(&frame.easing),
                    composite: frame.composite,
                    value,
                });
            }
        }
        for (id, frames) in tracks {
            let underlying = values
                .get(&id)
                .cloned()
                .or_else(|| AnimationValue::from_computed_values(id.as_borrowed(), base));
            if let Some(value) = sample_property(frames, underlying.as_ref(), sample) {
                values.insert(id, value);
            }
        }
    }
}

fn computed_keyframe_values(
    frame: &StyleKeyframe,
    computation: &mut computed::Context<'_>,
    base: &ComputedValues,
    initial: &ComputedValues,
    url: &UrlExtraData,
    attributes: &mut AttributeTracker<'_>,
    quirks_mode: style::context::QuirksMode,
) -> impl Iterator<Item = (OwnedPropertyDeclarationId, AnimationValue)> {
    let mut properties = HashMap::<_, ((usize, bool), AnimationValue)>::new();
    for (property, text) in &frame.declarations {
        let shorthand_rank = match property {
            PropertyId::NonCustom(id) => id.as_shorthand().map_or(0, |id| id.longhands().count()),
            PropertyId::Custom(_) => 0,
        };
        let mut declarations = SourcePropertyDeclaration::default();
        if parse_one_declaration_into(
            &mut declarations,
            property.clone(),
            text,
            Origin::Author,
            url,
            None,
            ParsingMode::DEFAULT,
            quirks_mode,
            CssRuleType::Keyframe,
        )
        .is_err()
        {
            continue;
        }
        let declarations = declarations.drain();
        for declaration in declarations
            .declarations
            .chain(declarations.all_shorthand.declarations())
        {
            let logical = declaration
                .id()
                .as_longhand()
                .is_some_and(LonghandId::is_logical);
            let rank = (shorthand_rank, logical);
            let Some(value) = AnimationValue::from_declaration(
                &declaration,
                computation,
                base,
                initial,
                attributes,
            ) else {
                continue;
            };
            let id = value.id().to_owned();
            // Longhands and narrower shorthands take precedence. For equal ranks,
            // the keyframe's original IDL property order breaks ties.
            if properties
                .get(&id)
                .is_none_or(|(previous, _)| rank < *previous)
            {
                properties.insert(id, (rank, value));
            }
        }
    }
    properties.into_iter().map(|(id, (_, value))| (id, value))
}

struct PropertyKeyframe<'a> {
    offset: f64,
    easing: Option<&'a TimingFunction>,
    composite: AnimationComposition,
    value: AnimationValue,
}

impl PropertyKeyframe<'_> {
    fn implicit(offset: f64, value: &AnimationValue) -> Self {
        Self {
            offset,
            easing: None,
            composite: AnimationComposition::Replace,
            value: value.clone(),
        }
    }
}

fn sample_property(
    mut frames: Vec<PropertyKeyframe<'_>>,
    underlying: Option<&AnimationValue>,
    sample: &ScriptAnimationSample,
) -> Option<AnimationValue> {
    if frames.first()?.offset != 0.0 {
        frames.insert(0, PropertyKeyframe::implicit(0.0, underlying?));
    }
    if frames.last()?.offset != 1.0 {
        frames.push(PropertyKeyframe::implicit(1.0, underlying?));
    }
    let progress = sample.progress;
    let last = frames.last()?;
    let accumulated = sample.effect.accumulate_iterations.then_some(&last.value);
    let value_at = |frame: &PropertyKeyframe<'_>| {
        let procedure = match frame.composite {
            AnimationComposition::Replace => None,
            AnimationComposition::Add => Some(Procedure::Add),
            AnimationComposition::Accumulate => Some(Procedure::Accumulate { count: 1 }),
        };
        let value = underlying
            .zip(procedure)
            .and_then(|(underlying, procedure)| underlying.animate(&frame.value, procedure).ok())
            .unwrap_or_else(|| frame.value.clone());
        match accumulated {
            Some(last) if sample.iteration >= 1.0 => last
                .animate(
                    &value,
                    Procedure::Accumulate {
                        count: sample.iteration as u64,
                    },
                )
                .unwrap_or(value),
            _ => value,
        }
    };

    if progress < 0.0 && frames[1].offset == 0.0 {
        return Some(value_at(&frames[0]));
    }
    if progress >= 1.0 && frames[frames.len() - 2].offset == 1.0 {
        return Some(value_at(last));
    }
    let start_index = frames
        .partition_point(|frame| frame.offset < 1.0 && frame.offset <= progress)
        .saturating_sub(1);
    let (start, end) = (&frames[start_index], &frames[start_index + 1]);
    let distance = (progress - start.offset) / (end.offset - start.offset);
    let progress = start.easing.map_or(distance, |easing| {
        easing.calculate_output(distance, BeforeFlag::Unset, 1e-7)
    });
    let (from, to) = (value_at(start), value_at(end));
    Some(
        from.animate(&to, Procedure::Interpolate { progress })
            .unwrap_or(if progress < 0.5 { from } else { to }),
    )
}
