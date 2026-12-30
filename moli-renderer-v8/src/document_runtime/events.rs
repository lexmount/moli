use super::*;
use crate::event_type::{EventType, EventTypeKey, trusted_legacy_event_type};
use crate::host::{DispatchStart, HostTimerOwner, PublicEventDispatchResult};
use crate::script_provenance::CompiledStringProvenance;
use moli_webapi::events::state::EventState;
use smallvec::SmallVec;

type DispatchTargets = SmallVec<[EventTargetHandle; 4]>;

impl DocumentRuntime {
    /// A reused Window and retained nodes keep their existing EventTargets.
    /// The new Document has a fresh handle and receives no old listeners.
    pub(crate) fn retain_event_targets_from_initial_document(&mut self, initial: &mut Self) {
        self.events = std::mem::take(&mut initial.events);
        // Timers belong to the retained LocalWindow and concrete realm. Child
        // and isolated-realm timers have already been canceled by retirement.
        self.timeouts = std::mem::take(&mut initial.timeouts);
    }

    pub(crate) fn clear_event_state_for_document_replacement(
        &mut self,
        document_handle: DomHandle,
        clear_window: bool,
    ) -> std::collections::HashSet<crate::native_bridge::EventCallbackId> {
        // `Document::open()` clears the shadow-including current document tree,
        // the Document, and its Window. A node that was already detached is not
        // reached by that traversal and keeps its listeners.
        use crate::host::ListenerTarget;
        let dom_host = &self.dom_host;
        self.events.clear_targets_matching(|target| match target {
            ListenerTarget::Window => clear_window,
            ListenerTarget::ChildWindow(..) | ListenerTarget::PopupWindow(_) => false,
            ListenerTarget::Node(handle) => {
                // Retiring a browsing context can disconnect the native tree
                // without removing its Document/child relationships.
                let mut current = Some(handle);
                while let Some(node) = current {
                    if node == document_handle {
                        return true;
                    }
                    current = dom_host
                        .dom()
                        .parent_node(node)
                        .or_else(|| dom_host.shadow_root_host(node));
                }
                false
            }
        })
    }

    fn dispatch_error_already_reported(message: &str) -> bool {
        message.starts_with("event handler `") || message.starts_with("callback `")
    }

