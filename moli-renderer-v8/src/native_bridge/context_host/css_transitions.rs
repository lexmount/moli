use std::collections::{HashMap, HashSet};

use style::{
    animation::{AnimationState, ElementAnimationSet, Transition},
    properties::animated_properties::AnimationValue,
    servo_arc::Arc,
};
use style_traits::ToCss;

use super::{PageScriptHost, WindowDocumentTaskTarget, css_animations::StyleStamp};
use crate::native_bridge::element::StyleObservation;
use crate::style_engine::{CssAnimationPseudoElement, CssTransitionStyle, CssTransitionStyles};
use crate::{context_bootstrap::css_transitions as animation, document_runtime::DomHandle};
use moli_webapi::animation::{animation_creation_order, effect_timing::EffectTiming};

const TRANSITION_TARGETS: [Option<CssAnimationPseudoElement>; 4] = [
    None,
    Some(CssAnimationPseudoElement::Marker),
    Some(CssAnimationPseudoElement::Before),
    Some(CssAnimationPseudoElement::After),
];

#[derive(Default)]
pub(super) struct CssTransitions {
    documents: HashMap<WindowDocumentTaskTarget, TransitionDocument>,
}

#[derive(Default)]
struct TransitionDocument {
    elements: HashMap<DomHandle, TransitionElement>,
    styles: Option<StyleStamp>,
    observe_all: bool,
    pending: Vec<PendingTransitionEvent>,
}

struct TransitionElement {
    styles: CssTransitionStyles,
    effects: [Vec<TransitionEffect>; TRANSITION_TARGETS.len()],
}

struct TransitionEffect {
    model: Transition,
    original_timing: EffectTiming,
    animation: v8::Global<v8::Object>,
    phase: animation::TransitionPhase,
}

pub(super) struct PendingTransitionEvent {
    pub target: DomHandle,
    pub pseudo_element: Option<CssAnimationPseudoElement>,
    pub animation: v8::Global<v8::Object>,
    pub animation_order: u64,
    pub event: animation::TransitionEvent,
}

impl PageScriptHost {
    pub(crate) fn seed_css_transition_styles(&mut self, document: DomHandle) {
        let Some(target) = self
            .owner_dispatch_scope_for_node(document)
            .and_then(|scope| self.current_window_document_task_target_for_dispatch_scope(scope))
        else {
            return;
        };
        let state = self.css_transitions.documents.get(&target);
        let stamp = self.animation_style_stamp(document);
        if state.is_some_and(|state| state.observe_all && state.styles == Some(stamp)) {
            return;
        }
        let observes_transitions = state.is_some_and(|state| state.observe_all);
        if !observes_transitions && !self.document_may_have_css_transition_declarations(document) {
            return;
        }
        let is_element = |handle| {
            self.dom_host()
                .node(handle)
                .is_some_and(|node| node.as_element().is_some())
        };
        let Some(root) = self
            .dom_host()
            .child_handles(document)
            .find(|&handle| is_element(handle))
        else {
            return;
        };
        let mut observation = StyleObservation::new(self);
        // Bring the retained stylesheets and inline declarations up to date
        // before deciding whether the document needs transition snapshots.
        let root_style = observation.read(root);
        if !observes_transitions
            && !self
                .style_engine
                .observed_document_may_have_css_transitions(self.dom_host(), document)
        {
            return;
        }
        let snapshots = self
            .dom_host()
            .shadow_including_subtree(root)
            .filter(|&handle| {
                is_element(handle)
                    && state.is_none_or(|state| !state.elements.contains_key(&handle))
            })
            .filter_map(|handle| {
                let styles = if handle == root {
                    root_style.transition_styles()
                } else {
                    observation.read(handle).transition_styles()
                }?;
                Some((
                    handle,
                    TransitionElement {
                        styles,
                        effects: Default::default(),
                    },
                ))
            })
            .collect::<Vec<_>>();
        // An existing snapshot still supplies the before-change style for a
        // transition requested by script during parsing.
        let stamp = self.animation_style_stamp(document);
        let state = self.css_transitions.documents.entry(target).or_default();
        if state.elements.is_empty() {
            state.styles = Some(stamp);
        }
        state.observe_all = true;
        state.elements.extend(snapshots);
    }

