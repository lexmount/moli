//! Native SVG timing events use the Document rendering source. Timer wakes do
//! not dispatch script, and every event revalidates the exact Document owner.

use std::collections::{HashMap, VecDeque};

use moli_svg::{
    SvgAnimationEvent, SvgAnimationEventKind, SvgAnimationEvents, SvgAnimationInterval,
};

use super::super::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentTaskTarget,
    rendering_updates::PendingRenderingUpdatePayload, svg_load::is_outermost_svg,
};
use super::{SvgEventInstance, conditional};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    dom::native::{DomHost, DomMutationEffects},
    native_bridge::document::SVG_NS,
    page_task_queue::RendererPageRenderingUpdateTaskKind,
};

#[derive(Default)]
pub(super) struct SvgEventState {
    positions: HashMap<DomHandle, EventPosition>,
    roots: HashMap<DomHandle, SvgDocumentRoots>,
    pending: HashMap<DomHandle, VecDeque<Vec<EventStream>>>,
    pub(super) repeat_conditions:
        HashMap<DomHandle, HashMap<DomHandle, Vec<(u32, SvgEventInstance)>>>,
}

struct SvgDocumentRoots {
    version: u64,
    animation: Vec<DomHandle>,
    load: Vec<DomHandle>,
}

impl SvgEventState {
    pub(super) fn clear_animation_position(&mut self, root: DomHandle, animation: DomHandle) {
        if self
            .positions
            .get(&animation)
            .is_some_and(|position| position.root == root)
        {
            self.positions.remove(&animation);
        }
    }
}

#[derive(Clone, Copy)]
struct EventPosition {
    document: DomHandle,
    root: DomHandle,
    time: f64,
    active: Option<SvgAnimationInterval>,
    syncbase: bool,
}

struct EventStream {
    animation: DomHandle,
    iterator: EventIterator,
    next: Option<SvgAnimationEvent>,
}

enum EventIterator {
    Natural(SvgAnimationEvents),
    Transition(std::vec::IntoIter<SvgAnimationEvent>),
}

impl EventStream {
    fn transition(
        animation: DomHandle,
        before: Option<SvgAnimationInterval>,
        after: Option<SvgAnimationInterval>,
        time: f64,
    ) -> Option<Self> {
        let events = SvgAnimationEvent::active_transition(before, after, time).collect::<Vec<_>>();
        (!events.is_empty()).then_some(Self {
            animation,
            iterator: EventIterator::Transition(events.into_iter()),
            next: None,
        })
    }

    fn peek(&mut self) -> Option<SvgAnimationEvent> {
        if self.next.is_none() {
            self.next = match &mut self.iterator {
                EventIterator::Natural(events) => events.next(),
                EventIterator::Transition(events) => events.next(),
            };
        }
        self.next
    }

    fn next_non_repeat_time(&self) -> Option<f64> {
        if let Some(event) = self.next
            && !matches!(event.kind, SvgAnimationEventKind::Repeat(_))
        {
            return Some(event.time);
        }
        match &self.iterator {
            EventIterator::Natural(events) => events.next_non_repeat_time(),
            EventIterator::Transition(events) => events.as_slice().first().map(|event| event.time),
        }
    }

    fn next_time_for_repeat(&self, ordinal: u32) -> Option<f64> {
        match &self.iterator {
            EventIterator::Natural(events) => events.next_time_for_repeat(ordinal),
            EventIterator::Transition(_) => None,
        }
    }

    fn skip_unobserved_repeats_before(&mut self, time: f64) {
        self.next = None;
        if let EventIterator::Natural(events) = &mut self.iterator {
            events.skip_repeats_before(time);
        }
    }
}