    pub(crate) fn dispatch_public_event_best_effort<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        dispatch_target: EventTargetHandle,
        event: v8::Local<'s, v8::Object>,
        context: &str,
    ) -> std::result::Result<PublicEventDispatchResult, String> {
        match self.dispatch_public_event(scope, host_ptr, dispatch_target, event) {
            Ok(dispatched) => Ok(dispatched),
            Err(message) => {
                if !Self::dispatch_error_already_reported(&message) {
                    tracing::error!(
                        context,
                        message = message.as_str(),
                        "public event dispatch failed"
                    );
                }
                Err(message)
            }
        }
    }

    pub(crate) fn queue_timeout<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Function>,
        delay_ms: u64,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts
            .queue_once(scope, callback, delay_ms, owner, extra_args)
    }

    pub(crate) fn queue_internal_task<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Function>,
    ) -> bool {
        self.queue_internal_task_after(scope, callback, 0).is_some()
    }

    pub(crate) fn queue_internal_task_after<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Function>,
        delay_ms: u64,
    ) -> Option<moli_time::TimerId> {
        self.timeouts
            .queue_internal_task_after(scope, callback, delay_ms)
    }

    pub(crate) fn queue_scheduler_task(
        &mut self,
        binding: crate::native_bridge::WindowExecutionContextBinding,
        task: crate::scheduling::ScheduledTask,
        delay_ms: u64,
    ) -> moli_time::TimerId {
        self.timeouts.queue_scheduler_task(binding, task, delay_ms)
    }

    pub(crate) fn cancel_scheduler_task(&mut self, id: moli_time::TimerId) -> bool {
        self.timeouts.cancel_scheduler_task(id)
    }

    pub(crate) fn queue_timeout_with_receiver<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Function>,
        receiver: v8::Local<'s, v8::Object>,
        delay_ms: u32,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts.queue_once_with_receiver(
            scope,
            callback,
            receiver,
            u64::from(delay_ms),
            owner,
            extra_args,
        )
    }

    pub(crate) fn queue_window_timer_callback<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: moli_webidl_callback::WebIdlCallbackFunction,
        target_receiver: v8::Local<'s, v8::Object>,
        delay_ms: u32,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts.queue_window_timer_callback(
            scope,
            callback,
            target_receiver,
            delay_ms,
            owner,
            extra_args,
        )
    }

    pub(crate) fn queue_window_timer_callback_interval<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: moli_webidl_callback::WebIdlCallbackFunction,
        target_receiver: v8::Local<'s, v8::Object>,
        delay_ms: u32,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts.queue_window_timer_callback_interval(
            scope,
            callback,
            target_receiver,
            delay_ms,
            owner,
            extra_args,
        )
    }

    pub(crate) fn queue_window_idle_callback<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: moli_webidl_callback::WebIdlCallbackFunction,
        target_receiver: v8::Local<'s, v8::Object>,
        timeout_deadline_ms: f64,
        delay_ms: u32,
        owner: HostTimerOwner,
    ) -> u32 {
        self.timeouts.queue_window_idle_callback(
            scope,
            callback,
            target_receiver,
            timeout_deadline_ms,
            delay_ms,
            owner,
        )
    }

    pub(crate) fn queue_window_geolocation_callback<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: moli_webidl_callback::WebIdlCallbackFunction,
        geolocation: v8::Local<'s, v8::Object>,
        result: v8::Global<v8::Value>,
        owner: HostTimerOwner,
        watch_id: Option<i32>,
    ) -> u32 {
        self.timeouts.queue_window_geolocation_callback(
            scope,
            callback,
            geolocation,
            result,
            owner,
            watch_id,
        )
    }

    pub(crate) fn queue_source_timeout_with_receiver<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
        receiver: v8::Local<'s, v8::Object>,
        source: String,
        provenance: CompiledStringProvenance,
        delay_ms: u32,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts.queue_source_with_receiver(
            scope, context, receiver, source, provenance, delay_ms, owner, extra_args, false,
        )
    }

    pub(crate) fn queue_source_interval_with_receiver<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
        receiver: v8::Local<'s, v8::Object>,
        source: String,
        provenance: CompiledStringProvenance,
        delay_ms: u32,
        owner: HostTimerOwner,
        extra_args: Vec<v8::Global<v8::Value>>,
    ) -> u32 {
        self.timeouts.queue_source_with_receiver(
            scope, context, receiver, source, provenance, delay_ms, owner, extra_args, true,
        )
    }

    pub(crate) fn queue_networking_task<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Function>,
    ) -> u32 {
        self.timeouts.queue_networking_task(scope, callback)
    }

    pub(crate) fn queue_resource_timing_buffer_full_task<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
        performance: v8::Local<'s, v8::Object>,
        buffer_id: crate::native_bridge::ResourceTimingBufferId,
    ) -> u32 {
        self.timeouts
            .queue_resource_timing_buffer_full(scope, context, performance, buffer_id)
    }

    pub(crate) fn cancel_timer(&mut self, id: u32) {
        self.timeouts.cancel(id);
    }

    pub(crate) fn cancel_window_timer_for_receiver<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
        id: u32,
    ) -> bool {
        self.timeouts
            .cancel_window_timer_for_receiver(scope, receiver, id)
    }

    pub(crate) fn cancel_geolocation_watch<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        geolocation: v8::Local<'s, v8::Object>,
        watch_id: i32,
    ) -> bool {
        self.timeouts
            .cancel_geolocation_watch(scope, geolocation, watch_id)
    }

    pub(crate) fn cancel_window_execution_context_timers(
        &mut self,
        owner: crate::native_bridge::WindowExecutionContextOwner,
    ) -> usize {
        self.timeouts.cancel_window_execution_context_timers(owner)
    }

    pub(crate) fn cancel_timers_for_context_token(
        &mut self,
        context_token: crate::native_bridge::RuntimeObservableContextToken,
    ) -> usize {
        self.timeouts.cancel_timers_for_context_token(context_token)
    }

    pub(crate) fn run_next_timeout_body(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        head: moli_time::ReadyTimerHead,
    ) -> HostTimeoutRunResult {
        self.timeouts.run_next_body(scope, head)
    }

    #[cfg(test)]
    pub(crate) fn take_next_timeout_delay_for_test(&mut self) -> Option<u64> {
        self.timeouts.take_next_timeout_delay_for_test()
    }

    /// Starts the exact timer sequence range owned by one classic defer task.
    ///
    /// Parser-time scripts still execute inside the parser's task and module
    /// evaluation has its own pending-completion semantics. Neither category
    /// should make all of its older timers precede DOMContentLoaded. A classic
    /// defer task, however, can queue a timer before the subsequent DCL task is
    /// queued; record only that task-local interval.
    pub(crate) fn begin_classic_defer_timer_schedule_range(&mut self) {
        debug_assert!(
            self.classic_defer_timer_schedule_start.is_none(),
            "classic defer timer range must not overlap another script task"
        );
        self.classic_defer_timer_schedule_start = Some(self.timeouts.schedule_snapshot());
    }

    pub(crate) fn finish_classic_defer_timer_schedule_range(&mut self) {
        let Some(start) = self.classic_defer_timer_schedule_start.take() else {
            // A defer script may replace the document and clear the old
            // lifecycle state while it is executing.
            return;
        };
        let range = self.timeouts.schedule_range_since(start);
        if !range.is_empty() {
            self.classic_defer_timer_schedule_ranges.push(range);
        }
    }

    pub(crate) fn clear_classic_defer_timer_schedule_ranges(&mut self) {
        self.classic_defer_timer_schedule_start = None;
        self.classic_defer_timer_schedule_ranges.clear();
    }

    pub(crate) fn run_next_timeout_queued_by_classic_defer_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> HostTimeoutRunResult {
        self.timeouts
            .run_next_from_schedule_ranges(scope, &self.classic_defer_timer_schedule_ranges)
    }

    pub(crate) fn has_ready_timeout_queued_by_classic_defer_script(&self) -> bool {
        self.timeouts
            .has_ready_from_schedule_ranges(&self.classic_defer_timer_schedule_ranges)
    }

    #[cfg(test)]
    pub(crate) fn has_ready_timeout(&self) -> bool {
        self.timeouts.has_ready_timer()
    }

    pub(crate) fn promote_due_timeouts(&mut self, now: std::time::Instant) {
        self.timeouts.promote_due(now);
    }

    pub(crate) fn peek_ready_timeout(
        &self,
        kind: Option<moli_time::TaskQueueKind>,
        selection: crate::page_task_queue::RendererPageTimerSelection,
    ) -> Option<moli_time::ReadyTimerHead> {
        self.timeouts.peek_ready_timer(kind, selection)
    }

    pub(crate) fn ms_to_next_timeout(&self) -> Option<u64> {
        self.timeouts.ms_to_next()
    }

    pub(crate) fn has_keep_alive_timers(&self) -> bool {
        self.timeouts.has_keep_alive_timers()
    }

    pub(crate) fn next_timeout_deadline(&self) -> Option<std::time::Instant> {
        self.timeouts.next_deadline()
    }

    pub(crate) fn next_html_timer_deadline(&self) -> Option<std::time::Instant> {
        self.timeouts.next_html_timer_deadline()
    }

    pub(crate) fn has_event_listener(
        &self,
        target: EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> bool {
        self.events.has_listener(target, event_type)
    }

    /// Check registered listeners for a bubbling event without an on* handler.
    pub(crate) fn has_listener_on_event_path(
        &self,
        host_ptr: *mut PageScriptHost,
        target: DomHandle,
        event_type: &str,
        composed: bool,
    ) -> bool {
        let mut path = DispatchTargets::from_vec(
            self.build_propagation_path(EventTargetHandle::Node(target), composed),
        );
        self.resolve_document_window_on_path(host_ptr, &mut path);
        path.into_iter()
            .any(|node| self.has_event_listener(node, event_type))
    }

    pub(crate) fn replace_svg_eventbase_listeners(
        &mut self,
        document: DomHandle,
        listeners: Vec<crate::native_bridge::svg_smil::SvgEventbaseListener>,
        watches_references: bool,
    ) {
        self.events
            .replace_svg_eventbase_listeners(document, listeners, watches_references);
    }

    #[cfg(test)]
    pub(crate) fn dispatch_document_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> std::result::Result<(), String> {
        let target = EventTargetHandle::Node(self.document_handle());
        let event = self.prepare_native_event_dispatch(target, target, event_type);
        self.dispatch_native_event_in_scope(scope, host_ptr, event)
    }

    pub(crate) fn dispatch_public_event<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        dispatch_target: EventTargetHandle,
        event: v8::Local<'s, v8::Object>,
    ) -> std::result::Result<PublicEventDispatchResult, String> {
        let state = EventState::new(scope, event);
        let event_type = EventType::from_state(scope, state);
        self.dispatch_public_event_with_state(
            scope,
            host_ptr,
            dispatch_target,
            state,
            event_type.as_ref(),
        )
    }

    pub(crate) fn dispatch_public_event_with_state<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        dispatch_target: EventTargetHandle,
        state: EventState<'s>,
        event_type: Option<&EventType>,
    ) -> std::result::Result<PublicEventDispatchResult, String> {
        let mut path = DispatchTargets::new();
        let mut light_tree = None;
        let mut check_window = true;
        // Native submit events with a submitter are composed, but their
        // propagation path is still scoped by the submitter. An explicitly
        // composed event dispatched by script follows the ordinary path.
        if let Some(source_target) = source_target_for_reference_event(
            scope,
            host_ptr,
            state,
            event_type.and_then(EventTypeKey::as_str),
        ) && (!state.boolean(scope, "composed") || state.trusted(scope))
        {
            path = DispatchTargets::from_vec(
                self.build_source_scoped_propagation_path(dispatch_target, source_target),
            );
        } else if let EventTargetHandle::Node(handle) = dispatch_target
            && state.has_private_backing()
            && let Some(event_type) = event_type
            && let Some((light, document)) = self.collect_light_tree_path(
                handle,
                event_type,
                trusted_legacy_event_type(scope, state.event, event_type),
                &mut path,
            )
        {
            light_tree = Some(light);
            check_window = document;
        } else {
            path = DispatchTargets::from_vec(
                self.build_propagation_path(dispatch_target, state.boolean(scope, "composed")),
            );
        }
        if check_window {
            self.resolve_document_window_on_path(host_ptr, &mut path);
            trim_window_from_subresource_load_path(
                dispatch_target,
                event_type.and_then(EventTypeKey::as_str),
                &mut path,
            );
            // Window handlers can come from the body or a popup wrapper.
            // A child window may have gone stale. Check every phase.
            if let Some(light) = &mut light_tree
                && path.last().is_some_and(|entry| entry.is_window())
            {
                *light = DispatchStart::CaptureFrom(path.len() - 1);
            }
        }
        EventPath {
            dispatch_target,
            original_target: dispatch_target,
            targets: &path,
            light_tree,
        }
        .dispatch(scope, host_ptr, state, event_type)
    }

    /// Snapshot an ordinary parent chain once. On crossing a shadow
    /// boundary discard the partial path and use the full slotting,
    /// retargeting and visibility rules.
    fn collect_light_tree_path(
        &self,
        handle: DomHandle,
        event_type: &EventType,
        legacy: Option<&str>,
        path: &mut DispatchTargets,
    ) -> Option<(DispatchStart, bool)> {
        let mut node = self.dom_host.node(handle)?;
        let has_shadows = self.dom_host.has_shadow_roots();
        // A listenerless nested form can still stop a bubbling submit or reset.
        let mut start = matches!(event_type.as_str(), Some("submit" | "reset"))
            .then_some(DispatchStart::ForwardFrom(0));
        loop {
            let entry = EventTargetHandle::Node(node.id());
            let index = path.len();
            path.push(entry);
            let listeners = self.events.entries_for_dispatch(entry, event_type, legacy);
            if index > 0 && listeners.iter().any(|listener| listener.capture) {
                start = Some(DispatchStart::CaptureFrom(index));
            } else if start.is_none()
                && (!listeners.is_empty()
                    || node
                        .as_element()
                        .is_some_and(|element| !element.attributes().is_empty()))
            {
                // Prebuilt and cloned nodes can have unregistered inline handlers.
                start = Some(DispatchStart::ForwardFrom(index));
            }
            let Some(parent) = node.parent_node() else {
                break;
            };
            if has_shadows && self.dom_host.shadow_root_handle(parent).is_some() {
                return None;
            }
            node = self.dom_host.node(parent)?;
        }
        if has_shadows && self.dom_host.is_shadow_root(node.id()) {
            return None;
        }
        let start = start.unwrap_or(DispatchStart::ForwardFrom(path.len()));
        if node.is_connected() {
            path.push(EventTargetHandle::Window);
        }
        Some((start, node.is_document() || node.is_connected()))
    }

    pub(crate) fn build_propagation_path(
        &self,
        target: EventTargetHandle,
        composed: bool,
    ) -> Vec<EventTargetHandle> {
        // Returns [target, direct_parent_or_shadow_root, ..., Window] (ascending).
        let mut path = vec![target];
        if let EventTargetHandle::Node(mut current) = target {
            let original_shadow_root = if composed {
                None
            } else {
                self.dom_host.containing_shadow_root(current)
            };
            loop {
                if let Some(slot) = self.dom_host.assigned_slot_for_node(current) {
                    path.push(EventTargetHandle::Node(slot));
                    current = slot;
                    continue;
                }
                if let Some(parent) = self.parent_node(current) {
                    path.push(EventTargetHandle::Node(parent));
                    current = parent;
                    continue;
                }
                if self.dom_host.is_shadow_root(current) {
                    if original_shadow_root == Some(current) {
                        break;
                    }
                    let Some(host) = self.dom_host.shadow_root_host(current) else {
                        break;
                    };
                    path.push(EventTargetHandle::Node(host));
                    current = host;
                    continue;
                }
                break;
            }
        }
        let ended_at_shadow_root = matches!(
            path.last(),
            Some(EventTargetHandle::Node(handle)) if self.dom_host.is_shadow_root(*handle)
        );
        let ended_at_connected_tree = matches!(
            path.last(),
            Some(EventTargetHandle::Node(handle)) if self.dom_host.is_connected(*handle)
        );
        if !target.is_window() && !ended_at_shadow_root && ended_at_connected_tree {
            path.push(EventTargetHandle::Window);
        }
        path
    }

    fn resolve_document_window_on_path(
        &self,
        host_ptr: *mut PageScriptHost,
        path: &mut DispatchTargets,
    ) {
        let trailing_main_window = path.last() == Some(&EventTargetHandle::Window);
        let document_target = if trailing_main_window {
            path.get(path.len().saturating_sub(2)).copied()
        } else {
            path.last().copied()
        };
        let Some(EventTargetHandle::Node(document_handle)) = document_target else {
            return;
        };
        if !self
            .dom_host()
            .node(document_handle)
            .is_some_and(moli_dom::native::Node::is_document)
        {
            return;
        }
        let host = unsafe { &*host_ptr };
        use crate::native_bridge::OwnerDispatchScope;
        let window = match host.owner_dispatch_scope_for_node(document_handle) {
            Some(OwnerDispatchScope::Top) => return,
            Some(OwnerDispatchScope::Child(child)) => host
                .current_child_window_event_target(child)
                .map(EventTargetHandle::ChildWindow),
            Some(OwnerDispatchScope::LightweightPopup(id)) => host
                .current_popup_window_event_target(id)
                .map(EventTargetHandle::PopupWindow),
            None => None,
        };
        // A detached document or a popup must never bubble into the opener.
        if trailing_main_window {
            path.pop();
        }
        path.extend(window);
    }

    fn build_source_scoped_propagation_path(
        &self,
        target: EventTargetHandle,
        source: EventTargetHandle,
    ) -> Vec<EventTargetHandle> {
        let full_path = self.build_propagation_path(target, true);
        let (EventTargetHandle::Node(target_handle), EventTargetHandle::Node(source_handle)) =
            (target, source)
        else {
            return full_path;
        };
        let Some(source_root) = self.dom_host.root_node_handle(source_handle) else {
            return full_path;
        };
        let source_root_is_shadow = self.dom_host.is_shadow_root(source_root);
        let source_root_is_document = source_root == self.document_handle();
        let mut filtered = Vec::new();
        for entry in full_path {
            let include = match entry {
                EventTargetHandle::Window
                | EventTargetHandle::ChildWindow(_)
                | EventTargetHandle::PopupWindow(_) => source_root_is_document,
                EventTargetHandle::Node(handle) => {
                    self.dom_host.root_node_handle(handle) == Some(source_root)
                        || self.flat_tree_contains_for_event_path(handle, target_handle)
                }
            };
            if include {
                filtered.push(entry);
            }
            if source_root_is_shadow && entry == EventTargetHandle::Node(source_root) {
                break;
            }
        }
        if filtered.is_empty() {
            self.build_propagation_path(target, false)
        } else {
            filtered
        }
    }

    fn flat_tree_contains_for_event_path(&self, root: NativeNodeId, target: NativeNodeId) -> bool {
        let mut stack = vec![root];
        let mut visited = Vec::new();
        while let Some(handle) = stack.pop() {
            if handle == target {
                return true;
            }
            if visited.contains(&handle) {
                continue;
            }
            visited.push(handle);
            if self.dom_host.is_html_element_named(handle, "slot")
                && self.dom_host.containing_shadow_root(handle).is_some()
            {
                stack.extend(
                    self.dom_host
                        .assigned_nodes_for_slot_with_options(handle, true)
                        .into_iter()
                        .rev(),
                );
                continue;
            }
            let mut child = self.dom_host.first_child(handle);
            while let Some(child_handle) = child {
                stack.push(child_handle);
                child = self.dom_host.next_sibling(child_handle);
            }
        }
        false
    }
}

