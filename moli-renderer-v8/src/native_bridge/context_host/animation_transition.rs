use std::cell::{Ref, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use super::{WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::animation_model::{Animation, AnimationUpdates, EffectSample, QueuedAnimationEvent};
use crate::document_runtime::DomHandle;
use crate::style_engine::StyloComputedStyleSnapshot;

/// CSS lifecycle state is isolated by exact Document owner, including iframe
/// replacement and document.open(), rather than by the current scan's tree.
#[derive(Default)]
pub(crate) struct AnimationTransitionState {
    // Ordinary style observations only borrow the Host immutably. They still
    // establish an element's first before-change style, before any lifecycle task.
    documents: RefCell<HashMap<WindowDocumentOwner, DocumentAnimationTransitionState>>,
    // Effect targets can detach or move between Documents independently of the
    // timeline owner. This index never keeps an effect alive by itself.
    effects: RefCell<
        HashMap<DomHandle, Vec<std::rc::Weak<RefCell<crate::animation_model::AnimationInstance>>>>,
    >,
}

impl AnimationTransitionState {
    pub(crate) fn pending_cancellations(
        &self,
    ) -> Vec<(Animation, moli_animation::PlaybackNotification)> {
        self.documents
            .borrow()
            .values()
            .flat_map(|document| &document.pending_updates.notifications)
            .filter(|(_, notification)| {
                notification.kind == moli_animation::PlaybackNotificationKind::Cancel
            })
            .cloned()
            .collect()
    }

    pub(crate) fn document_mut(
        &self,
        owner: WindowDocumentOwner,
    ) -> RefMut<'_, DocumentAnimationTransitionState> {
        RefMut::map(self.documents.borrow_mut(), |documents| {
            documents.entry(owner).or_default()
        })
    }

    pub(crate) fn document(
        &self,
        owner: WindowDocumentOwner,
    ) -> Option<Ref<'_, DocumentAnimationTransitionState>> {
        Ref::filter_map(self.documents.borrow(), |documents| documents.get(&owner)).ok()
    }

    pub(crate) fn finish_collecting_events(
        &self,
        owner: WindowDocumentOwner,
    ) -> Vec<QueuedAnimationEvent> {
        let mut documents = self.documents.borrow_mut();
        let Some(document) = documents.get_mut(&owner) else {
            return Vec::new();
        };
        document.collecting_events = false;
        std::mem::take(&mut document.pending_updates.events)
    }

    pub(crate) fn move_service_owner(
        &self,
        animation: &Animation,
        owner: Option<WindowDocumentTaskTarget>,
    ) -> bool {
        let (previous, id) = {
            let mut instance = animation.borrow_mut();
            let previous = std::mem::replace(&mut instance.service_owner, owner);
            if previous == owner {
                return false;
            }
            (previous, instance.playback.id())
        };
        let mut documents = self.documents.borrow_mut();
        if let Some(old) = previous.and_then(|target| documents.get_mut(&target.owner())) {
            old.engine.remove(id);
            if let Some(owner) = owner {
                // Uncommitted notifications follow playback. Events with a
                // captured payload stay on the Document that queued them.
                let notifications = old
                    .pending_updates
                    .notifications
                    .extract_if(.., |(pending, _)| std::rc::Rc::ptr_eq(pending, animation))
                    .collect::<Vec<_>>();
                documents
                    .entry(owner.owner())
                    .or_default()
                    .pending_updates
                    .notifications
                    .extend(notifications);
            }
        }
        true
    }

    pub(super) fn take_scheduled_scan(
        &self,
        owner: WindowDocumentOwner,
    ) -> Option<ScheduledAnimationScan> {
        self.documents
            .borrow_mut()
            .get_mut(&owner)?
            .scheduled_scan
            .take()
    }

    pub(crate) fn remove_document(&mut self, owner: WindowDocumentOwner) -> Vec<Animation> {
        let retired = self.documents.get_mut().remove(&owner);
        let indexed = self
            .effects
            .get_mut()
            .values()
            .flat_map(|effects| effects.iter().filter_map(std::rc::Weak::upgrade))
            .collect::<Vec<_>>();
        let mut css_associations = HashSet::new();
        let document_effects = retired
            .into_iter()
            .flat_map(|document| {
                let mut instances = document.engine.into_instances().collect::<Vec<_>>();
                for element in document.elements.into_values() {
                    for animation in element
                        .animations
                        .into_iter()
                        .chain(element.running_transitions.into_iter().map(|t| t.animation))
                    {
                        css_associations.insert(animation.borrow().playback.id());
                        instances.push(animation);
                    }
                }
                instances
            })
            .collect::<Vec<_>>();
        let mut retained = Vec::new();
        let mut removed_css = HashSet::new();
        let mut seen = HashSet::new();
        for animation in indexed.into_iter().chain(document_effects) {
            let mut state = animation.borrow_mut();
            if !seen.insert(state.playback.id()) {
                continue;
            }
            if state.css.is_some() && css_associations.contains(&state.playback.id()) {
                // The owning element's CSS association ends here. A retained
                // Animation wrapper can later admit this same instance through
                // WAAPI with a new target/timeline.
                state.playback.retire(Instant::now());
                state.disassociate_css();
                state.registered_target = None;
                removed_css.insert(state.playback.id());
            }
            if state
                .service_owner
                .is_some_and(|target| target.owner() == owner)
            {
                state.service_owner = None;
            }
            retained.push(animation.clone());
        }
        self.effects.get_mut().retain(|_, effects| {
            effects.retain(|a| {
                a.upgrade()
                    .is_some_and(|a| !removed_css.contains(&a.borrow().playback.id()))
            });
            !effects.is_empty()
        });
        retained
    }

    pub(crate) fn index_effect(&self, target: DomHandle, animation: &Animation) {
        let mut effects = self.effects.borrow_mut();
        let entries = effects.entry(target).or_default();
        entries.retain(|a| a.strong_count() > 0);
        if !entries
            .iter()
            .any(|a| a.ptr_eq(&std::rc::Rc::downgrade(animation)))
        {
            entries.push(std::rc::Rc::downgrade(animation));
        }
    }
    pub(crate) fn effects_for_target(&self, target: DomHandle) -> Vec<Animation> {
        self.effects
            .borrow()
            .get(&target)
            .into_iter()
            .flatten()
            .filter_map(std::rc::Weak::upgrade)
            .collect()
    }
    pub(crate) fn remove_script_reference(
        &self,
        target: DomHandle,
        id: moli_animation::AnimationId,
    ) {
        let mut effects = self.effects.borrow_mut();
        if let Some(entries) = effects.get_mut(&target) {
            entries.retain(|a| a.upgrade().is_some_and(|a| a.borrow().playback.id() != id));
            if entries.is_empty() {
                effects.remove(&target);
            }
        }
    }
    /// Empty pages should not resolve frame ownership or effect targets for
    /// each ordinary CSSOM/layout read. False positives are harmless; no
    /// duplicated counter has to be synchronized with instance admission.
    pub(crate) fn has_effects(&self) -> bool {
        !self.effects.borrow().is_empty()
            || self
                .documents
                .borrow()
                .values()
                .any(|document| !document.elements.is_empty())
    }

    pub(crate) fn has_ticking_effects(&self) -> bool {
        self.any_ticking_effect(|_, _| true)
    }

    pub(super) fn has_advancing_effects(
        &self,
        now: Instant,
        mut has_viewport_target: impl FnMut(DomHandle) -> bool,
    ) -> bool {
        self.any_ticking_effect(|target, playback| {
            !playback.is_pending()
                && playback.play_state(now) == moli_animation::PlayState::Running
                && playback.current_phase(now) == moli_animation::AnimationPhase::Active
                && has_viewport_target(target)
        })
    }

    fn any_ticking_effect(
        &self,
        mut matches: impl FnMut(
            DomHandle,
            &moli_animation::AnimationState<crate::animation_model::KeyframeEffect>,
        ) -> bool,
    ) -> bool {
        self.documents.borrow().values().any(|d| {
            d.engine.active_instances().any(|a| {
                let a = a.borrow();
                let Some(effect) = a.playback.effect() else {
                    return false;
                };
                let effect = effect.borrow();
                let Some(target) = effect.target else {
                    return false;
                };
                !a.playback.is_idle()
                    && !a.playback.is_paused()
                    && a.playback.timeline_attached()
                    && a.playback.playback_rate() != 0.0
                    && !effect.frames.is_empty()
                    && matches(target, &a.playback)
            })
        })
    }

    pub(crate) fn observe_initial_style(
        &self,
        owner: WindowDocumentOwner,
        handle: DomHandle,
        style: &crate::style_engine::StyloComputedStyleSnapshot,
    ) {
        self.document_mut(owner)
            .before_styles
            .entry(handle)
            .or_insert_with(|| style.clone());
    }

    pub(crate) fn finish_style_sample(&self, owner: WindowDocumentOwner) {
        if let Some(document) = self.documents.borrow_mut().get_mut(&owner) {
            document.finish_style_sample();
        }
    }

    pub(crate) fn retain_style_baselines(
        &self,
        owner: WindowDocumentOwner,
        mut keep: impl FnMut(DomHandle) -> bool,
    ) {
        if let Some(document) = self.documents.borrow_mut().get_mut(&owner) {
            document.before_styles.retain(|handle, _| keep(*handle));
            document
                .before_change_styles
                .retain(|handle, _| keep(*handle));
        }
    }

    pub(super) fn clear_observed_before_change_styles(&mut self) {
        for document in self.documents.get_mut().values_mut() {
            document.before_change_styles.clear();
        }
    }
}

