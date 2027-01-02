use super::*;
use moli_webapi::touch::TouchEventLists;

/// Freeze each contact's target for each tree on the path before any listener
/// can move nodes. A second contact may be in a different shadow tree even
/// when the event itself travels entirely through the light tree.
fn touch_lists_for_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: *mut PageScriptHost,
    state: EventState<'s>,
    targets: &[EventTargetHandle],
) -> Result<Vec<TouchEventLists<'s>>, String> {
    if !unsafe { &*host }.dom_host().has_shadow_roots()
        || !moli_webapi::events::state::event_trusted(scope, state.event)
    {
        return Ok(Vec::new());
    }
    let Some(original) = TouchEventLists::read(scope, state.backing()) else {
        return Ok(Vec::new());
    };
    let mut trees = Vec::new();
    let mut path = Vec::with_capacity(targets.len());
    for &current in targets {
        let root = match current {
            EventTargetHandle::Node(node) => {
                unsafe { &*host }.dom_host().containing_shadow_root(node)
            }
            _ => None,
        };
        if let Some(&(_, lists)) = trees.iter().find(|(key, _)| *key == root) {
            path.push(lists);
            continue;
        }
        let lists = original
            .retarget(scope, |scope, object| {
                let (runtime, handle) =
                    crate::native_bridge::node_runtime_and_handle_from_object(scope, object)
                        .ok()?;
                if runtime != host {
                    return Some(object);
                }
                let target = EventTargetHandle::Node(handle);
                let adjusted = retarget_event_target(host, target, current);
                if adjusted == target {
                    Some(object)
                } else {
                    event_target_object(scope, host, adjusted).ok()
                }
            })
            .ok_or_else(|| "failed to retarget native touch lists".to_owned())?;
        trees.push((root, lists));
        path.push(lists);
    }
    if trees.iter().all(|&(_, lists)| lists == original) {
        path.clear();
    }
    Ok(path)
}

fn has_blocking_scroll_listener(
    host: &PageScriptHost,
    path: &[EventTargetHandle],
    event_type: &str,
) -> bool {
    path.iter().copied().any(|target| {
        let blocks = |name: &str| {
            host.events
                .entries(target, name)
                .iter()
                .any(|entry| !entry.passive)
        };
        // Handler attributes on prebuilt documents are imported lazily.
        blocks(event_type)
            || (event_type == "wheel" && blocks("mousewheel"))
            || (!host.events.contains_target(target)
                && host
                    .event_handler_content_attribute_node(target, event_type)
                    .is_some())
    })
}

