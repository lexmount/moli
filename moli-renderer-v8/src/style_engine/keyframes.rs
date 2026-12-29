//! CSS animation inputs leave this adapter with decoded names, cyclically
//! matched timing, physical property identities and effective interval easing.
//! Specified declarations remain native so environment-dependent values are
//! resolved when sampled, rather than frozen during normalization.
use super::MoliStyleEngine;
use crate::{animation_model::CssTiming, document_runtime::DomHandle, dom::native::DomHost};
use moli_animation::{CssTime, FillMode, PlaybackDirection};
use style::{
    dom::TElement,
    properties::{
        CSSWideKeyword, Importance, LonghandId, PropertyDeclaration, PropertyDeclarationBlock,
        PropertyDeclarationId,
    },
    stylesheets::keyframes_rule::KeyframesStepValue,
    values::computed::{AnimationName, TimingFunction},
};

pub(crate) struct CssAnimationDeclaration {
    pub(crate) name: AnimationName,
    pub(crate) timing: CssTiming,
    pub(crate) timeline: CssAnimationTimeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CssAnimationTimeline {
    Document,
    None,
    UnresolvedProgress,
}

pub(crate) fn css_animation_declarations(
    values: &style::properties::ComputedValues,
) -> Vec<CssAnimationDeclaration> {
    use style::values::computed::{
        AnimationDirection, AnimationFillMode, AnimationPlayState, AnimationTimeline,
    };
    let ui = values.get_ui();
    ui.animation_name_iter()
        .enumerate()
        // `none` consumes a timing-list position even though it has no effect.
        .filter_map(|(index, name)| {
            name.as_atom()?;
            Some(CssAnimationDeclaration {
                name,
                timeline: match ui.animation_timeline_mod(index) {
                    AnimationTimeline::Auto => CssAnimationTimeline::Document,
                    AnimationTimeline::Timeline(name) if name.value.is_none() => {
                        CssAnimationTimeline::None
                    }
                    _ => CssAnimationTimeline::UnresolvedProgress,
                },
                timing: CssTiming {
                    delay: CssTime::from_seconds(f64::from(
                        ui.animation_delay_mod(index).seconds(),
                    ))
                    .unwrap_or_default(),
                    duration: moli_animation::duration(f64::from(
                        ui.animation_duration_mod(index).seconds(),
                    ))
                    .into(),
                    iterations: f64::from(ui.animation_iteration_count_mod(index).0),
                    paused: ui.animation_play_state_mod(index) == AnimationPlayState::Paused,
                    fill: match ui.animation_fill_mode_mod(index) {
                        AnimationFillMode::None => FillMode::None,
                        AnimationFillMode::Backwards => FillMode::Backwards,
                        AnimationFillMode::Forwards => FillMode::Forwards,
                        AnimationFillMode::Both => FillMode::Both,
                    },
                    easing: ui.animation_timing_function_mod(index),
                    direction: match ui.animation_direction_mod(index) {
                        AnimationDirection::Normal => PlaybackDirection::Normal,
                        AnimationDirection::Reverse => PlaybackDirection::Reverse,
                        AnimationDirection::Alternate => PlaybackDirection::Alternate,
                        AnimationDirection::AlternateReverse => PlaybackDirection::AlternateReverse,
                    },
                },
            })
        })
        .collect()
}

pub(crate) struct ResolvedKeyframe {
    pub(crate) offset: f64,
    pub(crate) declarations: Vec<PropertyDeclaration>,
    pub(crate) easing: TimingFunction,
}

impl MoliStyleEngine {
    /// The caller has observed the element's canonical style. Its retained
    /// Stylist owns media/supports, cascade layers, tree scopes and name lookup.
    pub(crate) fn resolved_animation_keyframes(
        &self,
        host: &DomHost,
        handle: DomHandle,
        name: &AnimationName,
        default_easing: &TimingFunction,
    ) -> Option<Vec<ResolvedKeyframe>> {
        let document = host.owner_document_handle(handle)?;
        let world = self.document_worlds.active_world(document)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            let writing_mode = element.borrow_data()?.styles.primary().writing_mode;
            let guard = adapter.shared_lock().read();
            world.document_state.with_retained_style_system(|retained| {
                adapter.use_shadow_cascades(&retained.shadow_cascade_data);
                let animation = retained.stylist.lookup_keyframes(name, element)?;
                let mut merged: Vec<(f64, TimingFunction, PropertyDeclarationBlock)> = Vec::new();
                for step in &animation.steps {
                    let KeyframesStepValue::Declarations { block } = &step.value else {
                        continue;
                    };
                    let offset = f64::from(step.start_offset.percentage.0);
                    let block = block.read_with(&guard);
                    let easing = block
                        .normal_declaration_iter()
                        .find_map(|declaration| match declaration {
                            PropertyDeclaration::AnimationTimingFunction(value) => value
                                .0
                                .first()
                                .and_then(|value| value.to_computed_value_without_context()),
                            PropertyDeclaration::CSSWideKeyword(value)
                                if declaration.id()
                                    == PropertyDeclarationId::Longhand(
                                        LonghandId::AnimationTimingFunction,
                                    ) =>
                            {
                                let inherited = (value.keyword == CSSWideKeyword::Inherit)
                                    .then(|| element.traversal_parent())
                                    .flatten()
                                    .and_then(|parent| {
                                        parent.borrow_data().map(|data| {
                                            data.styles
                                                .primary()
                                                .get_ui()
                                                .animation_timing_function_mod(0)
                                        })
                                    });
                                Some(inherited.unwrap_or_else(|| {
                                    retained
                                        .stylist
                                        .device()
                                        .default_computed_values()
                                        .get_ui()
                                        .animation_timing_function_mod(0)
                                }))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| default_easing.clone());
                    // CSS blocks cascade only within the same effective easing
                    // group. Preserve the group's earliest position, including
                    // when another easing group appears between its blocks.
                    let index = merged
                        .iter()
                        .enumerate()
                        .rev()
                        .take_while(|(_, (previous, _, _))| *previous == offset)
                        .find(|(_, (_, previous, _))| *previous == easing)
                        .map(|(index, _)| index)
                        .unwrap_or_else(|| {
                            merged.push((offset, easing, PropertyDeclarationBlock::new()));
                            merged.len() - 1
                        });
                    let destination = &mut merged[index].2;
                    for declaration in block.normal_declaration_iter() {
                        // Resolve logical aliases before cascading, so an
                        // explicit physical endpoint shares the same track and
                        // same-frame declaration order remains authoritative.
                        destination.push(declaration.to_physical(writing_mode), Importance::Normal);
                    }
                }
                Some(
                    merged
                        .into_iter()
                        .map(|(offset, easing, block)| ResolvedKeyframe {
                            offset,
                            easing,
                            declarations: block
                                .declarations()
                                .iter()
                                .filter(|declaration| declaration.id().is_animatable())
                                .cloned()
                                .collect(),
                        })
                        .collect(),
                )
            })
        })
    }
}
