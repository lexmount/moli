use super::{events, sampling, service, state::RunningTransition};
use crate::{
    animation_model::{
        Animation, AnimationInstance, AnimationKind, AnimationPseudo, AnimationUpdates,
        EffectSample,
    },
    document_runtime::{DomHandle, EventTargetHandle},
    native_bridge::{
        PageScriptHost, WindowDocumentOwner,
        element::{ComputedStyleRead, StyleObservation},
    },
};
use moli_animation::{AdvanceMode, AnimationPhase, FillMode};
use std::{collections::HashSet, time::Instant};

pub(crate) fn queue_animation_start_for_listener_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
) {
    let _ = unsafe { &mut *runtime_ptr }.queue_animation_start_scan(scope, target);
}

/// Inline admission is conservative for escapes and `all: inherit`. Installed
/// stylesheets have their own parsed, revision-scoped classification.
fn css_lifecycle_source_may_apply(text: &str) -> bool {
    text.contains('\\')
        || [b"animation".as_slice(), b"transition", b"all"]
            .iter()
            .any(|word| {
                text.as_bytes()
                    .windows(word.len())
                    .any(|s| s.eq_ignore_ascii_case(word))
            })
}

pub(crate) fn document_may_have_css_lifecycle(
    runtime: &PageScriptHost,
    document: DomHandle,
    owner: WindowDocumentOwner,
) -> bool {
    runtime
        .animation_service()
        .css(owner)
        .is_some_and(|state| !state.elements.is_empty())
        || runtime.document_has_css_lifecycle_style_sources(document)
        || document_has_inline_css_lifecycle(runtime, document)
}

pub(crate) fn element_has_inline_css_lifecycle(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(attribute) = runtime.dom_host().dom().find_attribute(handle, "style") else {
        return false;
    };
    if attribute
        .cssom_style()
        .is_some_and(|style| style.is_cssom_authored())
    {
        return runtime
            .element_inline_style_declaration_state(handle)
            .is_some_and(|style| {
                style
                    .block
                    .with_declarations(crate::style_engine::declarations_may_have_css_lifecycle)
            });
    }
    css_lifecycle_source_may_apply(attribute.value())
}