impl EventPath<'_> {
    pub(crate) fn dispatch<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        host: *mut PageScriptHost,
        state: EventState<'s>,
        event_type: Option<&EventType>,
    ) -> Result<PublicEventDispatchResult, String> {
        let node_dispatch = matches!(self.dispatch_target, EventTargetHandle::Node(_));
        let result = self.dispatch_inner(scope, host, state, event_type);
        // InputEvent live ranges end with Node dispatch, including error exits.
        // Direct Window and ordinary EventTarget dispatch retain them.
        if node_dispatch {
            crate::context_bootstrap::clear_input_event_target_ranges(scope, state.event);
        }
        result
    }

    fn dispatch_inner<'s>(
        mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host: *mut PageScriptHost,
        state: EventState<'s>,
        event_type: Option<&EventType>,
    ) -> Result<PublicEventDispatchResult, String> {
        unsafe { &*host }.debug_assert_not_in_structural_mutation("public event dispatch");
        let mut listeners = ListenerDispatch::new(scope, host);
        if let EventTargetHandle::Node(node) = self.dispatch_target
            && unsafe { &*host }
                .document_execution_context_for_node(node)
                .is_none()
        {
            // HTML still fires a synchronous beforetoggle when hiding a
            // showing popover after its document lost its browsing context.
            listeners.retained_document = event_type
                .filter(|name| name.is_type("beforetoggle") && state.trusted(scope))
                .and_then(|_| unsafe { &*host }.hiding_popover_document(node));
            if listeners.retained_document.is_none() {
                return Ok(PublicEventDispatchResult {
                    canceled_before_dispatch: true,
                    default_prevented: state.boolean(scope, "defaultPrevented"),
                });
            }
        }
        let target_object = event_target_object(scope, host, self.dispatch_target)?;
        let event_type = event_type.ok_or_else(|| {
            "Failed to execute 'dispatchEvent': event type is required.".to_owned()
        })?;
        // A trusted mouse press or click can still target a descendant of a
        // disabled control. Stop before the control in both phases and expose
        // the same path to composedPath(), even if a listener re-enables it.
        if matches!(
            event_type.as_str(),
            Some("mousedown" | "mouseup" | "click" | "dblclick")
        ) && state.trusted(scope)
            && crate::context_bootstrap::event_is_mouse_event(scope, state.event)
            && let Some(index) = self.targets.iter().position(|target| {
                matches!(*target, EventTargetHandle::Node(node)
                    if element::disabled_control_blocks_click(unsafe { &*host }, node))
            })
        {
            self.targets = &self.targets[..index];
            // The cached first listener can be outside the shortened path.
            self.light_tree = None;
        }
        normalize_public_event_record(scope, state, target_object.into(), event_type);
        // A listener may adopt the target before the keyboard default action.
        let keyboard_document = if event_type.is_type("keydown") {
            self.dispatch_document(unsafe { &*host })
        } else {
            None
        };
        let bubbles = state.boolean(scope, "bubbles");
        let related = event_related_target_handle(scope, host, state);
        let source = event_source_target_handle(scope, host, state);
        let filtered;
        let targets = if let Some(related) = related {
            filtered = propagation_path_for_related_target(
                host,
                self.original_target,
                related,
                self.targets,
            );
            filtered.as_slice()
        } else {
            self.targets
        };
        // Only clear the flag. Later wheel events in a nonblocking gesture can
        // already be uncancelable, and script-dispatched events keep their init.
        if let Some(name @ ("wheel" | "touchstart" | "touchmove")) = event_type.as_str()
            && moli_webapi::events::state::event_trusted(scope, state.event)
            && state.boolean(scope, "cancelable")
            && !has_blocking_scroll_listener(unsafe { &*host }, targets, name)
        {
            define_event_property(
                scope,
                state.backing(),
                "cancelable",
                v8::Boolean::new(scope, false).into(),
            );
        }
        let projection = if let Some(start) = self.light_tree
            && related.is_none()
            && source.is_none()
        {
            state.set_target(scope, target_object.into());
            Projection::Light {
                start,
                snapshot: SmallVec::new(),
            }
        } else {
            Projection::retargeted(
                scope,
                host,
                state,
                targets,
                self.original_target,
                related,
                source,
            )
        };
        let touches = match event_type.as_str() {
            Some("touchstart" | "touchmove" | "touchend" | "touchcancel") => {
                touch_lists_for_path(scope, host, state, targets)?
            }
            _ => Vec::new(),
        };
        let mut propagation = Propagation {
            listeners,
            state,
            event_type,
            legacy: trusted_legacy_event_type(scope, state.event, event_type),
            targets,
            dispatch_target: self.dispatch_target,
            original_target: self.original_target,
            target_object,
            projection,
            touches,
        };
        // A later target can fail to project. Clear transient state on every exit.
        let result = propagation.dispatch_and_apply_defaults(scope, bubbles, keyboard_document);
        state.finish(scope);
        result?;
        Ok(PublicEventDispatchResult {
            default_prevented: state.boolean(scope, "defaultPrevented"),
            canceled_before_dispatch: false,
        })
    }

    fn dispatch_document(&self, host: &PageScriptHost) -> Option<DomHandle> {
        match self.dispatch_target {
            EventTargetHandle::Node(handle) => host.dom_host().owner_document_handle(handle),
            EventTargetHandle::Window => Some(host.document_handle()),
            EventTargetHandle::PopupWindow(owner) => {
                host.lightweight_popup_document_handle(owner.document_owner.popup_id())
            }
            EventTargetHandle::ChildWindow(window) => {
                host.child_browsing_context_document_handle(window.child_handle())
            }
        }
    }
}

/// Keep the original wrappers in a single tree scope. Shadow boundaries,
/// target overrides and reference events need per-invocation retargeting.
enum Projection<'s> {
    Light {
        start: DispatchStart,
        snapshot: SmallVec<[v8::Local<'s, v8::Value>; 16]>,
    },
    Retargeted {
        related: Option<EventTargetHandle>,
        source: Option<EventTargetHandle>,
        shadow_targets: Vec<EventTargetHandle>,
        path_installed: bool,
        path_window: Option<v8::Local<'s, v8::Value>>,
        final_target: Option<EventTargetHandle>,
        final_related: Option<Option<EventTargetHandle>>,
        final_source: Option<EventTargetHandle>,
    },
}