impl PageScriptHost {
    pub(crate) fn svg_animation_mutation_documents(
        dom: &DomHost,
        effects: &DomMutationEffects,
        watches_references: impl Fn(DomHandle) -> bool,
    ) -> Vec<DomHandle> {
        fn affects_animation(dom: &DomHost, root: DomHandle, watch_ids: bool) -> bool {
            let mut nodes = vec![root];
            while let Some(handle) = nodes.pop() {
                if super::is_animation_element(dom, handle)
                    || (watch_ids
                        && dom
                            .element(handle)
                            .is_some_and(|element| element.id().is_some()))
                {
                    return true;
                }
                nodes.extend(dom.child_handles(handle));
                nodes.extend(dom.shadow_root_handle(handle));
            }
            false
        }
        let mut documents = Vec::new();
        let attributes = effects
            .style()
            .attribute_mutations()
            .iter()
            .filter_map(|mutation| {
                let name = mutation.local_name();
                if !matches!(
                    name,
                    "begin"
                        | "end"
                        | "dur"
                        | "href"
                        | "id"
                        | "repeatCount"
                        | "repeatDur"
                        | "restart"
                        | "requiredExtensions"
                        | "systemLanguage"
                ) {
                    return None;
                }
                let target = mutation.target();
                let document = dom.owner_document_handle(target)?;
                if !dom.is_connected_to_document(target) {
                    return None;
                }
                if matches!(name, "systemLanguage" | "requiredExtensions") {
                    if mutation.namespace().is_some()
                        || !conditional::supports_conditional_processing(dom, target)
                    {
                        return None;
                    }
                    let affected = dom
                        .parent_node(target)
                        .filter(|&parent| conditional::is_switch(dom, parent))
                        .unwrap_or(target);
                    return affects_animation(dom, affected, false).then_some(document);
                }
                let animate = super::is_animation_element(dom, target);
                let timing = match mutation.namespace() {
                    None => animate,
                    Some("http://www.w3.org/1999/xlink") => animate && name == "href",
                    _ => false,
                };
                let reference =
                    name == "id" && mutation.namespace().is_none() && watches_references(document);
                (timing || reference).then_some(document)
            });
        let child_lists = effects
            .style()
            .child_list_mutations()
            .iter()
            .filter_map(|mutation| {
                let target = mutation.target();
                let document = dom.owner_document_handle(target)?;
                let watch_ids = watches_references(document);
                (dom.is_connected_to_document(target)
                    && ((conditional::is_switch(dom, target)
                        && affects_animation(dom, target, false))
                        || mutation
                            .added_nodes()
                            .iter()
                            .chain(mutation.removed_nodes())
                            .any(|&node| affects_animation(dom, node, watch_ids))))
                .then_some(document)
            });
        for document in attributes.chain(child_lists) {
            if !documents.contains(&document) {
                documents.push(document);
            }
        }
        documents
    }

    pub(super) fn svg_document_roots(&self, document: DomHandle) -> Vec<DomHandle> {
        self.cache_svg_document_roots(document);
        self.svg_smil.borrow().events.roots[&document]
            .animation
            .clone()
    }

    pub(crate) fn svg_document_load_roots(&self, document: DomHandle) -> Vec<DomHandle> {
        self.cache_svg_document_roots(document);
        self.svg_smil.borrow().events.roots[&document].load.clone()
    }

    fn cache_svg_document_roots(&self, document: DomHandle) {
        let version = self.dom_host().dom_version();
        if self
            .svg_smil
            .borrow()
            .events
            .roots
            .get(&document)
            .is_some_and(|roots| roots.version == version)
        {
            return;
        }
        let mut roots = SvgDocumentRoots {
            version,
            animation: Vec::new(),
            load: Vec::new(),
        };
        let dom = self.dom_host();
        let mut nodes = vec![document];
        while let Some(handle) = nodes.pop() {
            if dom.node(handle).is_some_and(|node| {
                node.namespace() == Some(SVG_NS) && node.local_name() == Some("svg")
            }) {
                if self.svg_animation_fragment(handle) == Some(handle) {
                    roots.animation.push(handle);
                }
                if is_outermost_svg(dom, handle) {
                    roots.load.push(handle);
                }
            }
            nodes.extend(dom.child_handles_reversed(handle));
            nodes.extend(dom.shadow_root_handle(handle));
        }
        self.svg_smil
            .borrow_mut()
            .events
            .roots
            .insert(document, roots);
    }

