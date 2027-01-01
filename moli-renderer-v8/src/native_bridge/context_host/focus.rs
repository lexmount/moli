use super::{OwnerDispatchScope, PageScriptHost, PendingWindowMessageEndpoint};
use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::dom::native::{DomHost, DomMutationEffects, FocusSupport, FocusTarget};
use crate::native_bridge::element::construct_window_focus_event;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_WINDOW_FOCUS_ORDER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Eq, PartialEq)]
enum WindowFocusIdentity {
    Frame(crate::frame_owner_model::FrameSchedulerLaneId),
    Popup(u64),
}

pub(super) struct WindowFocusHistory {
    identity: WindowFocusIdentity,
    top_document: DomHandle,
    focused: bool,
    last_order: Option<u64>,
}

mod navigation;
#[cfg(feature = "devtools")]
mod type_ahead;
pub(crate) use navigation::SequentialFocusStartingPoint;

#[derive(Default)]
pub(super) struct DocumentFocusChangeState {
    focused_area: Option<FocusTarget>,
    focus_interest: Option<(DomHandle, DomHandle)>,
    group_memory: std::collections::HashMap<DomHandle, FocusTarget>,
    sequential_starting_point: Option<SequentialFocusStartingPoint>,
    #[cfg(feature = "devtools")]
    type_ahead: Option<Box<type_ahead::TypeAhead>>,
    epoch: u64,
}