impl<'s> Projection<'s> {
    fn retargeted(
        scope: &mut v8::PinScope<'s, '_>,
        host: *mut PageScriptHost,
        state: EventState<'s>,
        targets: &[EventTargetHandle],
        original: EventTargetHandle,
        related: Option<EventTargetHandle>,
        source: Option<EventTargetHandle>,
    ) -> Self {
        // Freeze shadow membership and final targets before script can move nodes.
        let final_value = |target| post_dispatch_retargeted_target(host, target, targets);
        let final_target = final_value(original);
        // Clearing a shadow-scoped target also clears non-Node relatedTargets.
        let final_related = if final_target.is_none()
            && state
                .get(scope, "relatedTarget")
                .is_some_and(|value| value.is_object())
        {
            Some(None)
        } else {
            related.map(final_value)
        };
        let shadow_targets = targets
            .iter()
            .copied()
            .filter(|&target| invocation_target_is_in_shadow_tree(host, target))
            .collect();
        Self::Retargeted {
            related,
            source,
            shadow_targets,
            path_installed: false,
            path_window: None,
            final_target,
            final_related,
            final_source: source.and_then(final_value),
        }
    }
}

struct Propagation<'a, 's> {
    listeners: ListenerDispatch,
    state: EventState<'s>,
    event_type: &'a EventType,
    legacy: Option<&'static str>,
    targets: &'a [EventTargetHandle],
    dispatch_target: EventTargetHandle,
    original_target: EventTargetHandle,
    target_object: v8::Local<'s, v8::Object>,
    projection: Projection<'s>,
    touches: Vec<TouchEventLists<'s>>,
}

