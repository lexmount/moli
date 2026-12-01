use moli_animation::{AnimationPhase, FillMode, SamplingMode};
use std::time::Instant;
use style::{device::Device, properties::ComputedValues, servo_arc::Arc as StyleArc};

use crate::animation_model::{
    Animation, AnimationInstance, AnimationKind, AnimationUpdates, CssLifecycleEvent, EffectSample,
    PlaybackEventKind, QueuedAnimationEvent,
};
use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::native_bridge::context_host::RunningTransition;
use crate::native_bridge::{PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::style_engine::{
    AnimationStyleContext, StyloComputedStyleSnapshot, sampled_root_font_basis_changed,
};

use super::ComputedStyleRead;
use super::events::dispatch_public_event;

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
        .animation_transition_state()
        .document(owner)
        .is_some_and(|state| !state.elements.is_empty())
        || runtime.document_has_css_lifecycle_style_sources(document)
}

pub(crate) fn element_has_inline_css_lifecycle(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(attribute) = runtime.dom_host().dom().find_attribute(handle, "style") else {
        return false;
    };
    let Some(style) = attribute.cssom_style() else {
        return css_lifecycle_source_may_apply(attribute.value());
    };
    let state = style.read();
    state.block.property_is_declared("animation")
        || state.block.property_is_declared("transition")
        || state
            .source_entries()
            .iter()
            .chain(state.side_entries())
            .any(|entry| css_lifecycle_source_may_apply(&entry.name))
}