    fn svg_fragment_animations(&self, root: DomHandle) -> Vec<DomHandle> {
        self.ensure_svg_fragment_effects(root);
        self.svg_smil
            .borrow()
            .effects
            .get(&root)
            .map(|effects| effects.animations.iter().copied().collect())
            .unwrap_or_default()
    }

    pub(super) fn initialize_svg_animation_event_positions(&self, root: DomHandle) {
        let Some(document) = self.dom_host().owner_document_handle(root) else {
            return;
        };
        let animations = self.svg_fragment_animations(root);
        let initial_time = self.with_svg_clock(root, |clock, _| clock.initial_time());
        self.resolve_svg_syncbase(root, initial_time);
        let mut streams = Vec::new();
        let mut state = self.svg_smil.borrow_mut();
        for animation in animations {
            let syncbase = state.has_syncbase_condition(root, animation);
            let active = if initial_time > 0.0 {
                let timing = self.svg_animation_timing(animation);
                let instances = state.instance_times(root, animation);
                timing.active_interval(&instances, initial_time)
            } else {
                None
            };
            state.events.positions.insert(
                animation,
                EventPosition {
                    document,
                    root,
                    time: if initial_time == 0.0 {
                        -1.0
                    } else {
                        initial_time
                    },
                    active,
                    syncbase,
                },
            );
            streams.extend(EventStream::transition(
                animation,
                None,
                active,
                initial_time,
            ));
        }
        drop(state);
        self.push_svg_event_batch(root, streams);
    }

    pub(crate) fn queue_svg_animation_document_update(&mut self, document: DomHandle) {
        self.retire_disconnected_svg_animations(document);
        let Some(endpoint) = self.window_endpoint_for_document(document) else {
            return;
        };
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(endpoint.dispatch_scope())
        else {
            return;
        };
        let mut has_animation = false;
        for root in self.svg_document_roots(document) {
            let was_started = self
                .svg_smil
                .borrow()
                .clocks
                .get(&root)
                .is_some_and(|clock| clock.has_started());
            let started = self
                .with_svg_clock(root, |clock, now| {
                    let started = clock.has_started();
                    (started, clock.current_time(now))
                })
                .0;
            if started {
                if !was_started {
                    self.initialize_svg_animation_event_positions(root);
                }
                let animations = self.svg_fragment_animations(root);
                has_animation |= !animations.is_empty();
            }
        }
        if !has_animation
            && !self
                .svg_smil
                .borrow()
                .events
                .pending
                .contains_key(&document)
        {
            return;
        }
        self.queue_rendering_update(
            crate::page_task_queue::RenderingUpdateTarget::Generation(target),
            RendererPageRenderingUpdateTaskKind::SvgAnimationEvents,
            PendingRenderingUpdatePayload::SvgAnimationEvents(document),
        );
    }

    fn push_svg_event_batch(&self, root: DomHandle, streams: Vec<EventStream>) {
        if streams.is_empty() {
            return;
        }
        if let Some(document) = self.dom_host().owner_document_handle(root) {
            self.svg_smil
                .borrow_mut()
                .events
                .pending
                .entry(document)
                .or_default()
                .push_back(streams);
        }
    }

    pub(super) fn prepare_svg_fragment_events(&self, root: DomHandle) {
        self.prepare_svg_fragment_events_at(root, self.svg_presentation_time(root));
    }