    pub(crate) fn disconnect_css_transitions(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        roots: &[DomHandle],
    ) {
        if self.css_transitions.documents.is_empty() {
            return;
        }
        for &root in roots {
            let Some(document) = self.window_document_task_target_for_node(scope, root) else {
                continue;
            };
            let Some(state) = self.css_transitions.documents.get(&document) else {
                continue;
            };
            // Ordinary reinsertion may reconnect the subtree before the next
            // style change. Drop its old styles and effects at removal time.
            let handles = self
                .dom_host()
                .shadow_including_subtree(root)
                .filter(|handle| state.elements.contains_key(handle))
                .collect::<Vec<_>>();
            for handle in handles {
                self.observe_transition_styles_in_document(scope, document, handle, None, None);
            }
        }
    }

    pub(crate) fn observe_css_transition_styles<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        target: Option<v8::Local<'s, v8::Object>>,
        styles: Option<CssTransitionStyles>,
    ) {
        let Some(document) = self.window_document_task_target_for_node(scope, handle) else {
            return;
        };
        self.observe_transition_styles_in_document(scope, document, handle, target, styles);
    }

    pub(crate) fn observe_css_transition_style_read<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        styles: Option<CssTransitionStyles>,
    ) {
        let Some(document) = self.window_document_task_target_for_node(scope, handle) else {
            return;
        };
        let observes_document = styles
            .as_ref()
            .is_some_and(CssTransitionStyles::specifies_transitions);
        self.observe_transition_styles_in_document(scope, document, handle, None, styles);
        if observes_document
            && let Some(document_handle) = self.dom_host().owner_document_handle(handle)
        {
            self.observe_transition_events(document);
            self.refresh_css_transition_styles(scope, document, document_handle, Some(handle));
        }
    }

    pub(crate) fn flush_css_transition_styles_for_node(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        if self.css_transitions.documents.is_empty() || !self.dom_host().is_connected(handle) {
            return;
        }
        if let Some(target) = self.window_document_task_target_for_node(scope, handle)
            && let Some(document) = self.dom_host().owner_document_handle(handle)
        {
            self.refresh_css_transition_styles(scope, target, document, None);
        }
    }

    fn observe_transition_styles_in_document<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        document: WindowDocumentTaskTarget,
        handle: DomHandle,
        target: Option<v8::Local<'s, v8::Object>>,
        styles: Option<CssTransitionStyles>,
    ) {
        let old = self
            .css_transitions
            .documents
            .get_mut(&document)
            .and_then(|state| state.elements.remove(&handle));
        let Some(styles) = styles else {
            if let Some(old) = old {
                self.retire_css_transition_effects(
                    scope,
                    document,
                    handle,
                    old.effects.into_iter().flatten(),
                );
            }
            return;
        };
        let mut retired = Vec::new();
        let effects = if let Some(mut old) = old {
            let host_ptr = self as *mut Self;
            let mut clock = None;
            for (pseudo, active) in TRANSITION_TARGETS.into_iter().zip(&mut old.effects) {
                let Some(before) = old.styles.for_target(pseudo) else {
                    continue;
                };
                let Some(after) = styles.for_target(pseudo) else {
                    retired.append(active);
                    continue;
                };
                if Arc::ptr_eq(before.values, after.values)
                    || (active.is_empty() && !after.values.get_ui().specifies_transitions())
                {
                    continue;
                }
                let Some((target, now)) = *clock.get_or_insert_with(|| {
                    let target = target.or_else(|| {
                        self.native_bridge_mut()
                            .wrap_handle(scope, host_ptr, handle)
                    })?;
                    Some((target, animation::style_change_time(scope, target)?))
                }) else {
                    continue;
                };
                let (effects, mut removed) = self.update_transition_effects(
                    scope,
                    target,
                    handle,
                    (before, after),
                    std::mem::take(active),
                    now,
                );
                *active = effects;
                retired.append(&mut removed);
            }
            old.effects
        } else {
            Default::default()
        };
        self.css_transitions
            .documents
            .entry(document)
            .or_default()
            .elements
            .insert(handle, TransitionElement { styles, effects });
        self.retire_css_transition_effects(scope, document, handle, retired);
    }

    fn update_transition_effects<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        handle: DomHandle,
        styles: (CssTransitionStyle<'_>, CssTransitionStyle<'_>),
        mut old: Vec<TransitionEffect>,
        now: f64,
    ) -> (Vec<TransitionEffect>, Vec<TransitionEffect>) {
        let pseudo = styles.1.pseudo.map(|(pseudo, _)| pseudo);
        for effect in &mut old {
            let animation = v8::Local::new(scope, &effect.animation);
            animation::synchronize_clock(scope, animation, &mut effect.model, now);
        }
        let old_count = old.len();
        let mut transition_set = ElementAnimationSet {
            transitions: old.iter().map(|effect| effect.model.clone()).collect(),
            ..ElementAnimationSet::default()
        };
        let host_ptr = self as *mut Self;
        let effects = animation::base_effects(scope, host_ptr, handle, pseudo);
        let (before, after) = self.style_engine.update_css_transitions(
            self.dom_host(),
            handle,
            styles,
            &effects,
            now,
            &mut transition_set,
        );
        let mut created = transition_set.transitions.split_off(old_count);
        created.sort_by_cached_key(|model| model.property_animation.property_id().to_css_string());
        let displayed_effects = if created.is_empty() {
            Vec::new()
        } else {
            old.iter()
                .filter_map(|effect| {
                    let object = v8::Local::new(scope, &effect.animation);
                    animation::displayed_effect(scope, object, target, pseudo)
                })
                .collect()
        };
        let displayed_values = self.style_engine.transition_start_values(
            self.dom_host(),
            handle,
            &before,
            styles.0.pseudo.map(|(_, owner)| owner),
            &displayed_effects,
        );
        let mut new_effects = Vec::with_capacity(created.len());
        for mut model in created {
            let id = model.property_animation.property_id();
            let Some(from) = displayed_values
                .get(&id.to_owned())
                .cloned()
                .or_else(|| AnimationValue::from_computed_values(id, &before))
            else {
                continue;
            };
            let replaced = old
                .iter()
                .find(|effect| {
                    effect.model.property_animation.property_id() == id
                        && !matches!(
                            effect.model.state,
                            AnimationState::Canceled | AnimationState::Finished
                        )
                })
                .map(|effect| (&effect.model, &effect.original_timing));
            if let Some((animation, original_timing)) = animation::new_transition(
                scope,
                target,
                (&after, pseudo),
                &mut model,
                from,
                replaced,
                now,
            ) {
                new_effects.push(TransitionEffect {
                    model,
                    original_timing,
                    animation: v8::Global::new(scope, animation),
                    phase: animation::TransitionPhase::Idle,
                });
            }
        }
        let mut retired = Vec::new();
        let mut effects = Vec::with_capacity(old_count + new_effects.len());
        for (effect, model) in old.into_iter().zip(transition_set.transitions) {
            let id = model.property_animation.property_id();
            if model.state == AnimationState::Canceled
                || new_effects
                    .iter()
                    .any(|effect| effect.model.property_animation.property_id() == id)
            {
                retired.push(effect);
            } else {
                effects.push(TransitionEffect { model, ..effect });
            }
        }
        effects.extend(new_effects);
        (effects, retired)
    }

    fn retire_css_transition_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document: WindowDocumentTaskTarget,
        handle: DomHandle,
        effects: impl IntoIterator<Item = TransitionEffect>,
    ) {
        for effect in effects {
            let object = v8::Local::new(scope, &effect.animation);
            let reset_ready = animation::disassociate(scope, object);
            let sample = animation::sample(scope, object, effect.phase);
            let pseudo_element = animation::pseudo_element(scope, object);
            if let Some(state) = self.css_transitions.documents.get_mut(&document) {
                state.pending.extend(sample.events.into_iter().map(|event| {
                    PendingTransitionEvent {
                        target: handle,
                        pseudo_element,
                        animation: effect.animation.clone(),
                        animation_order: animation_creation_order(scope, object),
                        event,
                    }
                }));
            }
            if reset_ready {
                animation::enqueue_canceled_ready(scope, object);
            }
        }
    }

    pub(super) fn observe_transition_events(&mut self, target: WindowDocumentTaskTarget) {
        let state = self.css_transitions.documents.entry(target).or_default();
        if !state.observe_all {
            state.observe_all = true;
            state.styles = None;
        }
    }

    pub(super) fn queue_css_transition_style_changes(&mut self) {
        let mut dirty = Vec::new();
        let mut documents = std::mem::take(&mut self.css_transitions.documents);
        documents.retain(|target, state| {
            let dispatch_scope = target.dispatch_scope();
            if self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
                != Some(*target)
            {
                return false;
            }
            let Some(document) = self.window_document_handle_for_dispatch_scope(dispatch_scope)
            else {
                return true;
            };
            let stamp = self.animation_style_stamp(document);
            if state.styles == Some(stamp) {
                return true;
            }
            if state.observe_all
                || state.elements.values().any(|element| {
                    element.effects.iter().any(|effects| !effects.is_empty())
                        || element.styles.specifies_transitions()
                })
            {
                dirty.push(*target);
            } else {
                state.styles = Some(stamp);
                state.elements.retain(|handle, _| {
                    self.dom_host().is_connected(*handle)
                        && self.dom_host().owner_document_handle(*handle) == Some(document)
                });
            }
            true
        });
        self.css_transitions.documents = documents;
        for target in dirty {
            self.queue_animation_event_phase(target);
        }
    }

    fn refresh_css_transition_styles(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
        observed: Option<DomHandle>,
    ) {
        let stamp = self.animation_style_stamp(document);
        if let Some(state) = self.css_transitions.documents.get(&target)
            && state.styles != Some(stamp)
        {
            let mut handles: HashSet<_> = state.elements.keys().copied().collect();
            if state.observe_all {
                handles.extend(self.dom_host().shadow_including_subtree(document).filter(
                    |handle| {
                        self.dom_host()
                            .node(*handle)
                            .is_some_and(|node| node.as_element().is_some())
                    },
                ));
            }
            if let Some(observed) = observed {
                handles.remove(&observed);
            }
            let mut observation = StyleObservation::new(self);
            let snapshots = handles
                .into_iter()
                .map(|handle| {
                    let style = (self.dom_host().is_connected(handle)
                        && self.dom_host().owner_document_handle(handle) == Some(document))
                    .then(|| observation.read(handle).transition_styles())
                    .flatten();
                    (handle, style)
                })
                .collect::<Vec<_>>();
            if let Some(state) = self.css_transitions.documents.get_mut(&target) {
                state.styles = Some(stamp);
            }
            for (handle, style) in snapshots {
                self.observe_transition_styles_in_document(scope, target, handle, None, style);
            }
        }
    }

    pub(super) fn sample_css_transition_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
    ) -> Vec<PendingTransitionEvent> {
        self.refresh_css_transition_styles(scope, target, document, None);
        let Some(state) = self.css_transitions.documents.get_mut(&target) else {
            return Vec::new();
        };
        let mut pending = std::mem::take(&mut state.pending);
        let mut needs_frame = false;
        for (handle, element) in &mut state.elements {
            for (pseudo_element, effects) in
                TRANSITION_TARGETS.into_iter().zip(&mut element.effects)
            {
                for effect in effects {
                    let object = v8::Local::new(scope, &effect.animation);
                    let sample = animation::sample(scope, object, effect.phase);
                    effect.phase = sample.phase;
                    needs_frame |= sample.needs_frame;
                    pending.extend(
                        sample
                            .events
                            .into_iter()
                            .map(|event| PendingTransitionEvent {
                                target: *handle,
                                pseudo_element,
                                animation: effect.animation.clone(),
                                animation_order: animation_creation_order(scope, object),
                                event,
                            }),
                    );
                }
            }
        }
        if needs_frame {
            self.queue_css_animation_rendering_wake(scope, target);
        }
        pending
    }

    pub(super) fn discard_css_transitions(&mut self, target: WindowDocumentTaskTarget) {
        self.css_transitions.documents.remove(&target);
    }
}