pub(crate) fn element_tree_has_inline_css_lifecycle(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> bool {
    document_elements_in_tree_order(runtime, root)
        .into_iter()
        .any(|handle| element_has_inline_css_lifecycle(runtime, handle))
}

fn lifecycle_owner_is_current(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    owner: WindowDocumentOwner,
) -> bool {
    unsafe { &*runtime_ptr }
        .current_window_document_task_target(scope)
        .map(|target| target.owner())
        == Some(owner)
}

pub(crate) fn animation_owner_for_node(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<WindowDocumentOwner> {
    animation_task_target(runtime, handle).map(WindowDocumentTaskTarget::owner)
}

fn animation_task_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<WindowDocumentTaskTarget> {
    let dispatch = runtime.owner_dispatch_scope_for_node(handle)?;
    runtime.current_window_document_task_target_for_dispatch_scope(dispatch)
}

/// Ordinary style updates reconcile declarations into the same instances that
/// getters and script methods observe. They collect values, never author callbacks.
pub(crate) fn animation_style_may_apply(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    if runtime.animation_transition_state().has_effects()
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
    let state = runtime.animation_transition_state();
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
    let Some(owner) = animation_owner_for_node(runtime, handle) else {
        return;
    };
    let has_effect = if let Some(document) = state.document(owner) {
        if document.reconciling_style {
            return;
        }
        if let (Some(before), Some(after)) =
            (document.before_styles.get(&handle), style.style_snapshot())
            && style::servo_arc::Arc::ptr_eq(&before.computed_values(), &after.computed_values())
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
        let mut document = runtime.animation_transition_state().document_mut(owner);
        document.reconciling_style = true;
        let deadline = document
            .elements
            .get(&handle)
            .and_then(|element| element.next_deadline(now));
        (document.begin_style_sample(now), deadline)
    };
    let mut updates = reconcile_css_element(runtime, style, owner, now, changed_at);
    let effects = {
        let mut document = state.document_mut(owner);
        document.reconciling_style = false;
        document
            .elements
            .get(&handle)
            .map(|element| element.effects().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    for effect in effects {
        updates.append(observe_animation_phase(&effect, handle, now));
        if effect.borrow().playback.needs_timeline_service(now) {
            activate_css_effect(runtime, owner, &effect, now);
        }
    }
    let mut document = state.document_mut(owner);
    let deadline = document
        .elements
        .get(&handle)
        .and_then(|element| element.next_deadline(now));
    let needs_work = !updates.is_empty()
        || !document.pending_updates.is_empty()
        || previous_deadline != deadline;
    document.finish_observed_style_sample();
    drop(document);
    queue_animation_updates(runtime, owner, updates);
    if needs_work {
        runtime.queue_animation_timeline_tick(handle);
    }
}

/// Effect target lookup is independent of its timeline's Document owner. CSS
/// associations supply declaration order; the weak index supplies script and
/// retargeted effects without becoming a second owner of their lifetime.
fn effects_for_element(runtime: &PageScriptHost, handle: DomHandle) -> Vec<Animation> {
    if !runtime.animation_transition_state().has_effects() {
        return Vec::new();
    }
    let mut css = Vec::new();
    let mut transitions = Vec::new();
    if let Some(owner) = animation_owner_for_node(runtime, handle)
        && let Some(document) = runtime.animation_transition_state().document(owner)
        && let Some(state) = document.elements.get(&handle)
    {
        css.extend(state.animations.iter().cloned());
        transitions.extend(
            state
                .running_transitions
                .iter()
                .map(|t| t.animation.clone()),
        );
    }
    css.extend(
        runtime
            .animation_transition_state()
            .effects_for_target(handle),
    );
    css.extend(transitions);
    let mut seen = std::collections::HashSet::new();
    css.retain(|a| {
        let a = a.borrow();
        a.target() == Some(handle) && seen.insert(a.playback.id())
    });
    sort_in_composite_order(runtime, &mut css);
    css
}

/// CSS ownership survives effect retargeting. Read through the owning element's
/// ordinary style boundary without holding an instance borrow across reconciliation.
pub(crate) fn synchronize_css_animation_style(runtime: &PageScriptHost, animation: &Animation) {
    let owner = {
        let state = animation.borrow();
        state.css_owner()
    };
    if let Some(owner) = owner {
        let _style = ComputedStyleRead::new(runtime, owner);
    }
}

fn sort_in_composite_order(runtime: &PageScriptHost, effects: &mut [Animation]) {
    effects.sort_by(|left, right| {
        left.borrow()
            .composite_order()
            .compare(right.borrow().composite_order(), runtime.dom_host())
    });
}

/// Resolve the complete dependency context through this effect before
/// extracting its properties. Higher effects never enter the projection.
pub(crate) fn sample_animation_properties_through(
    runtime: &PageScriptHost,
    handle: DomHandle,
    animation: &Animation,
) -> Option<Vec<(String, String)>> {
    let now = runtime.animation_time();
    let _sample = runtime.common.animation_clock.enter_script_time(now);
    // Retargeted effects can still receive timing and removal updates from
    // their CSS owners. Reconcile those owners before reading the effect stack.
    let mut observed = std::collections::HashSet::from([handle]);
    for effect in std::iter::once(animation).chain(&effects_for_element(runtime, handle)) {
        let owner = effect.borrow().css_owner();
        if let Some(owner) = owner.filter(|owner| observed.insert(*owner)) {
            let _style = ComputedStyleRead::new(runtime, owner);
        }
    }
    let read = ComputedStyleRead::new(runtime, handle);
    let dom = runtime.dom_host();
    if !dom
        .owner_document_handle(handle)
        .is_some_and(|document| runtime.document_is_fully_active(document))
        || !runtime.is_rendered_after_style_observation(handle)
    {
        return None;
    }
    let committing = animation.borrow().playback.id();
    let mut effects = effects_for_element(runtime, handle);
    // A no-fill effect may have left the target index after finishing. Its
    // wrapper still owns it and commitStyles must include its exact endpoint.
    if !effects
        .iter()
        .any(|effect| std::rc::Rc::ptr_eq(effect, animation))
    {
        effects.push(animation.clone());
        sort_in_composite_order(runtime, &mut effects);
    }
    let index = effects
        .iter()
        .position(|effect| std::rc::Rc::ptr_eq(effect, animation))
        .expect("the committing animation is in the effect stack");
    let samples = sample_effect_values_for(runtime, &effects[..=index], now, Some(committing));
    if samples.is_empty() {
        return Some(Vec::new());
    }
    let projected = read.project_animation_samples(&samples)?;
    let computed = projected.computed_values();
    let properties = {
        let animation = animation.borrow();
        let Some(effect) = animation.playback.effect() else {
            return Some(Vec::new());
        };
        effect
            .borrow()
            .frames
            .iter()
            .map(|frame| frame.property.clone())
            .collect::<Vec<_>>()
    };
    let mut seen = std::collections::HashSet::new();
    Some(
        properties
            .iter()
            .filter_map(|property| {
                use style::properties::{LonghandId, PropertyDeclarationId};
                let id = match property.as_borrowed() {
                    PropertyDeclarationId::Longhand(id) => {
                        PropertyDeclarationId::Longhand(id.to_physical(computed.writing_mode))
                    }
                    id => id,
                };
                if !seen.insert(id.to_owned()) {
                    return None;
                }
                let property = id.name();
                let used_transform = (id == PropertyDeclarationId::Longhand(LonghandId::Transform))
                    .then(|| {
                        super::geometry::resolve_interpolated_transform(runtime, handle, &computed)
                    })
                    .flatten();
                let value = used_transform.or_else(|| projected.property_value(&property))?;
                Some((property.into_owned(), value))
            })
            .collect(),
    )
}

pub(crate) fn sample_animation_property(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    sample_property_from_effects(
        runtime,
        handle,
        property,
        &effects_for_element(runtime, handle),
    )
}

fn sample_property_from_effects(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    effects: &[Animation],
) -> Option<String> {
    use style::properties::{PropertyDeclarationId, PropertyId};
    let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
    let declaration = match &id {
        PropertyId::NonCustom(id) => PropertyDeclarationId::Longhand(id.as_longhand()?),
        PropertyId::Custom(name) => PropertyDeclarationId::Custom(name),
    };
    let samples = sample_effect_values(runtime, effects, runtime.animation_time());
    if !samples
        .iter()
        .any(|sample| sample.property.as_borrowed() == declaration)
    {
        return None;
    }
    let style = ComputedStyleRead::new(runtime, handle);
    sample_property_from_intervals(&style, property, &samples)
}

fn sample_transition_value(
    style: &ComputedStyleRead<'_>,
    property: style::properties::PropertyDeclarationId<'_>,
    sample: crate::animation_model::SpecifiedSample,
) -> Option<style::properties::animated_properties::AnimationValue> {
    let sample = crate::animation_model::EffectSample {
        value: sample,
        kind: AnimationKind::CssTransition,
    };
    let projected = style.project_animation_samples(&[sample])?;
    crate::style_engine::transition_endpoint(property, &projected.computed_values())
}

fn sample_property_from_intervals(
    style: &ComputedStyleRead<'_>,
    property: &str,
    samples: &[crate::animation_model::EffectSample],
) -> Option<String> {
    if samples.is_empty() {
        return None;
    }
    style
        .project_animation_samples(samples)?
        .property_value(property)
}

pub(crate) fn sample_animation_values(
    runtime: &PageScriptHost,
    handle: DomHandle,
    now: Instant,
) -> Vec<crate::animation_model::EffectSample> {
    sample_effect_values(runtime, &effects_for_element(runtime, handle), now)
}

#[derive(Clone, Copy)]
enum TransitionStyle {
    Before,
    After,
}

fn animation_origin_samples(samples: &[EffectSample]) -> &[EffectSample] {
    &samples[..samples.partition_point(|sample| sample.kind != AnimationKind::CssTransition)]
}

fn transition_parent_sample(
    runtime: &PageScriptHost,
    handle: DomHandle,
    owner: WindowDocumentOwner,
    now: Instant,
    phase: TransitionStyle,
) -> (Option<StyleArc<ComputedValues>>, Option<Device>) {
    let state = runtime.animation_transition_state();
    let before = matches!(phase, TransitionStyle::Before);
    if !state.has_effects()
        && state
            .document(owner)
            .is_none_or(|document| document.before_change_styles.is_empty())
    {
        return (None, None);
    }
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return (None, None);
    };
    let mut ancestors = Vec::new();
    let mut current = handle;
    while let Some((parent, base)) = runtime.animation_parent_style(current) {
        ancestors.push((parent, base));
        current = parent;
    }
    let mut sampled = None;
    let mut device = None;
    for (parent, canonical) in ancestors.into_iter().rev() {
        let retained = state
            .document(owner)
            .and_then(|document| document.before_change_styles.get(&parent).cloned());
        let previous = if before {
            retained
                .as_deref()
                .map(|snapshot| snapshot.canonical.computed_values())
                .or_else(|| {
                    state.document(owner).and_then(|document| {
                        document
                            .before_styles
                            .get(&parent)
                            .map(StyloComputedStyleSnapshot::computed_values)
                    })
                })
        } else {
            None
        };
        if parent == current
            && let Some(previous) = previous.as_ref()
        {
            // Root-relative units use the device's root style during recascade.
            device = runtime.animation_device_for_root_style(document, previous);
        }
        let base = previous.as_ref().unwrap_or(&canonical);
        let live_samples;
        let values = if let Some(retained) = retained.as_deref() {
            // After-change uses the previous CSS animations and excludes
            // the previous CSS transitions.
            if before {
                retained.samples.as_slice()
            } else {
                animation_origin_samples(&retained.samples)
            }
        } else {
            let mut effects = effects_for_element(runtime, parent);
            if !before {
                effects.retain(|effect| {
                    effect.borrow().composite_kind() != AnimationKind::CssTransition
                });
            }
            live_samples = sample_effect_values(runtime, &effects, now);
            live_samples.as_slice()
        };
        // A child's recascade may need a previous parent style even when
        // the parent has no effects of its own.
        if values.is_empty() && sampled.is_none() && style::servo_arc::Arc::ptr_eq(base, &canonical)
        {
            continue;
        }
        let projected = runtime.project_animation_values(
            document,
            parent,
            base,
            values,
            AnimationStyleContext {
                parent: sampled.as_ref(),
                device: device.as_ref(),
            },
        );
        if sampled_root_font_basis_changed(base, &projected) {
            if let Some(device) = device.as_ref() {
                device.update_root_font_relative_state(&projected);
            } else {
                device = runtime.animation_device_for_root_style(document, &projected);
            }
        }
        sampled = Some(projected);
    }
    (sampled, device)
}

fn sample_effect_values(
    runtime: &PageScriptHost,
    effects: &[Animation],
    now: Instant,
) -> Vec<crate::animation_model::EffectSample> {
    sample_effect_values_for(runtime, effects, now, None)
}
fn sample_effect_values_for(
    runtime: &PageScriptHost,
    effects: &[Animation],
    now: Instant,
    committing: Option<moli_animation::AnimationId>,
) -> Vec<crate::animation_model::EffectSample> {
    // Transitions have their own cascade origin. Apply that origin after
    // animations while retaining composite order within each origin.
    let transitions = effects
        .partition_point(|effect| effect.borrow().composite_kind() == AnimationKind::CssTransition);
    let mut values = Vec::new();
    for animation in effects[transitions..].iter().chain(&effects[..transitions]) {
        refresh_animation_timeline(runtime, animation);
        let animation = animation.borrow();
        // Endpoint inclusion belongs to the committing animation. Lower effects
        // supply the same underlying values as ordinary presentation.
        let mode = if committing == Some(animation.playback.id()) {
            SamplingMode::CommitStyles
        } else {
            SamplingMode::Presentation
        };
        let Some(progress) = animation.playback.progress_for_sample(now, mode) else {
            continue;
        };
        let effect = animation
            .playback
            .effect()
            .expect("sampled animation has an effect")
            .borrow();
        for frame in &effect.frames {
            if let Some(value) = effect.sample_interval(frame, progress) {
                values.push(crate::animation_model::EffectSample {
                    value,
                    kind: animation.composite_kind(),
                });
            }
        }
    }
    values
}

pub(crate) fn animations_for_element(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Vec<Animation> {
    let _style = ComputedStyleRead::new(runtime, handle);
    let now = runtime.animation_time();
    let mut effects = effects_for_element(runtime, handle);
    effects.retain(|a| a.borrow().playback.is_relevant(now));
    effects
}

/// Run one coalesced CSS animation/transition rescan for the Document.
///
/// Animations that newly apply dispatch `animationstart`; animations whose
/// declared active duration has elapsed dispatch `animationend`; animations
/// removed before completion dispatch `animationcancel`. Transitions compare
/// each transitioned property against the previous scan and dispatch
/// `transitionrun`/`transitionstart`/`transitionend`/`transitioncancel`.
pub(crate) fn dispatch_animation_transition_scan(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    owner: WindowDocumentOwner,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let handles = document_elements_in_tree_order(runtime, document_handle);
    let now = runtime.animation_time();
    let _sample = runtime.common.animation_clock.enter_script_time(now);
    let mut updates = AnimationUpdates::default();

    // Cancellation is observable even after removal. Take the records before
    // releasing them, then publish their events with the rest of this batch.
    let connected: std::collections::HashSet<DomHandle> = handles.iter().copied().collect();
    let changed_at = {
        let runtime = unsafe { &*runtime_ptr };
        let (changed_at, removed) = {
            let mut document = runtime.animation_transition_state().document_mut(owner);
            (
                {
                    document.reconciling_style = true;
                    document.begin_style_sample(now)
                },
                document.take_disconnected(&connected),
            )
        };
        for (handle, state) in removed {
            for animation in state
                .animations
                .into_iter()
                .chain(state.running_transitions.into_iter().map(|t| t.animation))
            {
                updates.append(cancel_css_animation(&animation, handle, now));
            }
        }
        changed_at
    };

    for handle in handles.iter().copied() {
        let runtime = unsafe { &*runtime_ptr };
        if runtime.dom_host().owner_document_handle(handle) != Some(document_handle) {
            continue;
        }
        let style = ComputedStyleRead::new(runtime, handle);
        updates.append(reconcile_css_element(
            runtime, &style, owner, now, changed_at,
        ));
    }
    {
        let runtime = unsafe { &*runtime_ptr };
        let mut document = runtime.animation_transition_state().document_mut(owner);
        document.reconciling_style = false;
        document.before_change_styles.clear();
        document.engine.prune();
        let effects = handles
            .iter()
            .filter_map(|handle| document.elements.get(handle))
            .flat_map(|element| element.effects())
            .cloned()
            .collect::<Vec<_>>();
        drop(document);
        for effect in effects {
            activate_css_effect(runtime, owner, &effect, now);
        }
    }
    updates.append(advance_active_animations(
        unsafe { &*runtime_ptr },
        owner,
        now,
    ));
    // Complete the whole style-change event before invoking any script. An
    // earlier element's callback must not change another element's old phase.
    let dispatched = dispatch_lifecycle_events(scope, runtime_ptr, document_handle, owner, updates);
    unsafe { &*runtime_ptr }
        .animation_transition_state()
        .finish_style_sample(owner);
    dispatched
}

fn document_elements_in_tree_order(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Vec<DomHandle> {
    let mut out = Vec::new();
    let mut stack = vec![document_handle];
    while let Some(handle) = stack.pop() {
        let Some(node) = runtime.dom_host().node(handle) else {
            continue;
        };
        if node.as_element().is_some() {
            out.push(handle);
        }
        let mut children = runtime.dom_host().child_handles(handle).collect::<Vec<_>>();
        if node.as_element().is_some()
            && let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle)
        {
            let mut shadow_children = runtime
                .dom_host()
                .child_handles(shadow_root)
                .collect::<Vec<_>>();
            shadow_children.append(&mut children);
            children = shadow_children;
        }
        stack.extend(children.into_iter().rev());
    }
    out
}

/// Establish the complete native association before timing can produce events.
/// Creating a JS wrapper only exposes it; it must not complete initialization.
fn create_css_animation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    owner: WindowDocumentOwner,
    kind: AnimationKind,
    name: String,
    now: Instant,
) -> Option<AnimationInstance> {
    let document = runtime.dom_host().owner_document_handle(handle)?;
    let origin = runtime.document_animation_origin(document)?;
    let dispatch = runtime.owner_dispatch_scope_for_node(handle)?;
    let mut instance = AnimationInstance::css(kind, name, handle, now);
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
    let state = runtime.animation_transition_state();
    let samples = sample_animation_values(runtime, handle, now);
    let before = state.document(owner).and_then(|document| {
        let before = document.before_styles.get(&handle)?;
        let style_changed = !style.style_snapshot().is_some_and(|current| {
            style::servo_arc::Arc::ptr_eq(&before.computed_values(), &current.computed_values())
        });
        // An unsampled ancestor can still supply the base for inherited
        // animation values from further up the tree.
        (!samples.is_empty() || style_changed).then(|| before.clone())
    });
    // Interrupted transitions sample their own old effect below. At the
    // animation origin the same old values apply to this element's two bases.
    let mut updates = scan_element_animations(runtime, style, rendered, handle, changed_at, owner);
    updates.append(scan_element_transitions(
        runtime,
        style,
        rendered,
        handle,
        now,
        owner,
        animation_origin_samples(&samples),
    ));
    if let Some(before) = before {
        state
            .document_mut(owner)
            .remember_before_change_style(handle, before, samples);
    }
    updates
}

/// State changes are committed before any event callback runs. A callback may
/// queue another style scan or replace the Document; no state borrow crosses it.
fn scan_element_animations(
    runtime: &PageScriptHost,
    style: &ComputedStyleRead<'_>,
    rendered: bool,
    handle: DomHandle,
    changed_at: Instant,
    owner: WindowDocumentOwner,
) -> AnimationUpdates {
    let mut declarations = if rendered {
        style
            .style_snapshot()
            .map(|snapshot| {
                crate::style_engine::css_animation_declarations(&snapshot.computed_values())
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut document = runtime.animation_transition_state().document_mut(owner);
    if declarations.is_empty() && !document.elements.contains_key(&handle) {
        return AnimationUpdates::default();
    }
    let mut previous = std::mem::take(&mut document.element_mut(handle).animations);
    drop(document);
    let mut current = Vec::with_capacity(declarations.len());
    // Match duplicate names from the end, but retain the actual instance.
    for (index, declaration) in declarations.drain(..).enumerate().rev() {
        let Some(frames) = super::css_animation_effect_keyframes(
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
    let mut document = runtime.animation_transition_state().document_mut(owner);
    document.element_mut(handle).animations = current;
    let mut updates = AnimationUpdates::default();
    for animation in previous {
        updates.append(cancel_css_animation(&animation, handle, changed_at));
    }
    updates
}

fn animation_event_target(
    runtime: &PageScriptHost,
    instance: &Animation,
) -> Option<(WindowDocumentTaskTarget, DomHandle)> {
    let state = instance.borrow();
    let owner = state.service_owner?;
    (runtime.current_window_document_task_target_for_dispatch_scope(owner.dispatch_scope())
        == Some(owner))
    .then(|| {
        let target = state
            .css_owner()
            .or_else(|| state.target())
            .unwrap_or_else(|| runtime.document_handle());
        (owner, target)
    })
}

pub(crate) fn commit_animation_update(
    runtime: &PageScriptHost,
    instance: &Animation,
    registry_target: DomHandle,
    association_changed: bool,
) {
    let transition_state = runtime.animation_transition_state();
    let (old, target, id, missing_service) = {
        let mut state = instance.borrow_mut();
        let target = state.target();
        let old = std::mem::replace(&mut state.registered_target, target);
        if state.execution_owner.is_none()
            && let Some(dispatch) = runtime.owner_dispatch_scope_for_node(registry_target)
        {
            state.execution_owner =
                runtime.current_window_document_task_target_for_dispatch_scope(dispatch);
        }
        (
            old,
            target,
            state.playback.id(),
            state.service_owner.is_none(),
        )
    };
    if old != target {
        if let Some(old) = old {
            transition_state.remove_script_reference(old, id);
        }
        if let Some(target) = target {
            transition_state.index_effect(target, instance);
        }
    }
    if old != target || association_changed || missing_service {
        let owner = animation_service_owner(runtime, instance);
        transition_state.move_service_owner(instance, owner);
    }
    if let Some((owner, target)) = animation_event_target(runtime, instance) {
        let updates = observe_animation_phase(instance, target, runtime.animation_time());
        transition_state
            .document_mut(owner.owner())
            .activate(instance);
        queue_animation_updates(runtime, owner.owner(), updates);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
    runtime.invalidate_animation_layout();
}

fn active_animation_timing_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<WindowDocumentTaskTarget> {
    if !runtime.document_is_fully_active(document) {
        return None;
    }
    animation_task_target(runtime, document)
}

fn queue_animation_updates(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    updates: AnimationUpdates,
) {
    let state = runtime.animation_transition_state();
    let mut local_notifications = updates.notifications;
    local_notifications.retain(|(animation, notification)| {
        let service = animation.borrow().service_owner;
        let Some(service) = service.filter(|target| target.owner() != owner) else {
            return true;
        };
        state
            .document_mut(service.owner())
            .pending_updates
            .notifications
            .push((animation.clone(), *notification));
        runtime.queue_animation_timeline_tick_for_owner(service);
        false
    });
    if !local_notifications.is_empty() {
        state
            .document_mut(owner)
            .pending_updates
            .notifications
            .extend(local_notifications);
    }
    for event in updates.events {
        let target = match &event.payload {
            CssLifecycleEvent::Playback(playback) => playback
                .timing_document
                .and_then(|document| active_animation_timing_target(runtime, document)),
            _ => animation_task_target(runtime, event.target),
        };
        let redirected = target.filter(|destination| destination.owner() != owner);
        let destination = redirected.map_or(owner, WindowDocumentTaskTarget::owner);
        state
            .document_mut(destination)
            .pending_updates
            .events
            .push(event);
        if let Some(destination) = redirected {
            runtime.queue_animation_timeline_tick_for_owner(destination);
        }
    }
}

pub(crate) fn queue_animation_finish_event(
    runtime: &PageScriptHost,
    animation: &Animation,
    now: Instant,
) {
    let event = QueuedAnimationEvent::playback(
        animation,
        runtime.document_handle(),
        PlaybackEventKind::Finish,
        now,
    );
    let timing_document = animation.borrow().timeline_document;
    let Some(owner) = timing_document
        .and_then(|document| active_animation_timing_target(runtime, document))
        .or_else(|| animation_event_target(runtime, animation).map(|(owner, _)| owner))
    else {
        return;
    };
    let collecting_events = {
        let mut document = runtime
            .animation_transition_state()
            .document_mut(owner.owner());
        document.pending_updates.events.push(event);
        document.collecting_events
    };
    // A finish committed by this batch's checkpoint already has a consumer.
    if !collecting_events {
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

/// Adapt core updates to Document events and promise notification work.
fn browser_animation_updates(
    animation: &Animation,
    target: DomHandle,
    records: Vec<moli_animation::AnimationEvent>,
    now: Instant,
) -> AnimationUpdates {
    use moli_animation::{AnimationEvent, PhaseEvent, PlaybackNotificationKind};
    let mut updates = AnimationUpdates::default();
    let instance = animation.borrow();
    for record in records {
        let (payload, scheduled_time) = match record {
            AnimationEvent::Run { elapsed }
                if instance.css.is_some() && instance.kind == AnimationKind::CssTransition =>
            {
                (
                    CssLifecycleEvent::Transition("transitionrun", instance.name.clone(), elapsed),
                    instance.playback.instant_at(0.0),
                )
            }
            AnimationEvent::Iteration { elapsed }
                if instance.css.is_some() && instance.kind == AnimationKind::CssAnimation =>
            {
                (
                    CssLifecycleEvent::Animation(
                        "animationiteration",
                        instance.name.clone(),
                        elapsed,
                    ),
                    instance.playback.effect_event_instant(elapsed),
                )
            }
            AnimationEvent::Playback(notification) => {
                updates
                    .notifications
                    .push((animation.clone(), notification));
                if notification.kind == PlaybackNotificationKind::Cancel {
                    updates.events.push(QueuedAnimationEvent::playback(
                        animation,
                        target,
                        PlaybackEventKind::Cancel,
                        now,
                    ));
                }
                continue;
            }
            AnimationEvent::Phase { kind, elapsed } if instance.css.is_some() => {
                let payload = match instance.kind {
                    AnimationKind::CssAnimation => CssLifecycleEvent::Animation(
                        match kind {
                            PhaseEvent::Start => "animationstart",
                            PhaseEvent::End => "animationend",
                            PhaseEvent::Cancel => "animationcancel",
                        },
                        instance.name.clone(),
                        elapsed,
                    ),
                    AnimationKind::CssTransition => CssLifecycleEvent::Transition(
                        match kind {
                            PhaseEvent::Start => "transitionstart",
                            PhaseEvent::End => "transitionend",
                            PhaseEvent::Cancel => "transitioncancel",
                        },
                        instance.name.clone(),
                        elapsed,
                    ),
                    AnimationKind::Script => continue,
                };
                let scheduled_time = match kind {
                    PhaseEvent::Cancel => instance.playback.timeline_attached().then_some(now),
                    _ => instance.playback.effect_event_instant(elapsed),
                };
                (payload, scheduled_time)
            }
            _ => continue,
        };
        updates.events.push(QueuedAnimationEvent {
            target,
            scheduled_time,
            order: instance.composite_order(),
            payload,
        });
    }
    updates
}

fn observe_animation_phase(
    animation: &Animation,
    target: DomHandle,
    now: Instant,
) -> AnimationUpdates {
    let records = animation
        .borrow_mut()
        .playback
        .advance(now, moli_animation::AdvanceMode::Observe);
    browser_animation_updates(animation, target, records, now)
}

fn cancel_css_animation(
    animation: &Animation,
    target: DomHandle,
    now: Instant,
) -> AnimationUpdates {
    animation.borrow_mut().playback.cancel(now);
    let updates = observe_animation_phase(animation, target, now);
    animation.borrow_mut().disassociate_css();
    updates
}

/// Only start/end boundaries need a wake; a running infinite animation does
/// not keep a periodic timer or create repeated rendering turns.
pub(crate) fn next_animation_transition_deadline(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
) -> Option<Instant> {
    runtime
        .animation_transition_state()
        .document(owner)?
        .engine
        .next_deadline(Instant::now())
}

fn animation_service_owner(
    runtime: &PageScriptHost,
    animation: &Animation,
) -> Option<WindowDocumentTaskTarget> {
    let state = animation.borrow();
    // Advance the animation in the same Document that dispatches its playback
    // events. The wrapper's realm still owns and settles its promises.
    if let Some(target) = state
        .timeline_document
        .and_then(|document| active_animation_timing_target(runtime, document))
    {
        return Some(target);
    }
    if let Some(owner) = state.execution_owner
        && runtime.current_window_document_task_target_for_dispatch_scope(owner.dispatch_scope())
            == Some(owner)
        && runtime
            .window_document_handle_for_dispatch_scope(owner.dispatch_scope())
            .is_some_and(|document| runtime.document_is_fully_active(document))
    {
        return Some(owner);
    }
    let document = runtime.dom_host().owner_document_handle(state.target()?)?;
    active_animation_timing_target(runtime, document)
}

fn activate_css_effect(
    runtime: &PageScriptHost,
    css_owner: WindowDocumentOwner,
    animation: &Animation,
    now: Instant,
) {
    let state = animation.borrow();
    let Some(service) = state.service_owner else {
        return;
    };
    let remote = service.owner() != css_owner;
    if remote && !state.playback.needs_timeline_service(now) {
        return;
    }
    drop(state);
    runtime
        .animation_transition_state()
        .document_mut(service.owner())
        .activate(animation);
    if remote {
        runtime.queue_animation_timeline_tick_for_owner(service);
    }
}

// Service routing changes at admission/target changes and Document retirement.
// It is not a new permission check on every sample; queueing and notification
// delivery still validate their exact owners at their execution boundaries.
pub(crate) fn rehome_animation_service(runtime: &PageScriptHost, animation: &Animation) {
    let service_owner = animation_service_owner(runtime, animation);
    if runtime
        .animation_transition_state()
        .move_service_owner(animation, service_owner)
        && let Some(owner) = service_owner
    {
        runtime
            .animation_transition_state()
            .document_mut(owner.owner())
            .activate(animation);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

pub(crate) fn refresh_animation_timeline(runtime: &PageScriptHost, animation: &Animation) {
    let changed = {
        let mut state = animation.borrow_mut();
        let timeline =
            state
                .timeline_document
                .map_or(moli_animation::TimelineState::None, |document| {
                    if runtime.document_is_fully_active(document) {
                        moli_animation::TimelineState::Active
                    } else {
                        moli_animation::TimelineState::Inactive
                    }
                });
        if timeline == state.playback.timeline() {
            return;
        }
        let _ = state.playback.command(
            moli_animation::AnimationCommand::SetTimeline(timeline),
            runtime.animation_time(),
        );
        state.service_owner
    };
    if let Some(owner) = changed {
        runtime
            .animation_transition_state()
            .document_mut(owner.owner())
            .activate(animation);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

fn advance_active_animations(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    now: Instant,
) -> AnimationUpdates {
    let active = runtime
        .animation_transition_state()
        .document(owner)
        .map(|document| {
            document
                .engine
                .active_instances()
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for animation in active {
        debug_assert!(
            animation
                .borrow()
                .service_owner
                .is_some_and(|target| target.owner() == owner)
        );
        refresh_animation_timeline(runtime, &animation);
    }
    let batch = runtime
        .animation_transition_state()
        .document_mut(owner)
        .engine
        .advance(now);
    if !batch.is_empty() {
        runtime.invalidate_animation_layout();
    }
    let mut updates = AnimationUpdates::default();
    for update in batch {
        let animation = update.animation;
        let (target, completed_transition) = {
            let state = animation.borrow();
            (
                state
                    .css_owner()
                    .or_else(|| state.target())
                    .unwrap_or_else(|| runtime.document_handle()),
                (state.kind == AnimationKind::CssTransition
                    && !state.playback.is_idle()
                    && state.playback.committed_phase() == AnimationPhase::After)
                    .then_some((state.css_owner(), state.playback.id())),
            )
        };
        if let Some((Some(target), id)) = completed_transition
            && let Some(css_owner) = animation_owner_for_node(runtime, target)
            && let Some(element) = runtime
                .animation_transition_state()
                .document_mut(css_owner)
                .elements
                .get_mut(&target)
        {
            // Record the end value before end callbacks can cause another
            // style change. The shared instance remains available to its wrapper.
            element.complete_transition(id);
        }
        updates.append(browser_animation_updates(
            &animation,
            target,
            update.events,
            now,
        ));
        let (target, id, release) = {
            let mut state = animation.borrow_mut();
            if state.playback.is_relevant(now) {
                continue;
            }
            let release = (!state.playback.is_pending()
                && !state.playback.needs_timeline_service(now))
            .then(|| {
                state
                    .playback
                    .notification(moli_animation::PlaybackNotificationKind::Release)
            });
            (state.registered_target.take(), state.playback.id(), release)
        };
        if let Some(target) = target {
            runtime
                .animation_transition_state()
                .remove_script_reference(target, id);
        }
        if let Some(notification) = release {
            updates.notifications.push((animation, notification));
        }
    }
    updates
}

pub(crate) fn dispatch_animation_timeline_tick(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    owner: WindowDocumentOwner,
) -> bool {
    let now = unsafe { &*runtime_ptr }.animation_time();
    let _sample = unsafe { &*runtime_ptr }
        .common
        .animation_clock
        .enter_script_time(now);
    let updates = advance_active_animations(unsafe { &*runtime_ptr }, owner, now);
    dispatch_lifecycle_events(scope, runtime_ptr, document, owner, updates)
}

fn scan_element_transitions(
    runtime: &PageScriptHost,
    style: &ComputedStyleRead<'_>,
    rendered: bool,
    handle: DomHandle,
    now: Instant,
    owner: WindowDocumentOwner,
    before_samples: &[EffectSample],
) -> AnimationUpdates {
    if !rendered {
        let mut document = runtime.animation_transition_state().document_mut(owner);
        document.before_styles.remove(&handle);
        let Some(state) = document.elements.get_mut(&handle) else {
            return AnimationUpdates::default();
        };
        state.completed_transitions.clear();
        let mut updates = AnimationUpdates::default();
        for transition in state.running_transitions.drain(..) {
            updates.append(cancel_css_animation(&transition.animation, handle, now));
        }
        return updates;
    }
    let current_style = style.style_snapshot();
    let (before_style, has_transitions) = {
        let mut document = runtime.animation_transition_state().document_mut(owner);
        let before_style = match current_style {
            Some(style) => document.before_styles.insert(handle, style.clone()),
            None => document.before_styles.remove(&handle),
        };
        let has_transitions = document.elements.get(&handle).is_some_and(|state| {
            !state.running_transitions.is_empty() || !state.completed_transitions.is_empty()
        });
        (before_style, has_transitions)
    };
    let Some(canonical) = current_style else {
        return AnimationUpdates::default();
    };
    // A layout pass may be holding its geometry state while it reads styles.
    // Transition reconciliation only needs the canonical cascade.
    let values = canonical.computed_values();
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
    let before_style = before_style.map(|before| {
        let (parent, device) =
            transition_parent_sample(runtime, handle, owner, now, TransitionStyle::Before);
        style.project_animation_samples_from(
            &before.computed_values(),
            before_samples,
            AnimationStyleContext {
                parent: parent.as_ref(),
                device: device.as_ref(),
            },
        )
    });
    let (parent, device) =
        transition_parent_sample(runtime, handle, owner, now, TransitionStyle::After);
    let current_style = style.project_animation_samples_from(
        &canonical.computed_values(),
        before_samples,
        AnimationStyleContext {
            parent: parent.as_ref(),
            device: device.as_ref(),
        },
    );
    let current_values = current_style.computed_values();
    // Finish style reads before borrowing state; even a lazy fallback may make
    // another ordinary style observation and establish its initial baseline.
    let declarations = crate::style_engine::transition_declarations(&values);
    // Style dependency projection can observe ancestors in this Document.
    // Keep no mutable Document borrow while calculating interrupted effects.
    let (mut running, mut completed) = {
        let mut document = runtime.animation_transition_state().document_mut(owner);
        let state = document.element_mut(handle);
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
            updates.append(cancel_css_animation(&transition.animation, handle, now));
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
                    .and_then(|sample| sample_transition_value(style, id, sample))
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
            updates.append(cancel_css_animation(&old.animation, handle, now));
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
    let mut document = runtime.animation_transition_state().document_mut(owner);
    let state = document.element_mut(handle);
    state.running_transitions = running;
    state.completed_transitions = completed;
    updates
}

fn dispatch_lifecycle_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    owner: WindowDocumentOwner,
    updates: AnimationUpdates,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    queue_animation_updates(runtime, owner, updates);
    let notifications = {
        let mut document = runtime.animation_transition_state().document_mut(owner);
        document.collecting_events = true;
        std::mem::take(&mut document.pending_updates.notifications)
    };
    let published = !notifications.is_empty();
    for (animation, notification) in notifications {
        if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
            break;
        }
        crate::context_bootstrap::publish_animation_playback(
            scope,
            unsafe { &*runtime_ptr },
            &animation,
            notification,
        );
    }
    if published && lifecycle_owner_is_current(scope, runtime_ptr, owner) {
        crate::script_execution::perform_animation_microtask_checkpoint(scope);
    }
    // Promise reactions can enqueue playback events for this rendering
    // opportunity. Dispatch owns only the batch after that checkpoint.
    let runtime = unsafe { &*runtime_ptr };
    let mut events = runtime
        .animation_transition_state()
        .finish_collecting_events(owner);
    if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
        return false;
    }
    events.sort_by(|a, b| {
        a.scheduled_time
            .cmp(&b.scheduled_time)
            .then_with(|| a.order.compare(b.order, runtime.dom_host()))
    });
    let mut dispatched = false;
    for QueuedAnimationEvent {
        target: handle,
        payload: event,
        ..
    } in events
    {
        if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
            break;
        }
        if !matches!(&event, CssLifecycleEvent::Playback(..))
            && unsafe { &*runtime_ptr }
                .dom_host()
                .owner_document_handle(handle)
                != Some(document_handle)
        {
            continue;
        }
        if let CssLifecycleEvent::Playback(playback) = &event {
            crate::context_bootstrap::dispatch_animation_playback(scope, playback);
            continue;
        }
        let target =
            crate::host::event_target_value(scope, runtime_ptr, EventTargetHandle::Node(handle))
                .unwrap_or_else(|_| v8::undefined(scope).into());
        let event = match event {
            CssLifecycleEvent::Playback(..) => unreachable!("playback notifications handled above"),
            CssLifecycleEvent::Animation(kind, name, elapsed) => {
                crate::host::create_animation_event(
                    scope, kind, &name, elapsed, target, true, false,
                )
            }
            CssLifecycleEvent::Transition(kind, property, elapsed) => {
                crate::host::create_transition_event(
                    scope, kind, &property, elapsed, target, true, false,
                )
            }
        };
        if let Ok(event) = event {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
            dispatched = true;
        }
    }
    dispatched
}