    pub(super) fn prepare_svg_fragment_events_at(&self, root: DomHandle, time: f64) {
        let Some(document) = self.dom_host().owner_document_handle(root) else {
            return;
        };
        if !self.with_svg_clock(root, |clock, _| clock.has_started()) {
            return;
        }
        let animations = self.svg_fragment_animations(root);
        self.resolve_svg_syncbase(root, time);
        let mut streams = Vec::new();
        for animation in animations {
            let timing = self.svg_animation_timing(animation);
            let mut state = self.svg_smil.borrow_mut();
            let previous = state
                .events
                .positions
                .get(&animation)
                .copied()
                .filter(|position| position.root == root && position.document == document);
            let instances = state.instance_times(root, animation);
            let active = timing.active_interval(&instances, time);
            let syncbase = state.has_syncbase_condition(root, animation);
            if let Some(previous) = previous {
                // A new binding can resolve an interval whose begin is already
                // behind the last sample, for example after an ID replacement.
                if previous.time >= 0.0 && (previous.syncbase || syncbase) {
                    let resolved = timing.active_interval(&instances, previous.time);
                    streams.extend(EventStream::transition(
                        animation,
                        previous.active,
                        resolved,
                        previous.time,
                    ));
                }
                let mut stream = EventStream {
                    animation,
                    iterator: EventIterator::Natural(timing.events_between(
                        &instances,
                        previous.time,
                        time,
                    )),
                    next: None,
                };
                if stream.peek().is_some() {
                    streams.push(stream);
                }
            } else {
                streams.extend(EventStream::transition(animation, None, active, time));
            }
            state.events.positions.insert(
                animation,
                EventPosition {
                    document,
                    root,
                    time,
                    active,
                    syncbase,
                },
            );
        }
        self.push_svg_event_batch(root, streams);
    }

    pub(super) fn prepare_svg_seek_events(&self, root: DomHandle, before: f64, after: f64) {
        let Some(document) = self.dom_host().owner_document_handle(root) else {
            return;
        };
        if !self.with_svg_clock(root, |clock, _| clock.has_started()) {
            return;
        }
        self.resolve_svg_syncbase(root, before.max(after));
        let mut streams = Vec::new();
        for animation in self.svg_fragment_animations(root) {
            let timing = self.svg_animation_timing(animation);
            let mut state = self.svg_smil.borrow_mut();
            let instances = state.instance_times(root, animation);
            let active = timing.active_interval(&instances, after);
            let syncbase = state.has_syncbase_condition(root, animation);
            streams.extend(EventStream::transition(
                animation,
                timing.active_interval(&instances, before),
                active,
                after,
            ));
            state.events.positions.insert(
                animation,
                EventPosition {
                    document,
                    root,
                    time: after,
                    active,
                    syncbase,
                },
            );
        }
        self.push_svg_event_batch(root, streams);
    }

    pub(super) fn prepare_svg_instance_events(
        &self,
        root: DomHandle,
        animation: DomHandle,
        before: Option<SvgAnimationInterval>,
        after: Option<SvgAnimationInterval>,
        time: f64,
    ) {
        if !self.with_svg_clock(root, |clock, _| clock.has_started()) {
            return;
        }
        if let Some(position) = self
            .svg_smil
            .borrow_mut()
            .events
            .positions
            .get_mut(&animation)
        {
            position.active = after;
        }
        self.push_svg_event_batch(
            root,
            EventStream::transition(animation, before, after, time)
                .into_iter()
                .collect(),
        );
    }

    fn has_svg_repeat_listener(&self, animation: DomHandle) -> bool {
        let path = self.build_propagation_path(EventTargetHandle::Node(animation), false);
        let window = match self.owner_dispatch_scope_for_node(animation) {
            Some(OwnerDispatchScope::Top) => EventTargetHandle::Window,
            Some(OwnerDispatchScope::Child(handle)) => {
                let Some(target) = self.current_child_window_event_target(handle) else {
                    return false;
                };
                EventTargetHandle::ChildWindow(target)
            }
            Some(OwnerDispatchScope::LightweightPopup(id)) => {
                let Some(target) = self.current_popup_window_event_target(id) else {
                    return false;
                };
                EventTargetHandle::PopupWindow(target)
            }
            None => return false,
        };
        path.into_iter()
            .map(|target| {
                if target == EventTargetHandle::Window {
                    window
                } else {
                    target
                }
            })
            .any(|target| match target {
                EventTargetHandle::ChildWindow(target) => {
                    self.child_window_has_event_listener(target, "repeatEvent")
                }
                _ => self.has_event_listener(target, "repeatEvent"),
            })
    }

