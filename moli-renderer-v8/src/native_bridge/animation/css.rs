use super::{events, sampling, service, state::RunningTransition};
use crate::{
    animation_model::{
        Animation, AnimationInstance, AnimationKind, AnimationPseudo, AnimationUpdates,
        EffectSample,
    },
    document_runtime::{DomHandle, EventTargetHandle},
    dom::native::DomHost,
    dom_presentation::{flat_children, layout_element_classification},
    native_bridge::{
        PageScriptHost, WindowDocumentOwner,
        element::{ComputedStyleRead, StyleObservation},
    },
    style_engine::{
        AncestorQueries, AnimationRestyleScope, AnimationStyleContext, StyloComputedStyleSnapshot,
    },
};
use moli_animation::{AdvanceMode, AnimationPhase, FillMode};
use std::{collections::HashSet, time::Instant};
use style::{properties::ComputedValues, servo_arc::Arc};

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

/// Before the first scan of a document, an element without a baseline can still
/// have a box in the last layout.
pub(crate) fn awaits_first_css_lifecycle_scan(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> bool {
    service::animation_owner_for_node(runtime, document).is_some_and(|owner| {
        !has_scanned_document(runtime, owner)
            && document_may_have_css_lifecycle(runtime, document, owner)
    })
}

pub(crate) fn note_new_layout(runtime: &PageScriptHost, document: DomHandle) {
    if let Some(owner) = service::animation_owner_for_node(runtime, document) {
        runtime.animation_service().note_new_layout(owner);
    }
}

fn has_scanned_document(runtime: &PageScriptHost, owner: WindowDocumentOwner) -> bool {
    runtime
        .animation_service()
        .css(owner)
        .is_some_and(|css| css.has_scanned_document)
}

pub(crate) fn element_has_inline_css_lifecycle(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(attribute) = runtime.dom_host().dom().find_attribute(handle, "style") else {
        return false;
    };
    if attribute.style_is_blocked() || attribute.style_is_cssom_authored() {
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
                    if host.is_connected(root)
                        && let Some(owner) = service::animation_owner_for_node(runtime, root)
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

/// Resolve newly matching declarations and cancellations before sampling.
/// This never runs script or consumes phase history needed by the next tick.
pub(crate) fn observe_animation_style(
    runtime: &PageScriptHost,
    style: &ComputedStyleRead<'_>,
    owner: WindowDocumentOwner,
    rendered: Option<&mut AncestorQueries<bool>>,
) {
    let handle = style.handle_for_animation();
    let state = runtime.animation_service();
    let Some(change) = prepare_css_change(runtime, style, owner, AdvanceMode::Observe, rendered)
    else {
        return;
    };
    let now = runtime.animation_time();
    let (changed_at, previous_deadline) = {
        let mut css = state.css_mut(owner);
        let deadline = css
            .elements
            .get(&handle)
            .and_then(|element| element.next_deadline(now));
        (css.begin_reconciliation(now), deadline)
    };
    let mut updates = reconcile_css_element(runtime, style, owner, now, changed_at, change);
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
    let handles = observation.with_resolution_pass(document, |pass| {
        pass.prepare_animation_restyle_targets(AnimationRestyleScope::Tick)
    });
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
    let mut rendered = AncestorQueries::default();
    for handle in handles.iter().copied() {
        let style = observation.read_for_animation_reconciliation(handle);
        if let Some(change) = prepare_css_change(
            runtime,
            &style,
            owner,
            AdvanceMode::Tick,
            Some(&mut rendered),
        ) {
            updates.append(reconcile_css_element(
                runtime, &style, owner, now, changed_at, change,
            ));
        }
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

/// Settle newly matching declarations before looking up effect targets.
/// A query never consumes the work needed for lifecycle event delivery.
pub(super) fn ensure_animation_styles_current(
    observation: &mut StyleObservation<'_>,
    root: DomHandle,
    document: DomHandle,
    owner: WindowDocumentOwner,
) {
    if !document_may_have_css_lifecycle(observation.runtime(), document, owner) {
        return;
    }
    let handles = observation.with_resolution_pass(document, |pass| {
        pass.prepare_animation_restyle_targets(AnimationRestyleScope::Query(root))
    });
    #[cfg(test)]
    observation
        .runtime()
        .animation_service()
        .query_restyle_elements
        .update(|visits| visits + handles.len());
    for handle in handles {
        observation.read(handle);
    }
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

struct CssStyleChange<'a> {
    current: Option<&'a StyloComputedStyleSnapshot>,
    marker: Option<Arc<ComputedValues>>,
    previous: Option<StyloComputedStyleSnapshot>,
    previous_marker: Option<Arc<ComputedValues>>,
    /// A style read after the last layout shows which boxes the element had,
    /// even if it had none.
    has_known_boxes: bool,
}

impl CssStyleChange<'_> {
    // Descendant transitions need the old inherited values even when
    // this ancestor only had a script effect, or no effect at all.
    fn remember_before_change(
        &self,
        runtime: &PageScriptHost,
        owner: WindowDocumentOwner,
        handle: DomHandle,
        samples: Vec<EffectSample>,
    ) {
        if let Some(before) = &self.previous
            && (!samples.is_empty()
                || self.current.is_none_or(|after| {
                    !Arc::ptr_eq(&before.computed_values(), &after.computed_values())
                }))
        {
            runtime
                .animation_service()
                .css_mut(owner)
                .remember_before_change_style(handle, before.clone(), samples);
        }
    }
}

/// Even an idle element needs a before-change style. The next change can
/// introduce a transition and its new endpoint in the same rule.
fn prepare_css_change<'a>(
    runtime: &PageScriptHost,
    style: &'a ComputedStyleRead<'_>,
    owner: WindowDocumentOwner,
    mode: AdvanceMode,
    rendered: Option<&mut AncestorQueries<bool>>,
) -> Option<CssStyleChange<'a>> {
    let handle = style.handle_for_animation();
    let state = runtime.animation_service();
    let has_effect = if let Some(document) = state.css(owner) {
        let has_effect = document.elements.contains_key(&handle);
        if mode == AdvanceMode::Observe {
            if document.is_reconciling() {
                return None;
            }
            if let (Some(before), Some(after)) =
                (document.before_styles.get(&handle), style.style_snapshot())
                && before.same_animation_styles(after)
                && (!(has_effect || document.has_starting_styles)
                    || style.css_lifecycle_is_rendered())
            {
                let notes_boxes = !document.has_scanned_document && style.tracks_persistent_world();
                drop(document);
                if notes_boxes {
                    state.css_mut(owner).boxes_known_since_layout.insert(handle);
                }
                return None;
            }
        }
        has_effect
    } else {
        false
    };
    let current = style.style_snapshot().filter(|_| {
        runtime.dom_host().is_connected(handle)
            && runtime.is_rendered_with_observed_ancestors(handle, rendered)
    });
    let marker = current.and_then(|_| style.animation_marker_style());
    let reconcile = has_effect
        || current.is_some_and(StyloComputedStyleSnapshot::has_animation_style)
        || marker
            .as_deref()
            .is_some_and(crate::style_engine::has_animation_style);
    // A temporary layout viewport must not replace an idle element's
    // persistent transition baseline.
    if !reconcile && !style.tracks_persistent_world() {
        return None;
    }
    // A scan visits the descendants itself.
    let notes_descendants =
        current.is_none() && mode == AdvanceMode::Observe && style.tracks_persistent_world();
    let (previous, previous_marker, has_known_boxes, is_newly_hidden) = {
        let mut document = state.css_mut(owner);
        if current.is_some() {
            document.note_rendered(runtime.dom_host(), handle);
        }
        let is_newly_hidden = notes_descendants && document.hidden_subtrees.insert(handle);
        let has_known_boxes = !document.boxes_known_since_layout.insert(handle);
        let previous = match current {
            Some(snapshot) => document.before_styles.insert(handle, snapshot.clone()),
            None => document.before_styles.remove(&handle),
        };
        let previous_marker = match marker.as_ref() {
            Some(marker) => document.before_markers.insert(handle, marker.clone()),
            None => document.before_markers.remove(&handle),
        };
        (previous, previous_marker, has_known_boxes, is_newly_hidden)
    };
    if is_newly_hidden {
        note_descendants_without_box(runtime, owner, handle);
    }
    let change = CssStyleChange {
        current,
        marker,
        previous,
        previous_marker,
        has_known_boxes,
    };
    if reconcile {
        return Some(change);
    }
    if change.previous.is_some() {
        let samples = if state.has_indexed_effect(handle) {
            sampling::sample_before_reconciliation(runtime, handle, None, runtime.animation_time())
        } else {
            Vec::new()
        };
        change.remember_before_change(runtime, owner, handle, samples);
    }
    None
}

/// The boxes below a hidden element are gone too, even if nothing reads their
/// styles before they return. Only running and finished effects need a read.
fn note_descendants_without_box(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    hidden: DomHandle,
) {
    let host = runtime.dom_host();
    let mut with_effects = Vec::new();
    {
        let mut css = runtime.animation_service().css_mut(owner);
        let mut pending = flat_children(host, hidden, hidden);
        while let Some(handle) = pending.pop() {
            pending.extend(flat_children(host, hidden, handle));
            if host.element(handle).is_none() {
                continue;
            }

            css.boxes_known_since_layout.insert(handle);
            css.hidden_subtrees.insert(handle);
            if css.elements.contains_key(&handle) {
                with_effects.push(handle);
            } else {
                css.before_styles.remove(&handle);
                css.before_markers.remove(&handle);
            }
        }
    }

    // Descendants first, so that a read finds nothing left to do below it.
    for handle in with_effects.into_iter().rev() {
        let _style = ComputedStyleRead::new(runtime, handle);
    }
}

/// Reconcile both CSS animation families at the same style-change time.
fn reconcile_css_element(
    runtime: &PageScriptHost,
    style: &ComputedStyleRead<'_>,
    owner: WindowDocumentOwner,
    now: Instant,
    changed_at: Instant,
    change: CssStyleChange<'_>,
) -> AnimationUpdates {
    let handle = style.handle_for_animation();
    let state = runtime.animation_service();
    #[cfg(test)]
    state.css_style_changes.update(|count| count + 1);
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
            current: change
                .current
                .and_then(|s| s.animation_values(pseudo, change.marker.as_ref())),
            previous: change
                .previous
                .as_ref()
                .and_then(|s| s.animation_values(pseudo, change.previous_marker.as_ref())),
            has_known_boxes: change.has_known_boxes,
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
        if pseudo == AnimationPseudo::Element {
            change.remember_before_change(runtime, owner, handle, samples);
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
    has_known_boxes: bool,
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
        // Rule lookup is tree-scoped. Matching an existing CSSAnimation
        // against the new list uses the decoded name alone.
        let name = declaration.name.as_atom().expect("resolved keyframes");
        let (animation, new_animation) = if let Some(index) = previous
            .iter()
            .rposition(|old| old.borrow().name == AsRef::<str>::as_ref(name))
        {
            (previous.remove(index), false)
        } else {
            let Some(instance) = create_css_animation(
                runtime,
                handle,
                owner,
                pseudo,
                AnimationKind::CssAnimation,
                name.to_string(),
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

/// Before the first scan of a document, a layout does not update the baselines.
/// A box can be on the screen without one, and a baseline can outlive its box.
/// So the last layout decides, unless the style was read after it. A new
/// pseudo-element has no box there, even if its element has one.
fn had_box_in_last_layout(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    target: &CssTarget<'_>,
) -> Option<bool> {
    if target.has_known_boxes || has_scanned_document(runtime, owner) {
        return None;
    }

    let handle = target.style.handle_for_animation();
    let had_box = runtime.had_box_in_last_layout(handle, target.pseudo.layout_pseudo())?;

    (had_box || !is_inside_replaced_element(runtime.dom_host(), handle, target.pseudo))
        .then_some(had_box)
}

/// The layout can leave out what is inside of replaced elements: SVG content,
/// `<foreignObject>` included, and the pseudo-elements of an `<input>`.
fn is_inside_replaced_element(host: &DomHost, handle: DomHandle, pseudo: AnimationPseudo) -> bool {
    let mut container = match pseudo {
        AnimationPseudo::Element => host.flat_tree_parent(handle),
        _ => Some(handle),
    };
    while let Some(node) = container {
        if host
            .element(node)
            .is_some_and(|element| layout_element_classification(element).1.is_some())
        {
            return true;
        }
        container = host.flat_tree_parent(node);
    }
    false
}

/// With `display: contents` an element is on the screen without a box of its
/// own. The boxes of its children show it.
fn was_rendered_without_box(
    runtime: &PageScriptHost,
    target: &CssTarget<'_>,
    before: &ComputedValues,
) -> bool {
    if target.pseudo != AnimationPseudo::Element {
        return false;
    }

    let host = runtime.dom_host();
    let handle = target.style.handle_for_animation();
    let mut inside = flat_children(host, handle, handle);
    if inside.is_empty() {
        return before.clone_display().is_contents();
    }
    while let Some(node) = inside.pop() {
        if runtime.had_box_in_last_layout(node, None) == Some(true) {
            return true;
        }
        inside.extend(flat_children(host, handle, node));
    }
    false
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
    // A timing change alone cannot cancel a running transition.
    if !has_transitions && !values.get_ui().specifies_transitions() {
        return AnimationUpdates::default();
    }
    let has_starting_style = crate::style_engine::has_starting_style(values);
    let had_box = had_box_in_last_layout(runtime, owner, target);
    // Without a starting style, transitions do not depend on new boxes here.
    let previous = target.previous.filter(|before| {
        !has_starting_style
            || had_box != Some(false)
            || was_rendered_without_box(runtime, target, before)
    });
    // Compare before/after animation-origin values at one instant. Transitions
    // sit above those effects and are sampled separately when interrupted.
    // Keep the canonical baselines for declaration invalidation, not as the
    // visual endpoints of an effect covered by CSS/WAAPI animation.
    let (before_parent, after_parent) = sampling::transition_parent_styles(
        runtime,
        handle,
        owner,
        now,
        previous.is_some(),
        style
            .style_snapshot()
            .filter(|_| pseudo != AnimationPseudo::Element),
    );
    if has_starting_style {
        runtime
            .animation_service()
            .css_mut(owner)
            .has_starting_styles = true;
    }
    let before_style = match previous {
        Some(before) => Some(style.project_animation_samples_from(
            before,
            before_samples,
            before_parent.context(),
        )),
        // A new box has no such style. It starts from its `@starting-style`.
        None if has_starting_style && had_box != Some(true) => {
            let context = AnimationStyleContext {
                is_starting_style: true,
                ..after_parent.context()
            };
            Some(style.project_animation_samples_from(values, before_samples, context))
                .filter(|start| !start.computed_values().clone_display().is_none())
        }
        None => None,
    };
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