pub(crate) fn document_has_inline_css_lifecycle(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> bool {
    let owner = service::animation_owner_for_node(runtime, document);
    if let Some(css) = owner.and_then(|owner| runtime.animation_service().css(owner))
        && let Some(sources) = &css.inline_sources
    {
        return !sources.is_empty();
    }
    let mut sources = runtime
        .dom_host()
        .shadow_including_subtree(document)
        .filter(|&handle| element_has_inline_css_lifecycle(runtime, handle));
    let Some(owner) = owner else {
        return sources.next().is_some();
    };
    let sources = sources.collect::<HashSet<_>>();
    let present = !sources.is_empty();
    runtime.animation_service().css_mut(owner).inline_sources = Some(sources);
    present
}

pub(crate) fn note_inline_style_change(runtime: &PageScriptHost, handle: DomHandle) {
    if !runtime.dom_host().is_connected(handle) {
        return;
    }
    if let Some(owner) = service::animation_owner_for_node(runtime, handle)
        && let Some(sources) = &mut runtime.animation_service().css_mut(owner).inline_sources
    {
        if element_has_inline_css_lifecycle(runtime, handle) {
            sources.insert(handle);
        } else {
            sources.remove(&handle);
        }
    }
}

pub(crate) fn note_style_mutations(
    runtime: &PageScriptHost,
    effects: &[crate::style_engine::StyleMutationEffect],
) {
    use crate::style_engine::StyleMutationEffect;
    let host = runtime.dom_host();
    for effect in effects {
        if let StyleMutationEffect::DisconnectedSubtrees { roots } = effect {
            for &root in roots.iter() {
                runtime
                    .animation_service()
                    .note_disconnected_subtree(host.shadow_including_subtree(root));
            }
        }
    }
    for effect in effects {
        match effect {
            StyleMutationEffect::Attribute { element, name, .. }
                if name.eq_ignore_ascii_case("style") =>
            {
                note_inline_style_change(runtime, *element);
            }
            StyleMutationEffect::ConnectedSubtrees { roots } => {
                for &root in roots.iter() {
                    if let Some(owner) = service::animation_owner_for_node(runtime, root)
                        && let Some(sources) =
                            &mut runtime.animation_service().css_mut(owner).inline_sources
                    {
                        sources.extend(
                            host.shadow_including_subtree(root).filter(|&handle| {
                                element_has_inline_css_lifecycle(runtime, handle)
                            }),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

/// Ordinary style updates reconcile declarations into the same instances that
/// getters and script methods observe. They collect values, never author callbacks.
pub(crate) fn animation_style_may_apply(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    if runtime.animation_service().has_effects()
        || runtime
            .dom_host()
            .owner_document_handle(handle)
            .is_some_and(|d| runtime.document_has_css_lifecycle_style_sources(d))
    {
        return true;
    }
    // Inline effects on a flat-tree ancestor may be first observed through
    // its descendant. No full Document scan is needed for this admission.
    let mut current = Some(handle);
    while let Some(node) = current {
        if element_has_inline_css_lifecycle(runtime, node) {
            return true;
        }
        current = runtime.dom_host().flat_tree_parent(node);
    }
    false
}

pub(crate) fn observe_animation_style(runtime: &PageScriptHost, style: &ComputedStyleRead<'_>) {
    let handle = style.handle_for_animation();
    let state = runtime.animation_service();
    let may_have_declarations = || {
        runtime
            .dom_host()
            .owner_document_handle(handle)
            .is_some_and(|document| runtime.document_has_css_lifecycle_style_sources(document))
            || element_has_inline_css_lifecycle(runtime, handle)
    };
    let possible = (!state.has_effects()).then(may_have_declarations);
    if possible == Some(false) {
        return;
    }
    let Some(owner) = service::animation_owner_for_node(runtime, handle) else {
        return;
    };
    let has_effect = if let Some(document) = state.css(owner) {
        if document.is_reconciling() {
            return;
        }
        if let (Some(before), Some(after)) =
            (document.before_styles.get(&handle), style.style_snapshot())
            && before.same_animation_styles(after)
        {
            return;
        }
        document.elements.contains_key(&handle)
    } else {
        false
    };
    if !has_effect && !possible.unwrap_or_else(may_have_declarations) {
        return;
    }
    let now = runtime.animation_time();
    let (changed_at, previous_deadline) = {
        let mut css = state.css_mut(owner);
        let deadline = css
            .elements
            .get(&handle)
            .and_then(|element| element.next_deadline(now));
        (css.begin_reconciliation(now), deadline)
    };
    let mut updates = reconcile_css_element(runtime, style, owner, now, changed_at);
    updates.append(finish_reconciliation(
        runtime,
        owner,
        now,
        [handle],
        AdvanceMode::Observe,
    ));
    let deadline = state.css(owner).and_then(|css| {
        css.elements
            .get(&handle)
            .and_then(|element| element.next_deadline(now))
    });
    let needs_work =
        !updates.is_empty() || state.has_pending_updates(owner) || previous_deadline != deadline;
    state.finish_style_sample(owner);
    events::queue_animation_updates(runtime, owner, updates);
    if needs_work {
        runtime.queue_animation_timeline_tick(handle);
    }
}

/// The observation path can publish cancellations and schedule work without
/// consuming CSS phase history. A Document scan admits the whole batch for Tick.
fn finish_reconciliation(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    now: Instant,
    handles: impl IntoIterator<Item = DomHandle>,
    mode: AdvanceMode,
) -> AnimationUpdates {
    let state = runtime.animation_service();
    let effects = state.css_mut(owner).finish_reconciliation(handles, mode);
    if mode == AdvanceMode::Tick {
        state.prune(owner);
    }
    let mut updates = AnimationUpdates::default();
    for (handle, effect) in effects {
        if mode == AdvanceMode::Observe {
            updates.append(events::observe_animation_phase(&effect, handle, now));
        }
        if mode == AdvanceMode::Tick || effect.borrow().playback.needs_timeline_service(now) {
            service::activate_css_effect(runtime, owner, &effect, now);
        }
    }
    updates
}

pub(crate) fn synchronize_css_animation_style(runtime: &PageScriptHost, animation: &Animation) {
    let owner = {
        let state = animation.borrow();
        state.css_owner()
    };
    if let Some(owner) = owner {
        let _style = ComputedStyleRead::new(runtime, owner);
    }
}

/// Reconcile the Document's CSS effects before delivering any events to script.
pub(super) fn reconcile_document(
    runtime: &PageScriptHost,
    document: DomHandle,
    owner: WindowDocumentOwner,
    now: Instant,
) -> AnimationUpdates {
    let mut observation = StyleObservation::new(runtime);
    let handles = reconciliation_targets(runtime, document, &mut observation, AdvanceMode::Tick);
    #[cfg(test)]
    runtime
        .animation_service()
        .reconciled_elements
        .update(|visits| visits + handles.len());
    let host = runtime.dom_host();
    let (changed_at, removed) = {
        let mut css = runtime.animation_service().css_mut(owner);
        (
            css.begin_reconciliation(now),
            css.take_disconnected(|handle| {
                host.is_connected(handle) && host.owner_document_handle(handle) == Some(document)
            }),
        )
    };
    let mut updates = AnimationUpdates::default();
    for (handle, state) in removed {
        for animation in state.effects() {
            updates.append(events::cancel_css_animation(animation, handle, now));
        }
    }
    for handle in handles.iter().copied() {
        let style = observation.read_for_animation_reconciliation(handle);
        updates.append(reconcile_css_element(
            runtime, &style, owner, now, changed_at,
        ));
    }
    updates.append(finish_reconciliation(
        runtime,
        owner,
        now,
        handles,
        AdvanceMode::Tick,
    ));
    updates
}

/// Ancestors must reconcile before descendants. Process disjoint roots in
/// shadow-including order, skipping any subtree covered by an earlier root.
/// Only a lifecycle tick consumes pending restyles. A synchronous query may
/// inspect just one tree scope and must leave the other targets scheduled.
pub(super) fn reconciliation_targets(
    runtime: &PageScriptHost,
    document: DomHandle,
    observation: &mut StyleObservation<'_>,
    mode: AdvanceMode,
) -> Vec<DomHandle> {
    use crate::style_engine::StyleInvalidationScope;
    let host = runtime.dom_host();
    let elements = |root| {
        host.shadow_including_subtree(root)
            .filter(|&h| host.element(h).is_some())
    };
    let Some(restyles) = observation.with_resolution_pass(document, |pass| {
        pass.animation_restyles(mode == AdvanceMode::Tick)
    }) else {
        return elements(document).collect();
    };
    let mut roots = restyles
        .into_iter()
        .filter(|(root, _)| {
            host.is_connected(*root) && host.owner_document_handle(*root) == Some(document)
        })
        .map(|(mut root, scope)| {
            // The light children of a slot's host inherit through the
            // shadow branch, outside its DOM subtree. Include both sides
            // of that boundary, including slots forwarded to another host.
            if scope == StyleInvalidationScope::Subtree {
                while let Some(shadow) = host.containing_shadow_root(root)
                    && host
                        .shadow_including_subtree(root)
                        .any(|h| host.is_html_element_named(h, "slot"))
                    && let Some(parent) = host.shadow_root_host(shadow)
                {
                    root = parent;
                }
            }
            (root, scope)
        })
        .collect::<Vec<_>>();
    roots.sort_unstable_by(|(a, scope_a), (b, scope_b)| {
        host.compare_handles_in_shadow_including_tree_order(*a, *b)
            .then_with(|| scope_b.cmp(scope_a))
    });
    let mut targets = Vec::new();
    let mut covered = None;
    for (root, scope) in roots {
        if covered.is_some_and(|ancestor| {
            host.dom()
                .is_host_including_inclusive_ancestor(ancestor, root)
        }) {
            continue;
        }
        if scope == StyleInvalidationScope::Subtree {
            targets.extend(elements(root));
            covered = Some(root);
        } else if host.element(root).is_some() {
            targets.push(root);
        }
    }
    targets
}

/// Establish the complete native association before timing can produce events.
/// Creating a JS wrapper only exposes it; it must not complete initialization.
fn create_css_animation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    owner: WindowDocumentOwner,
    pseudo: AnimationPseudo,
    kind: AnimationKind,
    name: String,
    now: Instant,
) -> Option<AnimationInstance> {
    let document = runtime.dom_host().owner_document_handle(handle)?;
    let origin = runtime.document_animation_origin(document)?;
    let dispatch = runtime.owner_dispatch_scope_for_node(handle)?;
    let mut instance = AnimationInstance::css(kind, name, handle, pseudo, now);
    instance.execution_owner = Some(crate::native_bridge::WindowDocumentTaskTarget::new(
        owner, dispatch,
    ));
    instance.service_owner = instance.execution_owner;
    instance.timeline_document = Some(document);
    instance.timeline_origin = Some(origin);
    Some(instance)
}

/// Reconcile both CSS animation families at the same style-change time.
fn reconcile_css_element(
    runtime: &PageScriptHost,
    style: &ComputedStyleRead<'_>,
    owner: WindowDocumentOwner,
    now: Instant,
    changed_at: Instant,
) -> AnimationUpdates {
    let handle = style.handle_for_animation();
    let rendered = style.css_lifecycle_is_rendered();
    let state = runtime.animation_service();
    let current = style.style_snapshot().filter(|_| rendered);
    let marker = current.and_then(|_| style.animation_marker_style());
    let (previous, previous_marker) = {
        let mut document = state.css_mut(owner);
        let previous = match current {
            Some(snapshot) => document.before_styles.insert(handle, snapshot.clone()),
            None => document.before_styles.remove(&handle),
        };
        let previous_marker = match marker.as_ref() {
            Some(marker) => document.before_markers.insert(handle, marker.clone()),
            None => document.before_markers.remove(&handle),
        };
        (previous, previous_marker)
    };
    let mut updates = AnimationUpdates::default();
    for pseudo in [
        AnimationPseudo::Element,
        AnimationPseudo::Marker,
        AnimationPseudo::Before,
        AnimationPseudo::After,
    ] {
        let target = CssTarget {
            style,
            pseudo,
            current: current.and_then(|s| s.animation_values(pseudo, marker.as_ref())),
            previous: previous
                .as_ref()
                .and_then(|s| s.animation_values(pseudo, previous_marker.as_ref())),
        };
        if target.current.is_none() && target.previous.is_none() {
            continue;
        }
        let samples =
            sampling::sample_before_reconciliation(runtime, handle, pseudo.pseudo_element(), now);
        updates.append(scan_element_animations(runtime, &target, changed_at, owner));
        updates.append(scan_element_transitions(
            runtime,
            &target,
            now,
            owner,
            sampling::animation_origin_samples(&samples),
        ));
        // Retain the host's old inherited values before comparing either
        // generated box. Neither box can contribute to the other's base.
        if pseudo == AnimationPseudo::Element
            && let Some(before) = previous.as_ref()
            && (!samples.is_empty()
                || current.is_none_or(|after| {
                    !style::servo_arc::Arc::ptr_eq(
                        &before.computed_values(),
                        &after.computed_values(),
                    )
                }))
        {
            state
                .css_mut(owner)
                .remember_before_change_style(handle, before.clone(), samples);
        }
    }
    if let std::collections::hash_map::Entry::Occupied(mut entry) =
        state.css_mut(owner).elements.entry(handle)
        && entry.get_mut().prune()
    {
        entry.remove();
    }
    updates
}

struct CssTarget<'a> {
    style: &'a ComputedStyleRead<'a>,
    pseudo: AnimationPseudo,
    current: Option<&'a style::servo_arc::Arc<style::properties::ComputedValues>>,
    previous: Option<&'a style::servo_arc::Arc<style::properties::ComputedValues>>,
}

fn scan_element_animations(
    runtime: &PageScriptHost,
    target: &CssTarget<'_>,
    changed_at: Instant,
    owner: WindowDocumentOwner,
) -> AnimationUpdates {
    let style = target.style;
    let handle = style.handle_for_animation();
    let pseudo = target.pseudo;
    let mut declarations = target
        .current
        .map(|values| crate::style_engine::css_animation_declarations(values))
        .unwrap_or_default();
    let mut document = runtime.animation_service().css_mut(owner);
    if declarations.is_empty()
        && document
            .elements
            .get(&handle)
            .and_then(|s| s.target(pseudo))
            .is_none()
    {
        return AnimationUpdates::default();
    }
    let mut previous = std::mem::take(&mut document.target_mut(handle, pseudo).animations);
    drop(document);
    let mut current = Vec::with_capacity(declarations.len());
    // Match duplicate names from the end, but retain the actual instance.
    for (index, declaration) in declarations.drain(..).enumerate().rev() {
        let Some(frames) = crate::native_bridge::element::css_animation_effect_keyframes(
            style,
            &declaration.name,
            &declaration.timing.easing,
        ) else {
            continue;
        };
        let (animation, new_animation) = if let Some(index) = previous
            .iter()
            .rposition(|old| old.borrow().name == declaration.name)
        {
            (previous.remove(index), false)
        } else {
            let Some(instance) = create_css_animation(
                runtime,
                handle,
                owner,
                pseudo,
                AnimationKind::CssAnimation,
                declaration.name,
                changed_at,
            ) else {
                continue;
            };
            (instance.shared(), true)
        };
        {
            let mut instance = animation.borrow_mut();
            if let Some(css) = &mut instance.css {
                css.order = index as u64;
            }
            instance.update_css_timing(declaration.timing, changed_at);
            if instance.css.is_some() && instance.uses_css_timeline_binding() {
                use crate::style_engine::CssAnimationTimeline;
                use moli_animation::{AnimationCommand, TimelineState};
                let document = (declaration.timeline == CssAnimationTimeline::Document)
                    .then(|| runtime.dom_host().owner_document_handle(handle))
                    .flatten();
                if instance.timeline_document != document {
                    instance.timeline_document = document;
                    // A detached timeline still has a coordinate for startTime.
                    if let Some(origin) =
                        document.and_then(|doc| runtime.document_animation_origin(doc))
                    {
                        if let Some(previous) = instance.timeline_origin {
                            instance.playback.rebase_timeline(previous, origin);
                        }
                        instance.timeline_origin = Some(origin);
                    }
                    let timeline = match document {
                        Some(doc) if runtime.document_is_fully_active(doc) => TimelineState::Active,
                        Some(_) => TimelineState::Inactive,
                        None => TimelineState::None,
                    };
                    let _ = instance
                        .playback
                        .command(AnimationCommand::SetTimeline(timeline), changed_at);
                    if new_animation
                        && declaration.timeline == CssAnimationTimeline::None
                        && instance.playback.play_state(changed_at)
                            != moli_animation::PlayState::Paused
                    {
                        // A CSS animation created without a timeline starts
                        // with a pending play and cannot advance that hold.
                        instance.playback.play(changed_at);
                    }
                }
            }
            if instance.css.as_ref().is_some_and(|css| css.controls_effect)
                && let Some(effect) = instance.playback.effect()
            {
                let mut effect = effect.borrow_mut();
                if !effect.keyframes_overridden {
                    effect.set_keyframes(frames);
                }
            }
        }
        current.push(animation);
    }
    current.reverse();
    let mut document = runtime.animation_service().css_mut(owner);
    document.target_mut(handle, pseudo).animations = current;
    let mut updates = AnimationUpdates::default();
    for animation in previous {
        updates.append(events::cancel_css_animation(&animation, handle, changed_at));
    }
    updates
}

fn scan_element_transitions(
    runtime: &PageScriptHost,
    target: &CssTarget<'_>,
    now: Instant,
    owner: WindowDocumentOwner,
    before_samples: &[EffectSample],
) -> AnimationUpdates {
    let style = target.style;
    let handle = style.handle_for_animation();
    let pseudo = target.pseudo;
    let Some(values) = target.current else {
        let mut document = runtime.animation_service().css_mut(owner);
        let Some(element) = document.elements.get_mut(&handle) else {
            return AnimationUpdates::default();
        };
        let state = element.target_mut(pseudo);
        state.completed_transitions.clear();
        let mut updates = AnimationUpdates::default();
        for transition in state.running_transitions.drain(..) {
            updates.append(events::cancel_css_animation(
                &transition.animation,
                handle,
                now,
            ));
        }
        return updates;
    };
    let has_transitions = runtime.animation_service().css(owner).is_some_and(|css| {
        css.elements
            .get(&handle)
            .and_then(|element| element.target(pseudo))
            .is_some_and(|state| {
                !state.running_transitions.is_empty() || !state.completed_transitions.is_empty()
            })
    });
    let ui = values.get_ui();
    // Timing changes affect new transitions, not the lifetime of existing ones.
    if !has_transitions
        && !ui
            .transition_duration_iter()
            .any(|time| time.seconds() > 0.0)
        && !ui.transition_delay_iter().any(|time| time.seconds() > 0.0)
    {
        return AnimationUpdates::default();
    }
    // Compare before/after animation-origin values at one instant. Transitions
    // sit above those effects and are sampled separately when interrupted.
    // Keep the canonical baselines for declaration invalidation, not as the
    // visual endpoints of an effect covered by CSS/WAAPI animation.
    let (before_parent, after_parent) = sampling::transition_parent_styles(
        runtime,
        handle,
        owner,
        now,
        target.previous.is_some(),
        style
            .style_snapshot()
            .filter(|_| pseudo != AnimationPseudo::Element),
    );
    let before_style = target.previous.map(|before| {
        style.project_animation_samples_from(before, before_samples, before_parent.context())
    });
    let current_style =
        style.project_animation_samples_from(values, before_samples, after_parent.context());
    let current_values = current_style.computed_values();
    // Finish style reads before borrowing state; even a lazy fallback may make
    // another ordinary style observation and establish its initial baseline.
    let declarations = crate::style_engine::transition_declarations(values);
    // Style dependency projection can observe ancestors in this Document.
    // Keep no mutable Document borrow while calculating interrupted effects.
    let (mut running, mut completed) = {
        let mut document = runtime.animation_service().css_mut(owner);
        let state = document.target_mut(handle, pseudo);
        (
            std::mem::take(&mut state.running_transitions),
            std::mem::take(&mut state.completed_transitions),
        )
    };
    for transition in running.extract_if(.., |t| {
        let state = t.animation.borrow();
        !state.playback.is_idle() && state.playback.committed_phase() == AnimationPhase::After
    }) {
        completed.insert(transition.property, transition.to);
    }
    let still_matches = |property: &style::properties::OwnedPropertyDeclarationId| {
        declarations
            .binary_search_by(|declaration| {
                crate::style_engine::transition_property_order(&declaration.property, property)
            })
            .is_ok()
    };
    completed.retain(|property, end| {
        still_matches(property)
            && crate::style_engine::transition_endpoint(property.as_borrowed(), &current_values)
                .is_some_and(|value| value == *end)
    });
    let mut updates = AnimationUpdates::default();
    running.retain(|transition| {
        if still_matches(&transition.property) {
            true
        } else {
            updates.append(events::cancel_css_animation(
                &transition.animation,
                handle,
                now,
            ));
            false
        }
    });
    for crate::style_engine::TransitionDeclaration {
        property,
        allow_discrete,
        delay,
        mut duration,
        easing,
    } in declarations
    {
        if completed.contains_key(&property) {
            continue;
        }
        let id = property.as_borrowed();
        let Some((mut from, value)) = before_style.as_ref().and_then(|before| {
            crate::style_engine::transition_endpoints(
                id,
                &before.computed_values(),
                &current_values,
            )
        }) else {
            continue;
        };
        let old = running
            .iter()
            .position(|transition| transition.property == property)
            .map(|index| running.remove(index));
        let mut factor = 1.0;
        let mut adjusted = from.clone();
        let mut delay = delay;
        if let Some(old) = old {
            if old.to == value {
                running.push(old);
                continue;
            }
            if !old.animation.borrow().playback.is_idle() {
                let sample = old.animation.borrow().sample_interval(id, now);
                from = sample
                    .and_then(|sample| {
                        sampling::sample_transition_value(
                            style,
                            values,
                            after_parent.context(),
                            id,
                            sample,
                        )
                    })
                    .unwrap_or_else(|| old.to.clone());
                if old.reversing_adjusted_start == value {
                    let progress = old.animation.borrow().progress(now).unwrap_or(1.0);
                    let timing = moli_animation::reverse_transition_timing(
                        duration,
                        delay,
                        progress,
                        old.shortening_factor,
                    );
                    factor = timing.shortening_factor;
                    duration = timing.duration;
                    delay = timing.delay;
                    adjusted = old.to.clone();
                } else {
                    adjusted = from.clone();
                }
            }
            updates.append(events::cancel_css_animation(&old.animation, handle, now));
        }
        if from == value || !delay.add_duration(duration).is_positive() {
            continue;
        }
        if !allow_discrete
            && ((matches!(id, style::properties::PropertyDeclarationId::Longhand(_))
                && id.is_discrete_animatable())
                || !from.interpolable_with(&value))
        {
            continue;
        }
        let Some(instance) = create_css_animation(
            runtime,
            handle,
            owner,
            pseudo,
            AnimationKind::CssTransition,
            id.name().into_owned(),
            now,
        ) else {
            continue;
        };
        let mut frames = crate::animation_model::KeyframeTrackBuilder::default();
        for (offset, value) in [(0.0, &from), (1.0, &value)] {
            frames.push_frame(
                offset,
                None,
                crate::animation_model::KeyframeDeclarations::from_native(vec![value.uncompute()]),
            );
        }
        {
            let mut effect = instance
                .playback
                .effect()
                .expect("CSS transition has an effect")
                .borrow_mut();
            effect.timing.delay = delay;
            effect.timing.duration = duration.into();
            effect.timing.fill = FillMode::Backwards;
            effect.easing = (*easing).clone();
            effect.set_keyframes(frames.finish());
        }
        let animation = instance.shared();
        running.push(RunningTransition {
            property,
            animation,
            to: value,
            reversing_adjusted_start: adjusted,
            shortening_factor: factor,
        });
    }
    let mut document = runtime.animation_service().css_mut(owner);
    let state = document.target_mut(handle, pseudo);
    state.running_transitions = running;
    state.completed_transitions = completed;
    updates
}