    fn take_svg_event(&self, document: DomHandle) -> Option<(DomHandle, SvgAnimationEvent)> {
        let mut state = self.svg_smil.borrow_mut();
        let SvgEventState {
            pending,
            repeat_conditions,
            ..
        } = &mut state.events;
        let batches = pending.get_mut(&document)?;
        let repeat_conditions = repeat_conditions.get(&document);
        loop {
            let Some(streams) = batches.front_mut() else {
                pending.remove(&document);
                return None;
            };
            let index = streams
                .iter_mut()
                .enumerate()
                .filter_map(|(index, stream)| stream.peek().map(|event| (index, event)))
                .min_by(|(a, first), (b, second)| {
                    first
                        .time
                        .total_cmp(&second.time)
                        .then(first.kind.order().cmp(&second.kind.order()))
                        .then(a.cmp(b))
                })
                .map(|(index, _)| index);
            let Some(index) = index else {
                batches.pop_front();
                continue;
            };
            let event = streams[index].next.expect("selected event");
            let animation = streams[index].animation;
            let dependents = repeat_conditions.and_then(|sources| sources.get(&animation));
            if let SvgAnimationEventKind::Repeat(repetition) = event.kind
                && !self.has_svg_repeat_listener(animation)
                && !dependents.is_some_and(|conditions| {
                    conditions
                        .iter()
                        .any(|(ordinal, _)| f64::from(*ordinal) == repetition)
                })
            {
                // Begin/end handlers can add a repeat listener. Do not skip
                // beyond another stream's next opportunity to run author code.
                let until =
                    streams
                        .iter()
                        .filter_map(EventStream::next_non_repeat_time)
                        .chain(dependents.into_iter().flatten().filter_map(|(ordinal, _)| {
                            streams[index].next_time_for_repeat(*ordinal)
                        }))
                        .min_by(f64::total_cmp)
                        .unwrap_or(f64::INFINITY);
                streams[index].skip_unobserved_repeats_before(until);
                continue;
            }
            let stream = &mut streams[index];
            stream.next = None;
            return Some((stream.animation, event));
        }
    }

    fn svg_document_has_future_events(&self, document: DomHandle) -> bool {
        if self
            .svg_smil
            .borrow()
            .events
            .pending
            .contains_key(&document)
        {
            return true;
        }
        for root in self.svg_document_roots(document) {
            let current_time = self.svg_presentation_time(root);
            self.resolve_svg_syncbase(root, current_time);
            let through = if self.svg_animations_paused(root) {
                current_time
            } else {
                f64::INFINITY
            };
            for animation in self.svg_fragment_animations(root) {
                let timing = self.svg_animation_timing(animation);
                let state = self.svg_smil.borrow();
                // Callbacks and microtasks can cross a boundary after the
                // rendering source sampled it. Such a boundary still needs a
                // wake, even when it is now in the presentation clock's past.
                let time = state
                    .events
                    .positions
                    .get(&animation)
                    .filter(|position| position.root == root && position.document == document)
                    .map_or(current_time, |position| position.time);
                let instances = state.instance_times(root, animation);
                if timing
                    .events_between(&instances, time, through)
                    .next()
                    .is_some()
                {
                    return true;
                }
            }
        }
        false
    }