impl PageScriptHost {
    pub(crate) fn note_window_focus_changes(&mut self) {
        let mut windows = vec![OwnerDispatchScope::Top];
        windows.extend(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .map(OwnerDispatchScope::Child),
        );
        let mut popups = self
            .lightweight_popup_browsing_contexts
            .keys()
            .copied()
            .collect::<Vec<_>>();
        popups.sort_unstable();
        windows.extend(popups.into_iter().map(OwnerDispatchScope::LightweightPopup));
        let mut live = std::collections::HashSet::new();
        let mut changed_roots = std::collections::HashSet::new();
        for dispatch in windows {
            let Some(target) =
                self.current_window_document_task_target_for_dispatch_scope(dispatch)
            else {
                continue;
            };
            let document = match dispatch {
                OwnerDispatchScope::Top => Some(self.document_handle()),
                OwnerDispatchScope::Child(frame) => {
                    self.child_browsing_context_document_handle(frame)
                }
                OwnerDispatchScope::LightweightPopup(id) => {
                    self.lightweight_popup_document_handle(id)
                }
            };
            let Some(document) = document else {
                continue;
            };
            let Some(top_document) = self.top_level_document_for_document(document) else {
                continue;
            };
            let identity = match target.owner() {
                crate::window_document_identity::WindowDocumentOwner::Frame(owner) => {
                    WindowFocusIdentity::Frame(owner.scheduler_lane_id)
                }
                crate::window_document_identity::WindowDocumentOwner::LightweightPopup(owner) => {
                    WindowFocusIdentity::Popup(owner.popup_id())
                }
            };
            let focused = self.document_has_focus(document);
            live.insert(dispatch);
            let entry = self
                .window_focus_history
                .entry(dispatch)
                .or_insert(WindowFocusHistory {
                    identity,
                    top_document,
                    focused: false,
                    last_order: None,
                });
            if entry.identity != identity {
                *entry = WindowFocusHistory {
                    identity,
                    top_document,
                    focused: false,
                    last_order: None,
                };
            }
            if focused != entry.focused {
                changed_roots.insert(top_document);
            }
            entry.top_document = top_document;
            entry.focused = focused;
        }
        self.window_focus_history.retain(|dispatch, entry| {
            if live.contains(dispatch) {
                return true;
            }
            if entry.focused {
                changed_roots.insert(entry.top_document);
            }
            false
        });
        let order = self
            .window_focus_history
            .values()
            .any(|entry| entry.focused && changed_roots.contains(&entry.top_document))
            .then(|| {
                NEXT_WINDOW_FOCUS_ORDER
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                        value.checked_add(1)
                    })
                    .expect("Window focus order exhausted")
            });
        for entry in self.window_focus_history.values_mut() {
            if entry.focused && changed_roots.contains(&entry.top_document) {
                // A focused frame and its focused ancestors share one focus
                // time; creation order breaks ties within that chain.
                entry.last_order = order;
            }
        }
    }

    pub(crate) fn window_last_focus_order(&self, dispatch: OwnerDispatchScope) -> Option<u64> {
        let entry = self.window_focus_history.get(&dispatch)?;
        let target = self.current_window_document_task_target_for_dispatch_scope(dispatch)?;
        let identity = match target.owner() {
            crate::window_document_identity::WindowDocumentOwner::Frame(owner) => {
                WindowFocusIdentity::Frame(owner.scheduler_lane_id)
            }
            crate::window_document_identity::WindowDocumentOwner::LightweightPopup(owner) => {
                WindowFocusIdentity::Popup(owner.popup_id())
            }
        };
        (entry.identity == identity)
            .then_some(entry.last_order)
            .flatten()
    }

    pub(crate) fn document_has_focus(&self, document: DomHandle) -> bool {
        if !self.document_activity().focused || !self.document_is_fully_active(document) {
            return false;
        }
        let container = match self.window_endpoint_for_document(document) {
            Some(PendingWindowMessageEndpoint::TopWindow)
            | Some(PendingWindowMessageEndpoint::LightweightPopup(_)) => return true,
            Some(PendingWindowMessageEndpoint::ChildWindow(container)) => container,
            None => return false,
        };
        self.focus_is_in_frame(container)
    }

    pub(crate) fn focus_is_in_frame(&self, frame: DomHandle) -> bool {
        let Some(focused) = self.focused_frame_owner() else {
            return false;
        };
        focused == frame
            || self
                .dom_host()
                .owner_document_handle(focused)
                .is_some_and(|owner| {
                    self.child_browsing_context_host_is_ancestor_of_document(frame, owner)
                })
    }

    pub(crate) fn focused_frame_owner(&self) -> Option<DomHandle> {
        let PendingWindowMessageEndpoint::ChildWindow(handle) = self.focused_window else {
            return None;
        };
        (self.dom_host().is_connected(handle)
            && self
                .dom_host()
                .owner_document_handle(handle)
                .is_some_and(|document| self.document_is_fully_active(document)))
        .then_some(handle)
    }

    pub(crate) fn window_endpoint_for_focus_target(
        &self,
        handle: DomHandle,
    ) -> Option<PendingWindowMessageEndpoint> {
        let dom = self.dom_host();
        if dom.is_html_element_named(handle, "iframe") || dom.is_html_element_named(handle, "frame")
        {
            Some(PendingWindowMessageEndpoint::ChildWindow(handle))
        } else {
            self.window_endpoint_for_document(dom.owner_document_handle(handle)?)
        }
    }

    pub(crate) fn is_focused_window(&self, window: PendingWindowMessageEndpoint) -> bool {
        self.focused_window == window
    }

    pub(crate) fn focused_window_endpoint(&self) -> PendingWindowMessageEndpoint {
        self.focused_window
    }

    pub(crate) fn focus_window(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        next: PendingWindowMessageEndpoint,
    ) -> bool {
        let runtime = unsafe { &mut *runtime_ptr };
        let previous = if runtime.focused_window == next {
            None
        } else {
            let previous = std::mem::replace(&mut runtime.focused_window, next);
            if let Some(to) =
                runtime.window_document_handle_for_dispatch_scope(next.dispatch_scope())
            {
                if let Some(from) =
                    runtime.window_document_handle_for_dispatch_scope(previous.dispatch_scope())
                    && runtime.top_level_document_for_document(from)
                        == runtime.top_level_document_for_document(to)
                {
                    runtime.clear_departed_focus_documents(from, to);
                }
                runtime.select_focused_document_viewport(to);
            } else {
                runtime.note_window_focus_changes();
            }
            // A blur listener can redirect focus before the selected Window
            // has had its own focus event.
            std::mem::replace(&mut runtime.focused_window_notified, false).then_some(previous)
        };
        if let Some(previous) = previous {
            Self::dispatch_window_focus_event(scope, runtime_ptr, previous, "blur");
        }
        let runtime = unsafe { &mut *runtime_ptr };
        let dispatch_focus = runtime.is_focused_window(next)
            && !std::mem::replace(&mut runtime.focused_window_notified, true);
        if dispatch_focus {
            Self::dispatch_window_focus_event(scope, runtime_ptr, next, "focus");
        }
        previous.is_some() || dispatch_focus
    }

    fn dispatch_window_focus_event(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        endpoint: PendingWindowMessageEndpoint,
        event_type: &str,
    ) {
        // A transition can cross realms. Construct each Window's FocusEvent
        // in that Window, even when focus() was invoked from another frame.
        let Some(context) = (unsafe { &*runtime_ptr }).window_endpoint_context(scope, endpoint)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let event = construct_window_focus_event(scope, event_type)
            .expect("Window focus transition must materialize its FocusEvent");
        let runtime = unsafe { &mut *runtime_ptr };
        match endpoint {
            PendingWindowMessageEndpoint::TopWindow => {
                let Some(context) = event.get_creation_context(scope) else {
                    return;
                };
                let scope = &mut v8::ContextScope::new(scope, context);
                let _ = runtime.dispatch_public_event_best_effort(
                    scope,
                    runtime_ptr,
                    EventTargetHandle::Window,
                    event,
                    "window focus event",
                );
            }
            PendingWindowMessageEndpoint::ChildWindow(handle) => {
                runtime.dispatch_child_window_event(scope, handle, event_type, event);
            }
            PendingWindowMessageEndpoint::LightweightPopup(popup_id) => {
                let _ = runtime
                    .dispatch_lightweight_popup_window_event(scope, popup_id, event_type, event);
            }
        }
    }

    /// Release the specified Window without dispatching events.
    pub(crate) fn clear_focused_window(
        &mut self,
        endpoint: PendingWindowMessageEndpoint,
        fallback_document: Option<DomHandle>,
    ) {
        if self.focused_window != endpoint {
            return;
        }
        self.focused_window = fallback_document
            .and_then(|document| self.window_endpoint_for_document(document))
            .unwrap_or(PendingWindowMessageEndpoint::TopWindow);
        self.focused_window_notified = true;
    }

    fn focus_parent_document(&self, document: DomHandle) -> Option<DomHandle> {
        let frame = self.child_browsing_context_host_for_document_handle(document)?;
        self.dom_host().owner_document_handle(frame)
    }

    pub(crate) fn focused_document_and_element(&self) -> (DomHandle, Option<DomHandle>) {
        let mut element = self.active_element_handle();
        let mut document = element
            .and_then(|element| self.dom_host().owner_document_handle(element))
            .or_else(|| match self.focused_window_endpoint() {
                PendingWindowMessageEndpoint::ChildWindow(handle) => {
                    self.child_browsing_context_document_handle(handle)
                }
                PendingWindowMessageEndpoint::LightweightPopup(id) => {
                    self.lightweight_popup_document_handle(id)
                }
                PendingWindowMessageEndpoint::TopWindow => None,
            })
            .or_else(|| self.focused_viewport_document())
            .unwrap_or_else(|| self.document_handle());
        // The owner can itself hold focus, for example when Tab lands on
        // an object whose embedded document has no focusable controls.
        while let Some(owner) = element
            && let Some(child_document) = self.child_browsing_context_document_handle(owner)
            && self.focus_is_in_frame(owner)
            && self.document_is_fully_active(child_document)
        {
            document = child_document;
            element = self.document_focused_area(document);
        }
        (document, element)
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn keyboard_focus_target(&self) -> Option<DomHandle> {
        let (document, element) = self.focused_document_and_element();
        element
            .or_else(|| self.dom_host().document_body_handle_for_document(document))
            .or_else(|| {
                self.dom_host()
                    .document_element_handle_for_document(document)
            })
    }

    pub(crate) fn focused_viewport_document(&self) -> Option<DomHandle> {
        self.focused_viewport_document.filter(|document| {
            self.active_element_handle().is_none()
                && self.top_level_document_for_document(*document).is_some()
        })
    }

    pub(crate) fn set_focused_viewport_document(&mut self, document: Option<DomHandle>) {
        // An unfocused element leaves a concrete Document viewport. Its iframe
        // remains the active element exposed by ancestor Documents during blur.
        self.focused_viewport_document = document;
    }

    pub(crate) fn clear_disconnected_document_focus(&mut self) {
        let mut changed = false;
        if self
            .focused_viewport_document
            .is_some_and(|document| self.top_level_document_for_document(document).is_none())
        {
            self.focused_viewport_document = None;
            changed = true;
        }
        let documents = self
            .document_focus_changes
            .iter()
            .filter_map(|(document, state)| {
                state
                    .focused_area
                    .map(FocusTarget::anchor)
                    .filter(|area| {
                        !self.dom_host().is_connected(*area)
                            || self.dom_host().owner_document_handle(*area) != Some(*document)
                    })
                    .map(|area| (*document, area))
            })
            .collect::<Vec<_>>();
        for (document, area) in documents {
            // A retained iframe handle must not revive its former parent's
            // focus when script inserts the iframe again after removal.
            changed |= self.clear_document_focus_record(document, area);
        }
        if changed {
            self.note_window_focus_changes();
        }
    }

    pub(crate) fn note_inserted_autofocus_candidates(&mut self, roots: &[DomHandle]) {
        for &root in roots {
            let Some(document) = self.dom_host().owner_document_handle(root) else {
                continue;
            };
            let Some(top_document) = self.top_level_document_for_document(document) else {
                continue;
            };
            if self.autofocus_processed(top_document)
                || !self.document_allows_autofocus(document)
                || !self.queue_autofocus_candidates_in_subtree(top_document, root)
            {
                continue;
            }
            self.queue_top_document_post_parse_autofocus(top_document);
        }
    }

    pub(super) fn queue_top_document_post_parse_autofocus(&mut self, document: DomHandle) {
        // Parsing admits after DOMContentLoaded and its checkpoint. Later
        // insertion or child stylesheet completion also publishes rendering work.
        if document == self.document_handle() {
            if self.dom_content_loaded_dispatched()
                && let Some(owner) = self.current_main_document_task_owner()
            {
                let _ = self.queue_main_document_post_parse_autofocus(owner);
            }
        } else if let Some(popup_id) = self.lightweight_popup_id_for_document_handle(document) {
            self.queue_lightweight_popup_post_parse_autofocus(popup_id);
        }
    }

    pub(crate) fn autofocus_document_has_blocking_stylesheets(&self, document: DomHandle) -> bool {
        self.has_blocking_stylesheets_for_document(document)
    }

    pub(crate) fn autofocus_ancestor_has_target(&self, mut document: DomHandle) -> bool {
        loop {
            if self.dom_host().document_target_element(document).is_some() {
                return true;
            }
            let Some(PendingWindowMessageEndpoint::ChildWindow(container)) =
                self.window_endpoint_for_document(document)
            else {
                return false;
            };
            let Some(parent) = self.dom_host().owner_document_handle(container) else {
                return false;
            };
            document = parent;
        }
    }

    pub(crate) fn document_focused_area(&self, document: DomHandle) -> Option<DomHandle> {
        self.document_focus_target(document)
            .map(FocusTarget::anchor)
    }

    pub(crate) fn document_focus_target(&self, document: DomHandle) -> Option<FocusTarget> {
        self.document_focus_changes
            .get(&document)
            .and_then(|state| state.focused_area)
            .filter(|target| {
                self.dom_host().is_connected(target.anchor())
                    && self.dom_host().owner_document_handle(target.anchor()) == Some(document)
            })
    }

    pub(crate) fn clear_document_focused_area_for_fixup(
        &mut self,
        document: DomHandle,
        area: DomHandle,
    ) {
        if self.clear_document_focus_record(document, area) {
            self.note_window_focus_changes();
        }
    }

    fn clear_document_focus_record(&mut self, document: DomHandle, area: DomHandle) -> bool {
        if let Some(state) = self.document_focus_changes.get_mut(&document)
            && state.focused_area.map(FocusTarget::anchor) == Some(area)
        {
            state.focused_area = None;
            // Preserve any earlier author focus change in this navigation.
            return true;
        }
        false
    }

    pub(crate) fn top_level_document_for_document(
        &self,
        mut document: DomHandle,
    ) -> Option<DomHandle> {
        loop {
            match self.window_endpoint_for_document(document)? {
                PendingWindowMessageEndpoint::TopWindow
                | PendingWindowMessageEndpoint::LightweightPopup(_) => return Some(document),
                PendingWindowMessageEndpoint::ChildWindow(container) => {
                    if !self.dom_host().is_connected(container) {
                        return None;
                    }
                    document = self.dom_host().owner_document_handle(container)?;
                }
            }
        }
    }

    pub(crate) fn focus_change_epoch(&self, document: DomHandle) -> u64 {
        self.document_focus_changes
            .get(&document)
            .map_or(0, |state| state.epoch)
    }

    pub(crate) fn focus_changed_since(&self, document: DomHandle, epoch: u64) -> bool {
        self.document_focus_changes
            .get(&document)
            .is_some_and(|state| state.epoch != epoch)
    }

    pub(in crate::native_bridge) fn has_focus_interest(&self, document: DomHandle) -> bool {
        self.document_focus_changes
            .get(&document)
            .is_some_and(|state| state.focus_interest.is_some())
    }

    pub(in crate::native_bridge) fn record_focus_interest(
        &mut self,
        document: DomHandle,
        source: DomHandle,
        target: DomHandle,
    ) {
        if let Some(state) = self.document_focus_changes.get_mut(&document) {
            state.focus_interest = Some((source, target));
        }
    }

    pub(in crate::native_bridge) fn take_focus_interest(
        &mut self,
        document: DomHandle,
    ) -> Option<(DomHandle, DomHandle)> {
        self.document_focus_changes
            .get_mut(&document)?
            .focus_interest
            .take()
    }

    pub(crate) fn note_document_focused_area(
        &mut self,
        document: DomHandle,
        area: Option<FocusTarget>,
    ) {
        let owner = area.and_then(|target| Self::focusgroup_memory_owner(self.dom_host(), target));
        let state = self.document_focus_changes.entry(document).or_default();
        if let Some(area) = area {
            if let Some(owner) = owner {
                state.group_memory.insert(owner, area);
            }
            state.sequential_starting_point = Some(SequentialFocusStartingPoint::Target(area));
        }
        if state.focused_area != area {
            // The focus transition restores interest only for moves within
            // the same invoker after blur listeners have run.
            if area.is_some() {
                state.focus_interest = None;
            }
            state.focused_area = area;
            #[cfg(feature = "devtools")]
            {
                state.type_ahead = None;
            }
            state.epoch = state.epoch.wrapping_add(1);
        }
    }

    pub(in crate::native_bridge) fn focusgroup_memory(
        &self,
        owner: DomHandle,
    ) -> Option<FocusTarget> {
        let document = self.dom_host().owner_document_handle(owner)?;
        self.document_focus_changes
            .get(&document)?
            .group_memory
            .get(&owner)
            .copied()
    }

    pub(crate) fn update_focusgroup_memory(&mut self, dom: &DomHost, effects: &DomMutationEffects) {
        let attrs = effects.style().attribute_mutations();
        if effects.tree().disconnected_roots().is_empty()
            && effects.slots().assignment_changes().is_empty()
            && !attrs.iter().any(|change| {
                matches!(
                    change.local_name(),
                    "focusgroup"
                        | "disabled"
                        | "type"
                        | "hidden"
                        | "inert"
                        | "tabindex"
                        | "contenteditable"
                        | "href"
                )
            })
        {
            return;
        }
        // Validate ownership at mutation time so detaching and reinserting
        // an item before the next Tab cannot resurrect stale memory.
        for (&document, state) in &mut self.document_focus_changes {
            state.group_memory.retain(|&owner, target| {
                let node = target.anchor();
                if !dom.is_connected(node)
                    || dom.owner_document_handle(node) != Some(document)
                    || dom.dom().focus_support(node) == FocusSupport::Blocked
                    || dom.is_inert_in_document(node)
                    || Self::focusgroup_memory_owner(dom, *target) != Some(owner)
                {
                    return false;
                }
                !attrs.iter().any(|change| {
                    let on_item = change.target() == node;
                    match change.local_name() {
                        "hidden" | "disabled" | "inert" => {
                            (on_item || change.target() == owner)
                                && change.old_value().is_some() != change.new_value().is_some()
                        }
                        "tabindex" | "contenteditable" | "href" => {
                            on_item && dom.dom().focus_support(node) != FocusSupport::Supported
                        }
                        _ => false,
                    }
                })
            });
        }
    }

    pub(crate) fn sequential_focus_starting_point(
        &self,
        document: DomHandle,
    ) -> Option<SequentialFocusStartingPoint> {
        self.document_focus_changes
            .get(&document)
            .and_then(|state| state.sequential_starting_point)
            .filter(|point| {
                let handle = point.container();
                self.dom_host()
                    .node(handle)
                    .is_some_and(|node| node.is_connected())
                    && self.dom_host().owner_document_handle(handle) == Some(document)
            })
    }

    pub(crate) fn set_sequential_focus_starting_point(
        &mut self,
        document: DomHandle,
        target: Option<DomHandle>,
    ) {
        self.document_focus_changes
            .entry(document)
            .or_default()
            .sequential_starting_point = target
            .map(FocusTarget::Element)
            .map(SequentialFocusStartingPoint::Target);
    }

    pub(crate) fn clear_local_focus_on_document_exit(&mut self, document: DomHandle) {
        if let Some(state) = self.document_focus_changes.get_mut(&document) {
            // Leaving the Document retains its sequential starting point and
            // the author focus changes tracked by its Navigation API.
            state.focused_area = None;
        }
    }

    pub(crate) fn clear_departed_focus_documents(&mut self, mut from: DomHandle, to: DomHandle) {
        let destination_chain =
            std::iter::successors(Some(to), |document| self.focus_parent_document(*document))
                .collect::<Vec<_>>();
        while !destination_chain.contains(&from) {
            self.clear_local_focus_on_document_exit(from);
            let Some(parent) = self.focus_parent_document(from) else {
                break;
            };
            from = parent;
        }
    }

    pub(crate) fn select_focused_document_viewport(&mut self, document: DomHandle) {
        self.set_focused_viewport_document(Some(document));
        self.note_document_focused_area(document, None);
        let frame = self.child_browsing_context_host_for_document_handle(document);
        self.mark_focus_changed(None, frame);
    }

    pub(crate) fn mark_focus_changed(
        &mut self,
        previous: Option<DomHandle>,
        next: Option<DomHandle>,
    ) {
        // Update the selected Document and its ancestors. The transition owns
        // clearing the previous Document's focus before publishing this chain.
        if let Some(handle) = next {
            let mut next = self
                .dom_host()
                .active_focus_target()
                .filter(|target| target.anchor() == handle)
                .unwrap_or(FocusTarget::Element(handle));
            while let Some(document) = self.dom_host().owner_document_handle(next.anchor()) {
                self.note_document_focused_area(document, Some(next));
                let Some(container) =
                    self.child_browsing_context_host_for_document_handle(document)
                else {
                    break;
                };
                next = FocusTarget::Element(container);
            }
        } else if let Some(document) =
            previous.and_then(|handle| self.dom_host().owner_document_handle(handle))
        {
            self.note_document_focused_area(document, None);
        }
        self.note_window_focus_changes();
    }

    pub(crate) fn window_endpoint_for_document(
        &self,
        document_handle: DomHandle,
    ) -> Option<PendingWindowMessageEndpoint> {
        if document_handle == self.document_handle() {
            return Some(PendingWindowMessageEndpoint::TopWindow);
        }
        if let Some(popup_id) = self.lightweight_popup_id_for_document_handle(document_handle) {
            return Some(PendingWindowMessageEndpoint::LightweightPopup(popup_id));
        }
        self.child_browsing_context_host_for_document_handle(document_handle)
            .map(PendingWindowMessageEndpoint::ChildWindow)
    }

    fn window_endpoint_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        endpoint: PendingWindowMessageEndpoint,
    ) -> Option<v8::Local<'s, v8::Context>> {
        let dispatch_scope = endpoint.dispatch_scope();
        let owner = self.current_window_execution_context_owner(dispatch_scope)?;
        let (_, context) = self.window_execution_context(scope, owner, dispatch_scope)?;
        Some(context)
    }

    pub(crate) fn scroll_window_endpoint_to(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        endpoint: PendingWindowMessageEndpoint,
        x: f64,
        y: f64,
    ) -> bool {
        if matches!(endpoint, PendingWindowMessageEndpoint::LightweightPopup(_)) {
            return false;
        }
        let Some(context) = self.window_endpoint_context(scope, endpoint) else {
            return false;
        };
        let target_scope = &mut v8::ContextScope::new(scope, context);
        crate::window_host::scroll_window_to(target_scope, self, x, y);
        true
    }
}