/// CSS declaration associations and unanimated baselines belong to a Document;
/// its timeline services only registered active instances at time boundaries.
#[derive(Default)]
pub(crate) struct DocumentAnimationTransitionState {
    pub(super) scheduled_scan: Option<ScheduledAnimationScan>,
    style_change_time: StyleChangeTime,
    pub(crate) reconciling_style: bool,
    pub(crate) collecting_events: bool,
    pub(crate) pending_updates: AnimationUpdates,
    pub(crate) elements: HashMap<DomHandle, ElementAnimationTransitionState>,
    pub(crate) engine: moli_animation::AnimationEngine<crate::animation_model::AnimationInstance>,
    // Baselines also cover idle elements. Keep them separate so those elements
    // do not pay for empty animation/transition vectors.
    pub(crate) before_styles: HashMap<DomHandle, StyloComputedStyleSnapshot>,
    // The next descendant read can follow a synchronous ancestor
    // reconciliation, so keep these snapshots until the style change ends.
    pub(crate) before_change_styles: HashMap<DomHandle, Rc<TransitionBeforeChangeStyle>>,
}

pub(crate) struct TransitionBeforeChangeStyle {
    pub(crate) canonical: StyloComputedStyleSnapshot,
    pub(crate) samples: Vec<EffectSample>,
}

