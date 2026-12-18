//! CSS animation completion is a rendering event. Keep only the clocks needed
//! by interested Documents, independent of layout mode and screenshot requests.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use indexmap::{IndexMap, IndexSet};
use style::{
    Atom, properties::longhands::animation_play_state::computed_value::single_value::T as PlayState,
};

use super::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget,
    rendering_events::RenderingEvent,
};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    native_bridge::element::StyleObservation,
    style_engine::{StyleMutationEffect, StyleResolutionPass},
};

#[derive(Default)]
pub(super) struct CssAnimations(HashMap<WindowDocumentTaskTarget, DocumentAnimations>);

#[derive(Default)]
struct DocumentAnimations {
    listeners: IndexSet<EventTargetHandle>,
    dirty: IndexSet<DomHandle>,
    elements: IndexMap<DomHandle, Vec<Animation>>,
    deadline: Option<Instant>,
}

struct Animation {
    name: Atom,
    // Preserve local time across unrelated restyles and play-state changes.
    running_since: Option<Instant>,
    held: Duration,
    end: Option<Instant>,
    active_seconds: f64,
    finished: bool,
}

impl Animation {
    fn new(name: Atom) -> Self {
        Self {
            name,
            running_since: None,
            held: Duration::ZERO,
            end: None,
            active_seconds: 0.0,
            finished: false,
        }
    }

    fn update(&mut self, now: Instant, paused: bool, delay: f64, duration: f64) {
        if paused {
            if let Some(start) = self.running_since.take() {
                self.held += now.saturating_duration_since(start);
            }
        } else {
            self.running_since.get_or_insert(now);
        }
        self.active_seconds = duration;
        self.end = self.running_since.and_then(|start| {
            let total = Duration::try_from_secs_f64((delay + duration).max(0.0)).ok()?;
            start.checked_add(total.saturating_sub(self.held))
        });
    }
}

impl CssAnimations {
    pub(super) fn retire(&mut self, owner: WindowDocumentOwner) {
        self.0.retain(|target, _| target.owner() != owner);
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0.values().filter_map(|doc| doc.deadline).min()
    }
}

impl PageScriptHost {
    pub(crate) fn observe_animation_end(&self, listener: EventTargetHandle) {
        let scope = match listener {
            EventTargetHandle::Window => OwnerDispatchScope::Top,
            EventTargetHandle::ChildWindow(child) => {
                OwnerDispatchScope::Child(child.child_handle())
            }
            EventTargetHandle::Node(node) => {
                let Some(scope) = self.owner_dispatch_scope_for_node(node) else {
                    return;
                };
                scope
            }
        };
        let Some(target) = self.current_window_document_task_target_for_dispatch_scope(scope)
        else {
            return;
        };
        let Some(document) = self.window_document_handle_for_dispatch_scope(scope) else {
            return;
        };
        let mut animations = self.rendering.css_animations.borrow_mut();
        let state = animations.0.entry(target).or_default();
        if state.listeners.insert(listener) {
            state.dirty.insert(match listener {
                EventTargetHandle::Node(node) => node,
                _ => document,
            });
            drop(animations);
            self.refresh_rendering_opportunity();
        }
    }

    pub(super) fn note_animation_style_change(&self, node: DomHandle) {
        let mut animations = self.rendering.css_animations.borrow_mut();
        if animations.0.is_empty() {
            return;
        }
        let Some(target) = self
            .owner_dispatch_scope_for_node(node)
            .and_then(|scope| self.current_window_document_task_target_for_dispatch_scope(scope))
        else {
            return;
        };
        if let Some(state) = animations.0.get_mut(&target) {
            let pending = !state.dirty.is_empty();
            state.dirty.insert(node);
            drop(animations);
            if !pending {
                self.refresh_rendering_opportunity();
            }
        }
    }

    pub(super) fn note_animation_stylesheet_change(&self, owner: DomHandle) {
        if !self.rendering.css_animations.borrow().0.is_empty()
            && let Some(document) = self.dom_host().owner_document_handle(owner)
        {
            self.note_animation_style_change(document);
        }
    }