    pub(in crate::native_bridge::context_host) fn dispatch_authorized_svg_animation_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        expected_document: DomHandle,
    ) -> bool {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            self.discard_svg_document_events(expected_document);
            return false;
        };
        if resolved.document_handle != expected_document {
            self.discard_svg_document_events(expected_document);
            return false;
        }
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous = target.dispatch_scope().enter(scope);
        let mut invoked = false;
        if crate::v8_execution_watchdog::V8ExecutionWatchdog::with_budget(
            scope,
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::SvgAnimationEvents,
            |scope| {
                for root in self.svg_document_roots(expected_document) {
                    self.prepare_svg_fragment_events(root);
                }
                // Yield through the existing rendering source instead of monopolizing
                // a script turn when a long clock jump has many observed repetitions.
                for _ in 0..256 {
                    if moli_v8_util::js::is_stopping(scope) {
                        break;
                    }
                    if !self.window_document_owner_is_current_for_dispatch_scope(
                        target.owner(),
                        target.dispatch_scope(),
                    ) {
                        self.discard_svg_document_events(expected_document);
                        break;
                    }
                    let Some((animation, event)) = self.take_svg_event(expected_document) else {
                        break;
                    };
                    // Already queued boundaries keep their target after removal. The
                    // removal step terminates its interval and stops future sampling;
                    // its begin/end tasks still belong to this exact Document.
                    if self.dom_host().owner_document_handle(animation) != Some(expected_document) {
                        continue;
                    }
                    if let SvgAnimationEventKind::Repeat(repetition) = event.kind
                        && self.dom_host().is_connected_to_document(animation)
                    {
                        let instances = self
                            .svg_smil
                            .borrow()
                            .events
                            .repeat_conditions
                            .get(&expected_document)
                            .and_then(|sources| sources.get(&animation))
                            .into_iter()
                            .flatten()
                            .filter(|(ordinal, _)| f64::from(*ordinal) == repetition)
                            .map(|(_, instance)| *instance)
                            .collect::<Vec<_>>();
                        // A qualified repeat is a timing dependency, independent
                        // of how the DOM repeatEvent propagates.
                        for instance in instances {
                            self.trigger_svg_event_instance_at(instance, Some(event.time));
                        }
                    }
                    let Some(event) =
                        crate::context_bootstrap::construct_svg_time_event(scope, event.kind)
                    else {
                        continue;
                    };
                    let _ = self.dispatch_public_event_best_effort(
                        scope,
                        host_ptr,
                        EventTargetHandle::Node(animation),
                        event,
                        "SVG timing event",
                    );
                    invoked = true;
                }
            },
        )
        .is_err()
        {
            tracing::warn!("SVG timing events exceeded their execution deadline");
        }
        if self.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) && self.svg_document_has_future_events(expected_document)
        {
            self.queue_rendering_events(
                target,
                &[super::super::rendering_events::RenderingEvent::SvgAnimationEvents],
            );
        }
        target.dispatch_scope().restore(scope, previous);
        invoked
    }

    pub(in crate::native_bridge::context_host) fn discard_svg_document_events(
        &mut self,
        document: DomHandle,
    ) {
        let mut state = self.svg_smil.borrow_mut();
        state.events.pending.remove(&document);
        state.events.roots.remove(&document);
        state
            .events
            .positions
            .retain(|_, position| position.document != document);
        if self.window_endpoint_for_document(document).is_none() {
            state.events.repeat_conditions.remove(&document);
            drop(state);
            self.replace_svg_eventbase_listeners(document, Vec::new(), false);
        }
    }

    fn retire_disconnected_svg_animations(&self, document: DomHandle) {
        let current = |animation, root| {
            self.dom_host().is_connected_to_document(animation)
                && self.dom_host().owner_document_handle(animation) == Some(document)
                && self.svg_animation_fragment(animation) == Some(root)
        };
        let retired: Vec<_> = self
            .svg_smil
            .borrow()
            .events
            .positions
            .iter()
            .filter(|&(&animation, position)| {
                position.document == document && !current(animation, position.root)
            })
            .map(|(&animation, position)| (animation, *position))
            .collect();
        for (animation, position) in retired {
            let time = self.svg_presentation_time(position.root);
            let timing = self.svg_animation_timing(animation);
            let mut state = self.svg_smil.borrow_mut();
            let instances = state.instance_times(position.root, animation);
            state.events.positions.remove(&animation);
            let mut natural = EventStream {
                animation,
                iterator: EventIterator::Natural(timing.events_between(
                    &instances,
                    position.time,
                    time,
                )),
                next: None,
            };
            let active = timing.active_interval(&instances, time);
            let end = SvgAnimationEvent::active_transition(active, None, time).collect::<Vec<_>>();
            let batches = state.events.pending.entry(document).or_default();
            if natural.peek().is_some() {
                batches.push_back(vec![natural]);
            }
            if !end.is_empty() {
                batches.push_back(vec![EventStream {
                    animation,
                    iterator: EventIterator::Transition(end.into_iter()),
                    next: None,
                }]);
            }
            if batches.is_empty() {
                state.events.pending.remove(&document);
            }
        }
    }
}