/// Mutations in a lifecycle callback use that batch's sampled timeline time.
/// Other mutations capture their admission time, so a delayed scan does not
/// count its queueing delay as playback before applying a pause.
#[derive(Clone, Copy, Default)]
enum StyleChangeTime {
    #[default]
    Idle,
    Dispatching(Instant),
    Pending(Instant),
}

#[derive(Default)]
pub(crate) struct ElementAnimationTransitionState {
    /// Keep completed effects too: timing edits update the same animation,
    /// and an unrelated style scan must not admit it again.
    pub(crate) animations: Vec<Animation>,
    /// A transition canceled by script still has a CSS owner until its
    /// declaration cancels or replaces it.
    pub(crate) running_transitions: Vec<RunningTransition>,
    /// Keep the end value after the effect stops contributing. The same
    /// after-change value cannot start another transition for this property.
    pub(crate) completed_transitions: HashMap<
        style::properties::OwnedPropertyDeclarationId,
        style::properties::animated_properties::AnimationValue,
    >,
}

impl ElementAnimationTransitionState {
    pub(crate) fn effects(&self) -> impl Iterator<Item = &Animation> {
        self.animations
            .iter()
            .chain(self.running_transitions.iter().map(|t| &t.animation))
    }

    pub(crate) fn complete_transition(&mut self, id: moli_animation::AnimationId) {
        if let Some(index) = self
            .running_transitions
            .iter()
            .position(|t| t.animation.borrow().playback.id() == id)
        {
            let transition = self.running_transitions.remove(index);
            self.completed_transitions
                .insert(transition.property, transition.to);
        }
    }

    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.effects()
            .filter_map(|animation| animation.borrow().playback.next_deadline(now))
            .min()
    }
}

pub(super) struct ScheduledAnimationScan {
    pub(super) key: crate::page_task_queue::RendererPageRenderingUpdateEventId,
    pub(super) task: tokio::task::JoinHandle<()>,
}