    pub(super) fn note_animation_mutations(&self, effects: &[StyleMutationEffect]) {
        if self.rendering.css_animations.borrow().0.is_empty() {
            return;
        }
        for effect in effects {
            match effect {
                StyleMutationEffect::Attribute { element, .. } => {
                    self.note_animation_style_change(*element)
                }
                StyleMutationEffect::ConnectedSubtrees { roots }
                | StyleMutationEffect::DisconnectedSubtrees { roots } => {
                    for &root in roots.iter() {
                        self.note_animation_style_change(root);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn has_pending_css_animation_events(&self) -> bool {
        let animations = self.rendering.css_animations.borrow();
        animations.0.values().any(|doc| {
            !doc.dirty.is_empty()
                || doc
                    .deadline
                    .is_some_and(|end| end <= self.rendering.frame.borrow().sampled_now())
        })
    }

    pub(super) fn sample_css_animations(
        &self,
        target: WindowDocumentTaskTarget,
        mut emit: impl FnMut(RenderingEvent),
    ) {
        let mut animations = self.rendering.css_animations.borrow_mut();
        let Some(state) = animations.0.get_mut(&target) else {
            return;
        };
        let now = self.rendering.frame.borrow().sampled_now();
        if state.dirty.is_empty() && state.deadline.is_none_or(|end| end > now) {
            return;
        }
        state
            .listeners
            .retain(|&listener| self.has_event_listener(listener, "animationend"));
        let Some(document) = self
            .input_document_for_owner(target)
            .filter(|_| !state.listeners.is_empty())
        else {
            animations.0.remove(&target);
            return;
        };
        state.sample(self, document, now, &mut emit);
    }
}

impl DocumentAnimations {
    fn sample(
        &mut self,
        host: &PageScriptHost,
        document: DomHandle,
        now: Instant,
        emit: &mut impl FnMut(RenderingEvent),
    ) {
        let dom = host.dom_host();
        let connected =
            |node| dom.is_connected(node) && dom.owner_document_handle(node) == Some(document);
        self.elements.retain(|node, _| connected(*node));
        // Delegating frameworks install a listener on an ancestor before
        // inserting or changing the animated element. Intersect each dirty
        // subtree with the observed roots and resolve it only once per frame.
        let mut candidates = IndexSet::new();
        if !self.dirty.is_empty() {
            let roots = self
                .listeners
                .iter()
                .map(|listener| match *listener {
                    EventTargetHandle::Node(root) => root,
                    _ => document,
                })
                .collect::<IndexSet<_>>();
            // A style change can propagate through a shadow host, but the
            // non-composed event only bubbles within the target's tree.
            let affected_roots = roots.iter().copied().filter(|&root| {
                std::iter::successors(Some(root), |&n| {
                    dom.parent_node(n).or_else(|| dom.shadow_root_host(n))
                })
                .any(|n| self.dirty.contains(&n))
            });
            let observed_changes = self.dirty.iter().copied().filter(|&node| {
                std::iter::successors(Some(node), |&n| dom.parent_node(n))
                    .any(|n| roots.contains(&n))
            });
            for node in affected_roots.chain(observed_changes) {
                if connected(node) && !candidates.contains(&node) {
                    candidates.extend(
                        dom.dom()
                            .light_subtree_handles(node, true)
                            .filter(|&handle| dom.element(handle).is_some()),
                    );
                }
            }
            self.dirty.clear();
        }
        // Recheck the computed animation (including its keyframes) at delivery.
        candidates.extend(self.elements.iter().filter_map(|(&handle, list)| {
            list.iter()
                .any(|a| !a.finished && a.end.is_some_and(|end| end <= now))
                .then_some(handle)
        }));
        if !candidates.is_empty() {
            StyleObservation::new(host).with_resolution_pass(document, |pass| {
                for handle in candidates {
                    self.reconcile(pass, handle, now);
                }
            });
        }
        self.deadline = None;
        for (&element, list) in &mut self.elements {
            for animation in list {
                if let Some(end) = animation.end.filter(|_| !animation.finished) {
                    if end <= now {
                        animation.finished = true;
                        emit(RenderingEvent::AnimationEnd {
                            element,
                            name: animation.name.clone(),
                            elapsed: animation.active_seconds,
                        });
                    } else {
                        self.deadline = Some(end.min(self.deadline.unwrap_or(end)));
                    }
                }
            }
        }
    }

    fn reconcile(
        &mut self,
        pass: &mut StyleResolutionPass<'_, '_>,
        element: DomHandle,
        now: Instant,
    ) {
        let Some(style) = pass.animation_style(element) else {
            self.elements.shift_remove(&element);
            return;
        };
        let ui = style.get_ui();
        let mut previous = self
            .elements
            .get_mut(&element)
            .map(std::mem::take)
            .unwrap_or_default();
        let mut next = Vec::new();
        // CSS matches repeated animation names from the end of the list.
        for i in (0..ui.animation_name_count()).rev() {
            let name = ui.animation_name_at(i);
            let Some(name) = name.as_atom() else { continue };
            if !pass.has_keyframes(element, name) {
                continue;
            }
            let mut animation = previous
                .iter()
                .rposition(|old| &old.name == name)
                .map_or_else(|| Animation::new(name.clone()), |pos| previous.remove(pos));
            let duration = f64::from(ui.animation_duration_mod(i).seconds());
            let iterations = f64::from(ui.animation_iteration_count_mod(i).0);
            let delay = f64::from(ui.animation_delay_mod(i).seconds());
            animation.update(
                now,
                ui.animation_play_state_mod(i) == PlayState::Paused,
                delay,
                if duration == 0.0 {
                    0.0
                } else {
                    duration * iterations
                },
            );
            next.push(animation);
        }
        if next.is_empty() {
            self.elements.shift_remove(&element);
        } else {
            next.reverse();
            self.elements.insert(element, next);
        }
    }
}