impl<'s> Propagation<'_, 's> {
    fn dispatch_and_apply_defaults(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        bubbles: bool,
        keyboard_document: Option<DomHandle>,
    ) -> Result<(), String> {
        // stopPropagation() may have been called before dispatchEvent().
        if !self.state.begin(scope) {
            self.propagate(scope, bubbles)?;
        }
        if let Projection::Retargeted {
            final_target,
            final_related,
            final_source,
            ..
        } = self.projection
        {
            let host = self.listeners.host;
            set_event_post_dispatch_targets(scope, host, self.state, final_target, final_related)?;
            set_event_post_dispatch_source(scope, host, self.state, final_source)?;
        }
        if let Some(lists) = self.touches.last() {
            lists.install(scope, self.state.backing());
        }
        self.perform_default_actions(scope, keyboard_document);
        Ok(())
    }

    fn propagate(&mut self, scope: &mut v8::PinScope<'s, '_>, bubbles: bool) -> Result<(), String> {
        let (capture_end, forward_start) = match self.projection {
            Projection::Light {
                start: DispatchStart::CaptureFrom(index),
                ..
            } => (index + 1, 0),
            Projection::Light {
                start: DispatchStart::ForwardFrom(index),
                ..
            } => (0, index),
            Projection::Retargeted { .. } => (self.targets.len(), 0),
        };
        for index in (1..capture_end).rev() {
            if self.invoke_ancestor(scope, index, ListenerFilter::Capturing, bubbles)?
                != DispatchStatus::Continue
            {
                return Ok(());
            }
        }
        if forward_start == 0
            && !self.targets.is_empty()
            && self.listeners.has_listeners(
                self.dispatch_target,
                self.event_type,
                self.legacy,
                None,
            )
        {
            let in_shadow_tree = self.prepare_invocation(scope, 0, 2)?;
            if self.listeners.invoke_at_target(
                scope,
                self.dispatch_target,
                in_shadow_tree,
                self.event_type,
                self.state,
            ) != DispatchStatus::Continue
            {
                return Ok(());
            }
        }
        if bubbles || matches!(self.projection, Projection::Retargeted { .. }) {
            for index in forward_start.max(1)..self.targets.len() {
                if self.invoke_ancestor(scope, index, ListenerFilter::Bubbling, bubbles)?
                    != DispatchStatus::Continue
                {
                    break;
                }
            }
        }
        Ok(())
    }

    fn invoke_ancestor(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        index: usize,
        filter: ListenerFilter,
        bubbles: bool,
    ) -> Result<DispatchStatus, String> {
        let host = self.listeners.host;
        let current = self.targets[index];
        if !event_target_is_current(host, current) {
            return Ok(DispatchStatus::StopPropagation);
        }
        // The form boundary matters even when the ancestor has no listeners.
        if filter == ListenerFilter::Bubbling
            && bubbles
            && stops_submit_or_reset_at_ancestor_form(
                host,
                self.original_target,
                current,
                self.event_type,
            )
        {
            return Ok(DispatchStatus::StopPropagation);
        }
        let mut phase = match filter {
            ListenerFilter::Capturing => 1,
            ListenerFilter::Bubbling => 3,
        };
        if matches!(self.projection, Projection::Retargeted { .. }) {
            phase = event_phase_for_current_target(host, self.original_target, current, phase);
        }
        // A composed non-bubbling event also invokes the shadow host at target.
        if !bubbles && phase == 3 {
            return Ok(DispatchStatus::Continue);
        }
        if !self
            .listeners
            .has_listeners(current, self.event_type, self.legacy, Some(filter))
        {
            return Ok(DispatchStatus::Continue);
        }
        let in_shadow_tree = self.prepare_invocation(scope, index, phase)?;
        Ok(invoke_listener_phase(
            scope,
            &self.listeners,
            current,
            in_shadow_tree,
            self.event_type,
            self.state,
            filter,
            phase == 2,
        ))
    }

    fn prepare_invocation(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        index: usize,
        phase: u32,
    ) -> Result<bool, String> {
        let host = self.listeners.host;
        let current = self.targets[index];
        let state = self.state;
        if let Some(lists) = self.touches.get(index) {
            lists.install(scope, state.backing());
        }
        let in_shadow_tree = match &mut self.projection {
            Projection::Light { snapshot, .. } => {
                // Materialize once, just before the first callback. Neither adoption
                // nor attaching a shadow root can change this dispatch's wrappers.
                if snapshot.is_empty() {
                    snapshot.reserve(self.targets.len());
                    snapshot.push(self.target_object.into());
                    for &entry in &self.targets[1..] {
                        snapshot.push(event_path_value(scope, host, self.targets, entry)?);
                    }
                    state.set_path(scope, v8::Array::new_with_elements(scope, snapshot));
                }
                let value = if current == EventTargetHandle::Window {
                    scope.get_current_context().global(scope).into()
                } else {
                    snapshot[index]
                };
                state.set(scope, "currentTarget", value);
                false
            }
            Projection::Retargeted {
                related,
                source,
                shadow_targets,
                path_installed,
                path_window,
                ..
            } => {
                let object = if current == self.dispatch_target {
                    self.target_object
                } else {
                    event_target_object(scope, host, current)?
                };
                state.set(scope, "currentTarget", object.into());
                set_event_target_for_current_target(
                    scope,
                    host,
                    state,
                    self.original_target,
                    current,
                )?;
                set_event_related_target_for_current_target(scope, host, state, *related, current)?;
                set_event_source_for_current_target(scope, host, state, *source, current)?;
                if !*path_installed || !shadow_targets.is_empty() {
                    set_event_composed_path_for_current_target(
                        scope,
                        host,
                        state,
                        self.targets,
                        path_window,
                        current,
                    )?;
                    *path_installed = true;
                }
                shadow_targets.contains(&current)
            }
        };
        state.set(
            scope,
            "eventPhase",
            v8::Integer::new_from_unsigned(scope, phase).into(),
        );
        Ok(in_shadow_tree)
    }

    fn perform_default_actions(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        keyboard_document: Option<DomHandle>,
    ) {
        let host = self.listeners.host;
        let event = self.state.event;
        if self.event_type.is_type("keydown")
            && moli_webapi::events::state::event_trusted(scope, event)
            && !self.state.boolean(scope, "defaultPrevented")
        {
            element::perform_keyboard_focus_default_action_for_dispatched_event(
                scope,
                host,
                event,
                self.dispatch_target,
            );
            if let Some(document) = keyboard_document {
                element::perform_access_key_default_action_for_dispatched_event(
                    scope, host, event, document,
                );
            }
        }
    }
}
