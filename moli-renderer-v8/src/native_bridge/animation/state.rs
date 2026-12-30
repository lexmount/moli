use std::cell::{Ref, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use crate::animation_model::{
    Animation, AnimationInstance, AnimationPseudo, AnimationUpdates, CssLifecycleEvent,
    EffectSample, QueuedAnimationEvent,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::style_engine::StyloComputedStyleSnapshot;
use moli_animation::{AdvanceMode, AnimationEngine, AnimationUpdate, PlaybackNotification};

/// CSS lifecycle state is isolated by exact Document owner, including iframe
/// replacement and document.open(), rather than by the current scan's tree.
#[derive(Default)]
pub(crate) struct AnimationService {
    #[cfg(test)]
    pub(crate) css_style_changes: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(crate) sampled_styles: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(crate) reconciled_elements: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(crate) query_restyle_elements: std::cell::Cell<usize>,
    // Ordinary style observations only borrow the Host immutably. They still
    // establish an element's first before-change style, before any lifecycle task.
    documents: RefCell<HashMap<WindowDocumentOwner, DocumentAnimationState>>,
    // Effect targets can detach or move between Documents independently of the
    // timeline owner. This index never keeps an effect alive by itself.
    effects: RefCell<
        HashMap<DomHandle, Vec<std::rc::Weak<RefCell<crate::animation_model::AnimationInstance>>>>,
    >,
}

impl AnimationService {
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

    fn document_mut(&self, owner: WindowDocumentOwner) -> RefMut<'_, DocumentAnimationState> {
        RefMut::map(self.documents.borrow_mut(), |documents| {
            documents.entry(owner).or_default()
        })
    }

    fn document(&self, owner: WindowDocumentOwner) -> Option<Ref<'_, DocumentAnimationState>> {
        Ref::filter_map(self.documents.borrow(), |documents| documents.get(&owner)).ok()
    }

    pub(super) fn css(&self, owner: WindowDocumentOwner) -> Option<Ref<'_, CssAnimationState>> {
        self.document(owner)
            .map(|document| Ref::map(document, |document| &document.css))
    }

    pub(super) fn css_mut(&self, owner: WindowDocumentOwner) -> RefMut<'_, CssAnimationState> {
        RefMut::map(self.document_mut(owner), |document| &mut document.css)
    }

    pub(super) fn has_inline_source_cache(&self) -> bool {
        self.documents
            .borrow()
            .values()
            .any(|document| document.css.inline_sources.is_some())
    }

    #[cfg(test)]
    pub(crate) fn has_document(&self, owner: WindowDocumentOwner) -> bool {
        self.document(owner).is_some()
    }

    pub(crate) fn is_reconciling_style(&self, owner: WindowDocumentOwner) -> bool {
        self.css(owner).is_some_and(|css| css.is_reconciling())
    }

    pub(crate) fn note_style_change(&self, owner: WindowDocumentOwner, now: Instant) {
        self.css_mut(owner).note_style_change(now);
    }

    pub(super) fn activate(&self, owner: WindowDocumentOwner, animation: &Animation) {
        self.document_mut(owner).engine.activate(animation);
    }

    pub(super) fn prune(&self, owner: WindowDocumentOwner) {
        self.document_mut(owner).engine.prune();
    }

    pub(super) fn active_instances(&self, owner: WindowDocumentOwner) -> Vec<Animation> {
        self.document(owner)
            .map(|document| document.engine.active_instances().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn advance(
        &self,
        owner: WindowDocumentOwner,
        now: Instant,
    ) -> Vec<AnimationUpdate<AnimationInstance>> {
        self.document_mut(owner).engine.advance(now)
    }

    pub(crate) fn next_deadline(
        &self,
        owner: WindowDocumentOwner,
        now: Instant,
    ) -> Option<Instant> {
        self.document(owner)?.engine.next_deadline(now)
    }

    pub(super) fn has_pending_updates(&self, owner: WindowDocumentOwner) -> bool {
        self.document(owner)
            .is_some_and(|document| !document.pending_updates.is_empty())
    }

    pub(super) fn enqueue_notifications(
        &self,
        owner: WindowDocumentOwner,
        notifications: impl IntoIterator<Item = (Animation, PlaybackNotification)>,
    ) {
        self.document_mut(owner)
            .pending_updates
            .notifications
            .extend(notifications);
    }

    /// Return whether the current batch is already collecting events for this owner.
    pub(super) fn enqueue_event(
        &self,
        owner: WindowDocumentOwner,
        event: QueuedAnimationEvent,
    ) -> bool {
        let mut document = self.document_mut(owner);
        document.pending_updates.events.push(event);
        document.collecting_events
    }

    pub(super) fn begin_collecting_events(
        &self,
        owner: WindowDocumentOwner,
    ) -> Vec<(Animation, PlaybackNotification)> {
        let mut document = self.document_mut(owner);
        document.collecting_events = true;
        std::mem::take(&mut document.pending_updates.notifications)
    }

    pub(super) fn finish_collecting_events(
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

    pub(super) fn remove_document(
        &self,
        owner: WindowDocumentOwner,
        replacement: Option<WindowDocumentTaskTarget>,
    ) -> (Vec<Animation>, AnimationUpdates) {
        let retired = self.documents.borrow_mut().remove(&owner);
        let indexed = self
            .effects
            .borrow()
            .values()
            .flat_map(|effects| effects.iter().filter_map(std::rc::Weak::upgrade))
            .collect::<Vec<_>>();
        let mut css_associations = HashSet::new();
        let mut updates = AnimationUpdates::default();
        let document_effects = retired
            .into_iter()
            .flat_map(|document| {
                let mut instances = document.engine.into_instances().collect::<Vec<_>>();
                if replacement.is_some() {
                    updates = document.pending_updates;
                    updates.retain_after_document_open();
                    instances.extend(updates.notifications.iter().map(|(a, _)| a.clone()));
                    instances.extend(updates.events.iter().filter_map(
                        |event| match &event.payload {
                            CssLifecycleEvent::Playback(playback) => {
                                Some(playback.animation.clone())
                            }
                            _ => None,
                        },
                    ));
                }
                for element in document.css.elements.into_values() {
                    for animation in element.effects() {
                        css_associations.insert(animation.borrow().playback.id());
                        instances.push(animation.clone());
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
            if let Some(replacement) = replacement
                && state
                    .execution_owner
                    .is_some_and(|target| target.owner() == owner)
            {
                state.execution_owner = Some(replacement);
            }
            retained.push(animation.clone());
        }
        self.effects.borrow_mut().retain(|_, effects| {
            effects.retain(|a| {
                a.upgrade()
                    .is_some_and(|a| !removed_css.contains(&a.borrow().playback.id()))
            });
            !effects.is_empty()
        });
        (retained, updates)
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
    pub(super) fn effect_targets(&self, owner: WindowDocumentOwner) -> HashSet<DomHandle> {
        let mut targets = self
            .effects
            .borrow()
            .keys()
            .copied()
            .collect::<HashSet<_>>();
        if let Some(css) = self.css(owner) {
            targets.extend(css.elements.keys().copied());
        }
        targets
    }

    pub(in crate::native_bridge) fn extend_detached_node_roots(
        &self,
        roots: &mut HashSet<DomHandle>,
    ) {
        roots.extend(self.effects.borrow().keys().copied());
        for document in self.documents.borrow().values() {
            roots.extend(document.css.elements.keys().copied());
        }
    }

    pub(super) fn has_indexed_effect(&self, target: DomHandle) -> bool {
        self.effects.borrow().contains_key(&target)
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
                .any(|document| !document.css.elements.is_empty())
    }

    /// Script effects can move without a style change. A CSS association can
    /// also outlive the declaration that started it, until reconciliation.
    pub(in crate::native_bridge) fn affects_path(
        &self,
        owner: Option<WindowDocumentOwner>,
        host: &crate::dom::native::DomHost,
        handle: DomHandle,
        ancestors: Option<&mut crate::style_engine::AncestorQueries<bool>>,
    ) -> bool {
        use std::ops::ControlFlow;
        let indexed = self.effects.borrow();
        let css = owner.and_then(|owner| self.css(owner));
        if indexed.is_empty() && css.as_ref().is_none_or(|css| css.elements.is_empty()) {
            return false;
        }
        crate::style_engine::AncestorQueries::resolve_or_walk(ancestors, handle, |node| {
            if indexed.contains_key(&node)
                || css
                    .as_ref()
                    .is_some_and(|css| css.elements.contains_key(&node))
            {
                return ControlFlow::Break(true);
            }
            match host.flat_tree_parent(node) {
                Some(parent) => ControlFlow::Continue(parent),
                None => ControlFlow::Break(false),
            }
        })
    }

    pub(crate) fn has_ticking_effects(&self) -> bool {
        self.any_ticking_effect(|_, _| true)
    }

    pub(in crate::native_bridge) fn has_ticking_target(
        &self,
        matches: impl Fn(DomHandle) -> bool,
    ) -> bool {
        self.any_ticking_effect(|target, _| matches(target))
    }

    pub(in crate::native_bridge) fn ticking_targets(&self) -> HashSet<DomHandle> {
        let mut targets = HashSet::new();
        self.any_ticking_effect(|target, _| {
            targets.insert(target);
            false
        });
        targets
    }

    pub(in crate::native_bridge) fn has_advancing_effects(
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

    pub(crate) fn finish_style_sample(&self, owner: WindowDocumentOwner) {
        if let Some(document) = self.documents.borrow_mut().get_mut(&owner) {
            document.css.finish_style_sample();
        }
    }

    pub(super) fn note_disconnected_subtrees(&self, handles: impl Iterator<Item = DomHandle>) {
        // A move may already have changed the owner Document. Only visit
        // the detached branch and recheck connectivity at reconciliation.
        let mut documents = self.documents.borrow_mut();
        if documents.values().all(|document| {
            let css = &document.css;
            css.inline_sources.as_ref().is_none_or(HashSet::is_empty)
                && css.before_styles.is_empty()
                && css.elements.is_empty()
        }) {
            return;
        }
        for handle in handles {
            for document in documents.values_mut() {
                let css = &mut document.css;
                if let Some(sources) = &mut css.inline_sources {
                    sources.remove(&handle);
                }
                if css.before_styles.contains_key(&handle) || css.elements.contains_key(&handle) {
                    css.detached.insert(handle);
                }
            }
        }
    }

    pub(crate) fn discard_detached_baselines(
        &self,
        owner: WindowDocumentOwner,
        keep: impl Fn(DomHandle) -> bool,
    ) {
        if let Some(document) = self.documents.borrow_mut().get_mut(&owner) {
            debug_assert!(document.css.elements.is_empty());
            // No lifecycle tick will run to discard the preceding change.
            document.css.before_change_styles.clear();
            document.css.take_disconnected(keep);
        }
    }

    pub(in crate::native_bridge) fn clear_observed_before_change_styles(&mut self) {
        for document in self.documents.get_mut().values_mut() {
            document.css.before_change_styles.clear();
        }
    }
}

/// Per-Document playback, publication and CSS reconciliation.
#[derive(Default)]
struct DocumentAnimationState {
    collecting_events: bool,
    pending_updates: AnimationUpdates,
    engine: AnimationEngine<AnimationInstance>,
    css: CssAnimationState,
}

/// The unanimated baselines and old effect samples belong to CSS reconciliation.
#[derive(Default)]
pub(super) struct CssAnimationState {
    // Lazily indexed on the first inline admission query for this owner.
    pub(super) inline_sources: Option<HashSet<DomHandle>>,
    detached: HashSet<DomHandle>,
    style_change_time: StyleChangeTime,
    reconciling_style: bool,
    pub(super) elements: HashMap<DomHandle, ElementAnimationState>,
    // Baselines also cover idle elements. Keep them separate so those elements
    // do not pay for empty animation/transition vectors.
    pub(super) before_styles: HashMap<DomHandle, StyloComputedStyleSnapshot>,
    // Stylo keeps ::marker out of the eager primary/before/after snapshot.
    pub(super) before_markers:
        HashMap<DomHandle, style::servo_arc::Arc<style::properties::ComputedValues>>,
    // The next descendant read can follow a synchronous ancestor
    // reconciliation, so keep these snapshots until the style change ends.
    pub(super) before_change_styles: HashMap<DomHandle, Rc<TransitionBeforeChangeStyle>>,
}

pub(super) struct TransitionBeforeChangeStyle {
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
pub(super) struct ElementAnimationState {
    // Allocate CSS state only for targets with live associations or
    // completed transitions. Most elements have no generated targets.
    targets: Vec<(AnimationPseudo, TargetAnimationState)>,
}

impl ElementAnimationState {
    pub(super) fn target(&self, pseudo: AnimationPseudo) -> Option<&TargetAnimationState> {
        self.targets
            .iter()
            .find(|(kind, _)| *kind == pseudo)
            .map(|(_, state)| state)
    }

    pub(super) fn target_mut(&mut self, pseudo: AnimationPseudo) -> &mut TargetAnimationState {
        let index = self
            .targets
            .iter()
            .position(|(kind, _)| *kind == pseudo)
            .unwrap_or_else(|| {
                self.targets.push((pseudo, TargetAnimationState::default()));
                self.targets.len() - 1
            });
        &mut self.targets[index].1
    }

    pub(super) fn prune(&mut self) -> bool {
        self.targets.retain(|(_, target)| {
            target.effects().next().is_some() || !target.completed_transitions.is_empty()
        });
        self.targets.is_empty()
    }

    pub(super) fn effects(&self) -> impl Iterator<Item = &Animation> {
        self.targets.iter().flat_map(|(_, target)| target.effects())
    }

    pub(super) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.effects()
            .filter_map(|a| a.borrow().playback.next_deadline(now))
            .min()
    }
}

#[derive(Default)]
pub(super) struct TargetAnimationState {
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

impl TargetAnimationState {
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
}

impl CssAnimationState {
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

    pub(crate) fn note_style_change(&mut self, now: Instant) {
        if !matches!(self.style_change_time, StyleChangeTime::Pending(_)) {
            self.before_change_styles.clear();
        }
        self.style_change_time = StyleChangeTime::Pending(match self.style_change_time {
            StyleChangeTime::Idle => now,
            StyleChangeTime::Dispatching(at) | StyleChangeTime::Pending(at) => at,
        });
    }

    pub(super) fn begin_reconciliation(&mut self, now: Instant) -> Instant {
        self.reconciling_style = true;
        let changed_at = match self.style_change_time {
            StyleChangeTime::Pending(at) => at,
            _ => now,
        };
        self.style_change_time = StyleChangeTime::Dispatching(now);
        changed_at
    }

    pub(super) fn is_reconciling(&self) -> bool {
        self.reconciling_style
    }

    pub(super) fn finish_reconciliation(
        &mut self,
        handles: impl IntoIterator<Item = DomHandle>,
        mode: AdvanceMode,
    ) -> Vec<(DomHandle, Animation)> {
        self.reconciling_style = false;
        if mode == AdvanceMode::Tick {
            self.before_change_styles.clear();
        }
        handles
            .into_iter()
            .flat_map(|handle| {
                self.elements
                    .get(&handle)
                    .into_iter()
                    .flat_map(ElementAnimationState::effects)
                    .map(move |effect| (handle, effect.clone()))
            })
            .collect()
    }

    fn finish_style_sample(&mut self) {
        if matches!(self.style_change_time, StyleChangeTime::Dispatching(_)) {
            self.style_change_time = StyleChangeTime::Idle;
        }
    }

    pub(super) fn target_mut(
        &mut self,
        handle: DomHandle,
        pseudo: AnimationPseudo,
    ) -> &mut TargetAnimationState {
        self.elements.entry(handle).or_default().target_mut(pseudo)
    }

    pub(super) fn take_disconnected(
        &mut self,
        keep: impl Fn(DomHandle) -> bool,
    ) -> Vec<(DomHandle, ElementAnimationState)> {
        let mut removed = Vec::new();
        for handle in self.detached.drain() {
            if !keep(handle) {
                self.before_styles.remove(&handle);
                self.before_markers.remove(&handle);
                self.before_change_styles.remove(&handle);
                if let Some(state) = self.elements.remove(&handle) {
                    removed.push((handle, state));
                }
            }
        }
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
    fn removal_walk_is_lazy_and_checks_every_css_owner() {
        use crate::window_document_identity::{
            LightweightPopupDocumentId, LightweightPopupDocumentOwner,
        };
        let owner = |id| {
            WindowDocumentOwner::LightweightPopup(LightweightPopupDocumentOwner::new(
                id,
                LightweightPopupDocumentId::new(id),
            ))
        };
        let service = AnimationService::default();
        let first = owner(1);
        let second = owner(2);
        service.css_mut(first).inline_sources = Some(HashSet::new());
        service.note_disconnected_subtrees(std::iter::from_fn(|| {
            panic!("empty CSS state must not walk the removed tree")
        }));

        let removed = DomHandle::new(1);
        let retained = DomHandle::new(2);
        service.css_mut(first).inline_sources = Some(HashSet::from([removed, retained]));
        service.css_mut(second).elements.entry(removed).or_default();
        service.note_disconnected_subtrees(std::iter::once(removed));
        assert_eq!(
            service.css(first).unwrap().inline_sources.as_ref().unwrap(),
            &HashSet::from([retained])
        );
        assert!(service.css(second).unwrap().detached.contains(&removed));
    }

    #[test]
    fn callback_pause_uses_its_batch_time_even_when_the_next_scan_is_late() {
        let now = Instant::now();
        let mut document = CssAnimationState::default();
        let mut playback = moli_animation::AnimationState::css(
            now,
            moli_animation::EffectTiming {
                duration: Duration::from_secs(20).into(),
                ..Default::default()
            },
        );
        let sampled = now + Duration::from_millis(20);
        document.begin_reconciliation(sampled);
        document.note_style_change(now + Duration::from_millis(50));
        document.note_style_change(now + Duration::from_secs(1));
        document.finish_style_sample();

        let changed_at = document.begin_reconciliation(now + Duration::from_secs(10));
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
        let changed_at = document.begin_reconciliation(resumed + Duration::from_millis(10));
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