impl Drop for ScheduledAnimationScan {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl DocumentAnimationTransitionState {
    pub(crate) fn remember_before_change_style(
        &mut self,
        handle: DomHandle,
        canonical: StyloComputedStyleSnapshot,
        samples: Vec<EffectSample>,
    ) {
        self.before_change_styles
            .entry(handle)
            .or_insert_with(|| Rc::new(TransitionBeforeChangeStyle { canonical, samples }));
    }

    pub(crate) fn activate(&mut self, animation: &Animation) {
        self.engine.activate(animation);
    }
    pub(crate) fn note_style_change(&mut self, now: Instant) {
        if !matches!(self.style_change_time, StyleChangeTime::Pending(_)) {
            self.before_change_styles.clear();
        }
        self.style_change_time = StyleChangeTime::Pending(match self.style_change_time {
            StyleChangeTime::Idle => now,
            StyleChangeTime::Dispatching(at) | StyleChangeTime::Pending(at) => at,
        });
    }

    pub(crate) fn begin_style_sample(&mut self, now: Instant) -> Instant {
        let changed_at = match self.style_change_time {
            StyleChangeTime::Pending(at) => at,
            _ => now,
        };
        self.style_change_time = StyleChangeTime::Dispatching(now);
        changed_at
    }

    pub(crate) fn finish_observed_style_sample(&mut self) {
        self.finish_style_sample();
    }

    fn finish_style_sample(&mut self) {
        if matches!(self.style_change_time, StyleChangeTime::Dispatching(_)) {
            self.style_change_time = StyleChangeTime::Idle;
        }
    }

    pub(crate) fn element_mut(
        &mut self,
        handle: DomHandle,
    ) -> &mut ElementAnimationTransitionState {
        self.elements.entry(handle).or_default()
    }

    pub(crate) fn take_disconnected(
        &mut self,
        connected: &HashSet<DomHandle>,
    ) -> Vec<(DomHandle, ElementAnimationTransitionState)> {
        let removed = self
            .elements
            .extract_if(|handle, _| !connected.contains(handle))
            .collect();
        self.elements.retain(|_, state| {
            !state.animations.is_empty()
                || !state.running_transitions.is_empty()
                || !state.completed_transitions.is_empty()
        });
        self.before_styles
            .retain(|handle, _| connected.contains(handle));
        self.before_change_styles
            .retain(|handle, _| connected.contains(handle));
        removed
    }
}

/// A transition effect retains its value interval and reversal history; timing
/// and script control live in the same instance used by CSS animations.
#[derive(Debug)]
pub(crate) struct RunningTransition {
    pub(crate) property: style::properties::OwnedPropertyDeclarationId,
    pub(crate) animation: Animation,
    pub(crate) to: style::properties::animated_properties::AnimationValue,
    pub(crate) reversing_adjusted_start: style::properties::animated_properties::AnimationValue,
    pub(crate) shortening_factor: f64,
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_pause_uses_its_batch_time_even_when_the_next_scan_is_late() {
        let now = Instant::now();
        let mut document = DocumentAnimationTransitionState::default();
        let mut playback = moli_animation::AnimationState::css(
            now,
            moli_animation::EffectTiming {
                duration: Duration::from_secs(20).into(),
                ..Default::default()
            },
        );
        let sampled = now + Duration::from_millis(20);
        document.begin_style_sample(sampled);
        document.note_style_change(now + Duration::from_millis(50));
        document.note_style_change(now + Duration::from_secs(1));
        document.finish_style_sample();

        let changed_at = document.begin_style_sample(now + Duration::from_secs(10));
        playback.set_css_paused(true, changed_at);
        assert!(playback.commit_pending(changed_at));
        assert_eq!(changed_at, sampled);
        assert_eq!(
            moli_animation::duration(
                playback
                    .current_seconds(now + Duration::from_secs(10))
                    .unwrap()
            ),
            Duration::from_millis(20)
        );
        document.finish_style_sample();

        let resumed = now + Duration::from_secs(11);
        document.note_style_change(resumed);
        let changed_at = document.begin_style_sample(resumed + Duration::from_millis(10));
        playback.set_css_paused(false, changed_at);
        assert!(playback.commit_pending(changed_at));
        assert_eq!(
            moli_animation::duration(
                playback
                    .current_seconds(resumed + Duration::from_millis(10))
                    .unwrap()
            ),
            Duration::from_millis(30)
        );
    }
}