fn trim_window_from_subresource_load_path(
    dispatch_target: EventTargetHandle,
    event_type: Option<&str>,
    path: &mut DispatchTargets,
) {
    // Chromium keeps element/resource `load` events off Window even for capture
    // listeners. The document/window lifecycle load is dispatched with Window
    // as the concrete target and must keep its Window target path.
    if event_type != Some("load") || dispatch_target.is_window() {
        return;
    }
    if path.last().is_some_and(|target| target.is_window()) {
        path.pop();
    }
}

fn source_target_for_reference_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    state: EventState<'s>,
    event_type: Option<&str>,
) -> Option<EventTargetHandle> {
    let source = match event_type? {
        "beforetoggle" | "command" | "interest" | "loseinterest" | "toggle" => {
            // CommandEvent and ToggleEvent keep the original source in a private slot.
            crate::context_bootstrap::event_attribute(scope, state.event, "source")?
        }
        "submit" => crate::context_bootstrap::submit_event_submitter_value(scope, state.event)?,
        _ => return None,
    };
    if source.is_null_or_undefined() || !source.is_object() {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(source).ok()?;
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, object).ok()?;
    (runtime_ptr == host_ptr).then_some(EventTargetHandle::Node(handle))
}

impl DocumentRuntime {
    pub(crate) fn sync_event_handler_content_attribute(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        namespace: Option<&str>,
        value: Option<std::sync::Arc<crate::dom::native::DomStringValue>>,
    ) -> Option<crate::native_bridge::EventCallbackId> {
        if namespace.is_some()
            || !crate::native_bridge::element::element_event_handler_content_attribute_applies(
                self.dom_host(),
                handle,
                name,
            )
        {
            return None;
        }
        let event_type = name
            .strip_prefix("on")
            .filter(|event_type| !event_type.is_empty())?;
        let event_type =
            crate::native_bridge::element::canonical_event_handler_event_type(event_type);
        let is_body_or_frameset = self.dom_host().node(handle).is_some_and(|node| {
            node.is_html_element_named("body") || node.is_html_element_named("frameset")
        });
        let reflects_window = is_body_or_frameset
            && crate::native_bridge::element::body_or_frameset_reflects_window_event_type(
                event_type,
            );
        let owner = unsafe { &*host_ptr }.owner_dispatch_scope_for_node(handle);
        if reflects_window && owner.is_none() {
            return None;
        }
        let target = if reflects_window {
            EventTargetHandle::Window
        } else {
            EventTargetHandle::Node(handle)
        };
        let csp_allowed = value.as_ref().and_then(|source| {
            let host = unsafe { &mut *host_ptr };
            if let Some(owner) = owner {
                Some(host.allows_inline_event_handler_by_csp(
                    scope,
                    owner,
                    Some(handle),
                    source.as_str_lossy(),
                ))
            } else {
                host.windowless_inline_event_handler_csp_admission(
                    scope,
                    handle,
                    source.as_str_lossy(),
                )
            }
        });
        if csp_allowed == Some(false) {
            // A blocked change leaves an existing handler and its listener
            // position intact. A fresh blocked attribute must also prevent the
            // legacy prebuilt-DOM fallback from compiling its DOM value later.
            if (!reflects_window || owner == Some(crate::native_bridge::OwnerDispatchScope::Top))
                && self.events.handler(target, event_type, None).is_none()
            {
                self.events.set_handler(target, event_type, None, None);
            }
            return None;
        }
        // Admission is fixed at the attribute change, using the node
        // Document's global. Uncommitted navigation projections retain the
        // fallback until their actual settings are available.
        let csp_admission = if csp_allowed == Some(true) {
            crate::host::EventHandlerCspAdmission::Allowed
        } else {
            crate::host::EventHandlerCspAdmission::Pending
        };
        let handler = value.map(|source| crate::host::UncompiledEventHandler {
            source,
            source_location: crate::host::UncompiledEventHandler::capture_source_location(
                scope,
                self.dom_host(),
                handle,
                name,
            ),
            csp_admission,
        });
        if reflects_window {
            match owner {
                Some(crate::native_bridge::OwnerDispatchScope::Top) => {}
                Some(crate::native_bridge::OwnerDispatchScope::Child(child_handle)) => {
                    return unsafe { &mut *host_ptr }
                        .set_child_window_event_handler_content_attribute(
                            child_handle,
                            event_type,
                            handler,
                        );
                }
                Some(crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id)) => {
                    unsafe { &mut *host_ptr }
                        .set_lightweight_popup_event_handler_content_attribute(
                            scope, popup_id, event_type, handler,
                        );
                    return None;
                }
                None => return None,
            };
        }
        self.events
            .set_event_handler_content_attribute(target, event_type, handler)
    }

    pub(crate) fn initialize_cloned_event_handler_content_attributes(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        root: DomHandle,
    ) {
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            stack.extend(self.dom_host.child_handles(handle));
            stack.extend(self.dom_host.shadow_root_handle(handle));
            let Some(element) = self.dom_host.node(handle).and_then(Node::as_element) else {
                continue;
            };
            stack.extend(element.template_contents());
            let names = element
                .attributes()
                .iter()
                .filter(|attribute| {
                    attribute.namespace().is_empty()
                        && crate::native_bridge::element::element_event_handler_content_attribute_applies(
                            &self.dom_host,
                            handle,
                            attribute.local_name(),
                        )
                })
                .map(|attribute| attribute.local_name().to_owned())
                .collect::<Vec<_>>();
            for name in names {
                let Some(source) = self
                    .dom_host
                    .dom()
                    .get_attribute_ns_dom_string_value(handle, None, &name)
                else {
                    continue;
                };
                let location = crate::host::UncompiledEventHandler::capture_source_location(
                    scope,
                    &self.dom_host,
                    handle,
                    &name,
                );
                self.set_attribute_source_location(handle, None, &name, Some(location));
                if let Some(previous) = self.sync_event_handler_content_attribute(
                    scope,
                    host_ptr,
                    handle,
                    &name,
                    None,
                    Some(std::sync::Arc::new(source)),
                ) {
                    unsafe { &mut *host_ptr }.release_event_callback(previous);
                }
            }
        }
    }

    pub(crate) fn uncompiled_event_handler_content_attribute(
        &self,
        target: EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> Option<crate::host::UncompiledEventHandler> {
        self.events
            .uncompiled_event_handler_content_attribute(target, event_type)
    }
}
