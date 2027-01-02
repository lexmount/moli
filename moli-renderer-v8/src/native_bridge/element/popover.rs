use dom::ElementState;

use crate::document_runtime::DomHandle;
#[cfg(feature = "devtools")]
use crate::dom::forms::{ButtonTypeState, InputType};
use crate::dom::native::{Element, Node};
use crate::native_bridge::{WindowExecutionContextOwner, callback_value_dom_handle};
use crate::page_task_queue::{
    RendererPageElementToggleEventKind, RendererPageElementToggleEventState,
};
use crate::util::{throw_type_error, v8_string, v8str};

use super::super::node::{
    node_is_element, node_runtime_and_handle_from_args_or_detached,
    node_runtime_and_handle_from_object_or_detached,
};
use super::super::throw_dom_exception;
#[cfg(feature = "devtools")]
use super::focus::is_disabled_form_control;
use super::focus::{is_focusable, run_popover_focusing_steps, update_focus};
#[cfg(feature = "devtools")]
use super::forms::{
    form_associated_form_owner, is_valid_submit_button, normalized_command, popover_command_action,
};
use super::toggle_event::{
    construct_toggle_event_with_source, queue_element_toggle_event, toggle_event_source,
};
use super::{
    ClickEventSource, PageScriptHost, dispatch_public_event, remove_reflected_attribute,
    resolved_reflected_element_attribute_handle, set_reflected_attribute,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopoverStack {
    Auto,
    Hint,
}

#[derive(Default)]
pub(in crate::native_bridge) struct DocumentPopovers {
    auto: Vec<DomHandle>,
    hint: Vec<DomHandle>,
    hint_parent: Option<DomHandle>,
    showing: Option<DomHandle>,
    hiding: Vec<(DomHandle, HidePopover)>,
    close_watcher_owner: Option<WindowExecutionContextOwner>,
}

impl DocumentPopovers {
    fn stack(&self, kind: PopoverStack) -> &[DomHandle] {
        match kind {
            PopoverStack::Auto => &self.auto,
            PopoverStack::Hint => &self.hint,
        }
    }

    fn stack_mut(&mut self, kind: PopoverStack) -> &mut Vec<DomHandle> {
        match kind {
            PopoverStack::Auto => &mut self.auto,
            PopoverStack::Hint => &mut self.hint,
        }
    }

    fn kind(&self, handle: DomHandle) -> Option<PopoverStack> {
        [PopoverStack::Auto, PopoverStack::Hint]
            .into_iter()
            .find(|&kind| self.stack(kind).contains(&handle))
    }

    fn remove(&mut self, handle: DomHandle) {
        if let Some(kind) = self.kind(handle) {
            self.stack_mut(kind).retain(|&entry| entry != handle);
        }
        if self.hint_parent == Some(handle) || self.hint.is_empty() {
            self.hint_parent = None;
        }
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn retire_document_popovers(&mut self, document: DomHandle) {
        if let Some(retired) = self
            .dom_host_mut()
            .node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            retired.clear_popover_invokers();
        }
        let Some(state) = self.document_popovers.get_mut(&document) else {
            return;
        };
        let owner = state.close_watcher_owner.take();
        let open_popovers: Vec<_> = state.auto.iter().chain(&state.hint).copied().collect();
        if let Some(owner) = owner {
            self.remove_popover_close_watchers(owner, document, None);
        }
        // A retained element can still be closed after its Window is retired.
        // Keep the stack order until those popovers are hidden or removed.
        for handle in open_popovers {
            self.take_popover_focus_restore_target(handle);
        }
        discard_idle_popover_state(self, document);
    }

    pub(crate) fn hiding_popover_document(&self, handle: DomHandle) -> Option<DomHandle> {
        let document = self.dom_host().owner_document_handle(handle)?;
        let (target, options) = self.document_popovers.get(&document)?.hiding.last()?;
        (*target == handle && options.fire_events).then_some(document)
    }

    fn remove_popover_from_stack(&mut self, document: DomHandle, handle: DomHandle) {
        let Some(state) = self.document_popovers.get_mut(&document) else {
            return;
        };
        state.remove(handle);
        if let Some(owner) = state.close_watcher_owner {
            self.remove_popover_close_watchers(owner, document, Some(handle));
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn close_popover_from_close_watcher(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        handle: DomHandle,
    ) {
        if popover_is_open_in_document(unsafe { &*runtime_ptr }, document, handle) {
            let _ = hide_popover(scope, runtime_ptr, handle, None, HidePopover::DIRECT);
        }
    }
}

#[derive(Clone, Copy)]
struct HidePopover {
    restore_focus: bool,
    fire_events: bool,
    allow_missing_attribute: bool,
}

impl HidePopover {
    const DIRECT: Self = Self {
        restore_focus: true,
        fire_events: true,
        allow_missing_attribute: false,
    };
    const DISMISS: Self = Self {
        restore_focus: false,
        fire_events: true,
        allow_missing_attribute: false,
    };
    const SILENT: Self = Self {
        restore_focus: false,
        fire_events: false,
        allow_missing_attribute: false,
    };
}

enum PopoverValidityError {
    MissingAttribute,
    InvalidState,
}

impl PopoverValidityError {
    fn throw(self, scope: &mut v8::PinScope<'_, '_>) {
        match self {
            Self::MissingAttribute => throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "Popover methods require a popover attribute.",
            ),
            Self::InvalidState => throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "A showing popover must belong to its original document and cannot be modal.",
            ),
        }
    }
}

pub(super) fn effective_popover_state(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<&'static str> {
    let element = runtime.dom_host().element(handle)?;
    element.popover_state_for_attribute(element.attribute_ns("", "popover"))
}

fn popover_stack_kind(runtime: &PageScriptHost, handle: DomHandle) -> Option<PopoverStack> {
    match effective_popover_state(runtime, handle)? {
        "auto" => Some(PopoverStack::Auto),
        "hint" => Some(PopoverStack::Hint),
        _ => None,
    }
}

pub(super) fn popover_is_open(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    popover_is_showing(runtime, handle) && runtime.dom_host().is_connected(handle)
}

fn popover_is_showing(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .element(handle)
        .is_some_and(|element| element.popover_open())
}

fn ensure_popover_supported(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    throw_exceptions: bool,
) -> bool {
    if effective_popover_state(runtime, handle).is_some() {
        return true;
    }
    if throw_exceptions {
        PopoverValidityError::MissingAttribute.throw(scope);
    }
    false
}

fn ensure_popover_connected(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    if runtime.dom_host().is_connected(handle) {
        return true;
    }
    throw_dom_exception(
        scope,
        "InvalidStateError",
        11,
        "Popover methods require a connected element.",
    );
    false
}

fn can_show_popover(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    expected_document: Option<DomHandle>,
    throw_exceptions: bool,
) -> bool {
    if !ensure_popover_supported(scope, runtime, handle, throw_exceptions)
        || popover_is_showing(runtime, handle)
    {
        return false;
    }
    if expected_document.is_some_and(|document| {
        runtime.dom_host().is_connected(handle)
            && runtime.dom_host().owner_document_handle(handle) == Some(document)
            && runtime.document_is_fully_active(document)
            && !runtime
                .dom_host()
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(|element| element.dialog_modal())
    }) {
        return true;
    }
    if throw_exceptions {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "A popover must be connected to its original active document and cannot be modal.",
        );
    }
    false
}

pub(crate) fn dispatch_popover_show_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    source_handle: DomHandle,
) {
    let _ = set_popover_open_state(scope, runtime_ptr, target, true, Some(source_handle), false);
}

fn set_popover_open_state(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    open: bool,
    source: Option<DomHandle>,
    throw_exceptions: bool,
) -> bool {
    if open {
        show_popover(scope, runtime_ptr, handle, source, throw_exceptions);
    } else if let Err(error) = hide_popover(scope, runtime_ptr, handle, source, HidePopover::DIRECT)
        && throw_exceptions
    {
        error.throw(scope);
    }
    popover_is_open(unsafe { &*runtime_ptr }, handle)
}

fn show_popover(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    source: Option<DomHandle>,
    throw_exceptions: bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    let owner_document = runtime.dom_host().owner_document_handle(handle);
    if owner_document
        .and_then(|document| runtime.document_popovers.get(&document))
        .is_some_and(|state| state.showing.is_some() || !state.hiding.is_empty())
    {
        if throw_exceptions {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "A popover transition is already in progress in this document.",
            );
        }
        return;
    }
    if !can_show_popover(scope, runtime, handle, owner_document, throw_exceptions) {
        return;
    }
    let Some(document) = owner_document else {
        return;
    };
    unsafe { &mut *runtime_ptr }
        .document_popovers
        .entry(document)
        .or_default()
        .showing = Some(handle);
    show_popover_steps(
        scope,
        runtime_ptr,
        handle,
        document,
        source,
        throw_exceptions,
    );
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(state) = runtime.document_popovers.get_mut(&document) {
        state.showing = None;
    }
    discard_idle_popover_state(runtime, document);
}

fn show_popover_steps(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    document: DomHandle,
    source: Option<DomHandle>,
    throw_exceptions: bool,
) {
    // Focus navigation and stack membership still use the actual invoker.
    let event_source = toggle_event_source(unsafe { &*runtime_ptr }, handle, source);
    if !dispatch_popover_beforetoggle(scope, runtime_ptr, handle, true, event_source) {
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    if !can_show_popover(scope, runtime, handle, Some(document), throw_exceptions) {
        return;
    }
    let original_kind = popover_stack_kind(runtime, handle);
    let mut stack_kind = original_kind;
    let mut ancestor = None;
    if let Some(kind) = original_kind {
        ancestor = topmost_popover_ancestor(runtime, document, handle, source);
        if kind == PopoverStack::Auto
            && ancestor.is_some_and(|(_, kind)| kind == PopoverStack::Hint)
        {
            stack_kind = Some(PopoverStack::Hint);
        }
        let endpoint = ancestor.map(|(ancestor, _)| ancestor);
        hide_popover_stack_until(
            scope,
            runtime_ptr,
            document,
            endpoint,
            PopoverStack::Hint,
            HidePopover::DISMISS,
        );
        if stack_kind == Some(PopoverStack::Auto) {
            dismiss_unrelated_select_picker(unsafe { &mut *runtime_ptr }, document, handle, source);
            hide_popover_stack_until(
                scope,
                runtime_ptr,
                document,
                endpoint,
                PopoverStack::Auto,
                HidePopover::DISMISS,
            );
        }
        let runtime = unsafe { &*runtime_ptr };
        if popover_stack_kind(runtime, handle) != original_kind {
            if throw_exceptions {
                throw_dom_exception(
                    scope,
                    "InvalidStateError",
                    11,
                    "The popover mode changed while it was showing.",
                );
            }
            return;
        }
        if !can_show_popover(scope, runtime, handle, Some(document), throw_exceptions) {
            return;
        }
    }

    let runtime = unsafe { &mut *runtime_ptr };
    if !update_popover_visibility(runtime, handle, true, source) {
        return;
    }
    let mut previous_focus = None;
    if let Some(kind) = stack_kind {
        let owner = runtime.register_popover_close_watcher(document, handle);
        let state = runtime.document_popovers.entry(document).or_default();
        state.close_watcher_owner = owner;
        let first = state.auto.is_empty() && state.hint.is_empty();
        if let (PopoverStack::Hint, Some((parent, PopoverStack::Auto))) = (kind, ancestor)
            && state.auto.contains(&parent)
        {
            state.hint_parent = Some(parent);
        }
        state.stack_mut(kind).push(handle);
        if first {
            previous_focus = runtime
                .active_element_handle()
                .or_else(|| runtime.document_focus_fallback_handle());
        }
    }
    run_popover_focusing_steps(scope, runtime_ptr, handle);
    let runtime = unsafe { &mut *runtime_ptr };
    if previous_focus.is_some() && popover_is_open_in_document(runtime, document, handle) {
        runtime.set_popover_focus_restore_target(handle, previous_focus);
    }
    queue_popover_toggle(scope, runtime_ptr, handle, true, event_source);
}

fn hide_popover(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    source: Option<DomHandle>,
    mut options: HidePopover,
) -> Result<(), PopoverValidityError> {
    let runtime = unsafe { &mut *runtime_ptr };
    if !can_hide_popover(runtime, handle, None, options)? {
        return Ok(());
    }
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return Ok(());
    };
    let state = runtime.document_popovers.entry(document).or_default();
    if let Some((_, outer)) = state.hiding.iter().rfind(|(node, _)| *node == handle) {
        // A beforetoggle listener can finish the same hide synchronously.
        // Keep a dismissal from restoring focus over its new destination.
        options.fire_events = false;
        options.restore_focus &= outer.restore_focus;
    }
    state.hiding.push((handle, options));
    let result = hide_popover_steps(scope, runtime_ptr, document, handle, source, options);
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(state) = runtime.document_popovers.get_mut(&document) {
        let hidden = state.hiding.pop().map(|(node, _)| node);
        debug_assert_eq!(hidden, Some(handle));
    }
    discard_idle_popover_state(runtime, document);
    result
}

fn can_hide_popover(
    runtime: &PageScriptHost,
    handle: DomHandle,
    expected_document: Option<DomHandle>,
    options: HidePopover,
) -> Result<bool, PopoverValidityError> {
    if !options.allow_missing_attribute && effective_popover_state(runtime, handle).is_none() {
        return Err(PopoverValidityError::MissingAttribute);
    }
    let Some(element) = runtime
        .dom_host()
        .element(handle)
        .filter(|element| element.popover_open())
    else {
        return Ok(false);
    };
    let document_changed = expected_document
        .is_some_and(|document| runtime.dom_host().owner_document_handle(handle) != Some(document));
    if document_changed || element.dialog_modal() {
        return Err(PopoverValidityError::InvalidState);
    }
    Ok(true)
}

fn hide_popover_steps(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
    source: Option<DomHandle>,
    options: HidePopover,
) -> Result<(), PopoverValidityError> {
    hide_dependent_popovers(
        scope,
        runtime_ptr,
        document,
        handle,
        HidePopover {
            allow_missing_attribute: false,
            ..options
        },
    );
    if !can_hide_popover(unsafe { &*runtime_ptr }, handle, Some(document), options)? {
        return Ok(());
    }
    let source = toggle_event_source(unsafe { &*runtime_ptr }, handle, source);
    if options.fire_events {
        dispatch_popover_beforetoggle(scope, runtime_ptr, handle, false, source);
        if !can_hide_popover(unsafe { &*runtime_ptr }, handle, Some(document), options)? {
            return Ok(());
        }
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if update_popover_visibility(runtime, handle, false, None) {
        runtime.remove_popover_from_stack(document, handle);
        if options.fire_events {
            queue_popover_toggle(scope, runtime_ptr, handle, false, source);
        }
        if options.restore_focus {
            restore_popover_focus_if_needed(scope, runtime_ptr, handle);
        } else {
            unsafe { &mut *runtime_ptr }.take_popover_focus_restore_target(handle);
        }
    }
    Ok(())
}

fn popover_is_open_in_document(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> bool {
    popover_is_open(runtime, handle)
        && runtime.dom_host().owner_document_handle(handle) == Some(document)
}

fn hide_dependent_popovers(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
    options: HidePopover,
) {
    let Some(state) = (unsafe { &*runtime_ptr }).document_popovers.get(&document) else {
        return;
    };
    let hide_hint_stack = state.hint_parent == Some(handle);
    let kind = state.kind(handle);
    if hide_hint_stack || kind == Some(PopoverStack::Hint) {
        let endpoint = if hide_hint_stack { None } else { Some(handle) };
        hide_popover_stack_until(
            scope,
            runtime_ptr,
            document,
            endpoint,
            PopoverStack::Hint,
            options,
        );
    }
    if kind == Some(PopoverStack::Auto) {
        hide_popover_stack_until(
            scope,
            runtime_ptr,
            document,
            Some(handle),
            PopoverStack::Auto,
            options,
        );
    }
}

fn update_popover_visibility(
    runtime: &mut PageScriptHost,
    handle: DomHandle,
    open: bool,
    source: Option<DomHandle>,
) -> bool {
    let old_style_state = runtime.retained_current_element_state(handle);
    // The closing action may come from a different control. Only the item
    // that opened its own structural submenu changes its :open state.
    let dom = runtime.dom_host();
    let invoker = source
        .or_else(|| dom.popover_invoker(handle))
        .filter(|&item| dom.dom().submenu_for_invoker(item) == Some(handle))
        .map(|item| (item, runtime.retained_current_element_state(item)));
    let effects = runtime
        .dom_host_mut()
        .set_popover_open_with_source(handle, open, source);
    if !effects.did_change() {
        return false;
    }
    runtime.note_focus_state_changes(effects.style().focus_state_changes());
    #[cfg(feature = "devtools")]
    runtime.refresh_top_layer_pointer_states(handle);
    runtime.note_popover_open_change(handle, old_style_state);
    if let Some((item, old_state)) = invoker {
        runtime.note_element_state_style_activity_with_old_state(
            item,
            ElementState::OPEN,
            old_state,
        );
    }
    true
}

fn dispatch_popover_beforetoggle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    open: bool,
    source: Option<DomHandle>,
) -> bool {
    let (old_state, new_state) = RendererPageElementToggleEventState::transition(open);
    construct_toggle_event_with_source(
        scope,
        "beforetoggle",
        old_state.as_str(),
        new_state.as_str(),
        open,
        source,
    )
    .is_none_or(|event| dispatch_public_event(scope, runtime_ptr, handle, event).allows_default())
}

fn queue_popover_toggle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    open: bool,
    source: Option<DomHandle>,
) {
    let (old_state, new_state) = RendererPageElementToggleEventState::transition(open);
    queue_element_toggle_event(
        scope,
        runtime_ptr,
        RendererPageElementToggleEventKind::Popover,
        handle,
        old_state,
        new_state,
        source,
    );
}

fn discard_idle_popover_state(runtime: &mut PageScriptHost, document: DomHandle) {
    if runtime
        .document_popovers
        .get(&document)
        .is_some_and(|state| {
            state.auto.is_empty()
                && state.hint.is_empty()
                && state.showing.is_none()
                && state.hiding.is_empty()
        })
    {
        runtime.document_popovers.remove(&document);
    }
}

pub(crate) fn remove_popover_stack_entry(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.take_popover_focus_restore_target(handle);
    // Adoption can change nodeDocument before the removal effects are delivered.
    let document = runtime
        .document_popovers
        .iter()
        .find_map(|(document, state)| state.kind(handle).map(|_| *document));
    let Some(document) = document else {
        return;
    };
    hide_dependent_popovers(scope, runtime_ptr, document, handle, HidePopover::SILENT);
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.remove_popover_from_stack(document, handle);
    discard_idle_popover_state(runtime, document);
}

pub(crate) fn handle_popover_attribute_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    namespace: Option<&str>,
    local_name: &str,
    old_value: Option<&str>,
    new_value: Option<&str>,
) {
    if namespace.is_some() || !local_name.eq_ignore_ascii_case("popover") {
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    let Some(element) = runtime.dom_host().element(handle) else {
        return;
    };
    let old_type = element.popover_state_for_attribute(old_value);
    let new_type = element.popover_state_for_attribute(new_value);
    if old_type == new_type {
        return;
    }
    if popover_is_showing(runtime, handle) {
        let removed_during_show = new_type.is_none()
            && runtime
                .dom_host()
                .owner_document_handle(handle)
                .and_then(|document| runtime.document_popovers.get(&document))
                .is_some_and(|state| state.showing == Some(handle));
        let options = if removed_during_show {
            // Focus callbacks can remove the attribute before the opening
            // transition queues its toggle. Only that opening queues an event.
            HidePopover::SILENT
        } else {
            HidePopover::DIRECT
        };
        let _ = hide_popover(
            scope,
            runtime_ptr,
            handle,
            None,
            HidePopover {
                allow_missing_attribute: new_type.is_none(),
                ..options
            },
        );
    } else {
        remove_popover_stack_entry(scope, runtime_ptr, handle);
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if new_type.is_none() && effective_popover_state(runtime, handle).is_none() {
        runtime.clear_popover_toggle_task_tracker(scope, handle);
    }
}

fn restore_popover_focus_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let Some(restore_target) =
        (unsafe { &mut *runtime_ptr }).take_popover_focus_restore_target(handle)
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(active) = runtime.active_element_handle() else {
        return;
    };
    if !shadow_including_tree_contains(runtime, handle, active) {
        return;
    }
    let next = Some(restore_target).filter(|target| {
        runtime
            .dom_host()
            .node(*target)
            .is_some_and(Node::is_connected)
            && is_focusable(runtime, *target)
            && !shadow_including_tree_contains(runtime, handle, *target)
    });
    update_focus(scope, runtime_ptr, next);
}

fn shadow_including_tree_contains(
    runtime: &PageScriptHost,
    root: DomHandle,
    handle: DomHandle,
) -> bool {
    let mut current = handle;
    loop {
        if current == root {
            return true;
        }
        if let Some(parent) = runtime.dom_host().node(current).and_then(Node::parent_node) {
            current = parent;
            continue;
        }
        if runtime.dom_host().is_shadow_root(current)
            && let Some(host) = runtime.dom_host().shadow_root_host(current)
        {
            current = host;
            continue;
        }
        return false;
    }
}

fn popover_flat_tree_contains(
    runtime: &PageScriptHost,
    ancestor: DomHandle,
    handle: DomHandle,
) -> bool {
    std::iter::successors(Some(handle), |&node| {
        runtime.dom_host().flat_tree_parent(node)
    })
    .any(|node| node == ancestor)
}

// A base-select picker acts as an auto popover but has no author DOM node
// in the stack. Its slot contains the select's children except the button.
fn dismiss_unrelated_select_picker(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
    source: Option<DomHandle>,
) {
    let dom = runtime.dom_host();
    let Some(select) = dom.open_select_picker() else {
        return;
    };
    if dom.owner_document_handle(select) != Some(document)
        || !runtime.uses_base_select_picker(select)
    {
        return;
    }
    let button = dom
        .node(select)
        .and_then(|node| node.first_element_child(dom.dom()))
        .filter(|&child| dom.is_html_element_named(child, "button"));
    let in_picker = |node| {
        node != select
            && popover_flat_tree_contains(runtime, select, node)
            && !button.is_some_and(|button| popover_flat_tree_contains(runtime, button, node))
    };
    if !in_picker(handle) && !source.is_some_and(in_picker) {
        // Stack dismissal leaves focus to the incoming popover's focusing steps.
        runtime.hide_select_picker();
    }
}

fn topmost_popover_ancestor(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
    source: Option<DomHandle>,
) -> Option<(DomHandle, PopoverStack)> {
    let state = runtime.document_popovers.get(&document)?;
    for stack in [PopoverStack::Hint, PopoverStack::Auto] {
        if let Some(ancestor) = state.stack(stack).iter().rev().find(|&&candidate| {
            candidate != handle
                && popover_is_open_in_document(runtime, document, candidate)
                && (popover_flat_tree_contains(runtime, candidate, handle)
                    || source.is_some_and(|source| {
                        popover_flat_tree_contains(runtime, candidate, source)
                    }))
        }) {
            return Some((*ancestor, stack));
        }
    }
    None
}

fn hide_popover_stack_until(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    endpoint: Option<DomHandle>,
    stack: PopoverStack,
    options: HidePopover,
) {
    let stack_snapshot = |runtime: &PageScriptHost| {
        runtime
            .document_popovers
            .get(&document)
            .map(|state| state.stack(stack).to_vec())
            .unwrap_or_default()
    };
    let current = stack_snapshot(unsafe { &*runtime_ptr });
    let keep = endpoint
        .and_then(|endpoint| current.iter().position(|&handle| handle == endpoint))
        .map_or(0, |position| position + 1);
    if keep == current.len() {
        return;
    }
    let (remaining, dismissed) = current.split_at(keep);
    let mut hide_entry = |handle, options| {
        if unsafe { &*runtime_ptr }
            .dom_host()
            .owner_document_handle(handle)
            == Some(document)
        {
            let _ = hide_popover(scope, runtime_ptr, handle, None, options);
        }
    };
    for &handle in dismissed.iter().rev() {
        hide_entry(handle, options);
    }
    // Event handlers can mutate the tree during dismissal. Reconcile against the
    // original prefix without firing a second round of author callbacks.
    for handle in stack_snapshot(unsafe { &*runtime_ptr }).into_iter().rev() {
        if !remaining.contains(&handle) {
            hide_entry(
                handle,
                HidePopover {
                    fire_events: false,
                    ..options
                },
            );
        }
    }
}

pub(super) fn hide_popovers_for_dialog(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    dialog: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(dialog) else {
        return;
    };
    let endpoint =
        topmost_popover_ancestor(runtime, document, dialog, None).map(|(handle, _)| handle);
    dismiss_popovers_until(scope, runtime_ptr, document, endpoint);
}

fn dismiss_popovers_until(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    endpoint: Option<DomHandle>,
) {
    let endpoint_is_hint = endpoint.is_some_and(|handle| {
        (unsafe { &*runtime_ptr })
            .document_popovers
            .get(&document)
            .is_some_and(|state| state.kind(handle) == Some(PopoverStack::Hint))
    });
    hide_popover_stack_until(
        scope,
        runtime_ptr,
        document,
        endpoint,
        PopoverStack::Hint,
        HidePopover::DISMISS,
    );
    let auto_endpoint = if endpoint_is_hint {
        (unsafe { &*runtime_ptr })
            .document_popovers
            .get(&document)
            .and_then(|state| state.hint_parent)
    } else {
        endpoint
    };
    hide_popover_stack_until(
        scope,
        runtime_ptr,
        document,
        auto_endpoint,
        PopoverStack::Auto,
        HidePopover::DISMISS,
    );
}

#[cfg(feature = "devtools")]
pub(crate) fn light_dismiss_popovers_for_pointer_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event_name: &str,
    target: DomHandle,
    pointer_id: i32,
) {
    if !matches!(event_name, "pointerdown" | "pointerup" | "pointercancel") {
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let press = runtime.take_popover_press(pointer_id);
    if event_name == "pointercancel" {
        return;
    }
    let Some(document) = runtime.dom_host().owner_document_handle(target) else {
        return;
    };
    let Some(state) = runtime.document_popovers.get(&document) else {
        return;
    };
    if state.hint.is_empty() && state.auto.is_empty() {
        return;
    }

    let endpoint = topmost_clicked_popover(runtime, document, target, state);
    if event_name == "pointerdown" {
        runtime.record_popover_press(pointer_id, target, document, endpoint);
    } else if press.is_some_and(|press| press.document == document && press.endpoint == endpoint) {
        dismiss_popovers_until(scope, runtime_ptr, document, endpoint);
    }
}

#[cfg(feature = "devtools")]
fn topmost_clicked_popover(
    runtime: &PageScriptHost,
    document: DomHandle,
    target: DomHandle,
    state: &DocumentPopovers,
) -> Option<DomHandle> {
    let ancestors = || {
        std::iter::successors(Some(target), |&handle| {
            runtime.dom_host().flat_tree_parent(handle)
        })
    };
    let showing = |handle| {
        state.kind(handle).is_some() && popover_is_open_in_document(runtime, document, handle)
    };
    let clicked = ancestors().find(|&handle| showing(handle));
    let invoked = ancestors()
        .filter_map(|handle| popover_light_dismiss_invoker_target(runtime, handle))
        .find(|&handle| showing(handle) && popover_stack_kind(runtime, handle).is_some());

    // The hint stack is above the auto stack for light dismissal.
    state
        .hint
        .iter()
        .rev()
        .chain(state.auto.iter().rev())
        .copied()
        .find(|&handle| clicked == Some(handle) || invoked == Some(handle))
}

#[cfg(feature = "devtools")]
fn popover_light_dismiss_invoker_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    let element = runtime.dom_host().element(handle)?;
    let button = element.is_html_button();
    let menu_item = element.is_html_element("menuitem")
        && runtime.dom_host().dom().menu_item_owner(handle).is_some();
    let button_input = element.is_html_input()
        && matches!(
            element.input_type(),
            InputType::Button | InputType::Submit | InputType::Reset | InputType::Image
        );
    if !(button || button_input || menu_item) || is_disabled_form_control(runtime, handle) {
        return None;
    }
    if menu_item && let Some(list) = runtime.dom_host().dom().submenu_for_invoker(handle) {
        return Some(list);
    }
    let form_owner = form_associated_form_owner(runtime, handle);
    if (button || menu_item)
        && let Some(target) =
            resolved_reflected_element_attribute_handle(runtime, handle, "commandfor")
    {
        if form_owner.is_some() && element.button_type_state() != ButtonTypeState::Button {
            return None;
        }
        let command = normalized_command(runtime, handle);
        popover_command_action(&command, runtime.dom_host().element(target)?)?;
        return Some(target);
    }
    if menu_item || (form_owner.is_some() && is_valid_submit_button(runtime, handle)) {
        return None;
    }
    resolved_reflected_element_attribute_handle(runtime, handle, "popovertarget")
}

fn parse_popover_invocation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    allow_force: bool,
) -> Option<(Option<bool>, Option<DomHandle>)> {
    let value = args.get(0);
    if value.is_undefined() {
        return Some((None, None));
    }
    if value.is_boolean() {
        return Some((allow_force.then(|| value.boolean_value(scope)), None));
    }
    if !value.is_object() || value.is_null() {
        return Some((None, None));
    }
    let object = value.to_object(scope)?;
    let force = if allow_force {
        object
            .get(scope, v8str(scope, "force").into())
            .filter(|value| !value.is_undefined())
            .map(|value| value.boolean_value(scope))
    } else {
        None
    };
    let source_value = object.get(scope, v8str(scope, "source").into())?;
    let source = if source_value.is_undefined() {
        None
    } else if source_value.is_null() {
        throw_type_error(scope, "Popover source must be an Element.");
        return None;
    } else {
        let Some(handle) = callback_value_dom_handle(scope, source_value) else {
            throw_type_error(scope, "Popover source must be an Element.");
            return None;
        };
        Some(handle)
    };
    Some((force, source))
}

pub(in crate::native_bridge) fn node_popover_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    if !node_is_element(unsafe { &*runtime_ptr }, handle) {
        rv.set_undefined();
        return;
    }
    let Some(value) = unsafe { &*runtime_ptr }
        .dom_host()
        .dom()
        .find_attribute(handle, "popover")
        .map(|attribute| Element::canonical_popover_state(attribute.value()))
    else {
        rv.set_null();
        return;
    };
    let Some(value) = v8_string(scope, value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn node_popover_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let value = args.get(0);
    if value.is_null_or_undefined() {
        remove_reflected_attribute(scope, runtime_ptr, handle, "popover");
        return;
    }
    let Some(value) = value.to_string(scope) else {
        return;
    };
    let value = value.to_rust_string_lossy(scope);
    set_reflected_attribute(scope, runtime_ptr, handle, "popover", &value);
}

pub(in crate::native_bridge) fn node_show_popover_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let Some((_, source)) = parse_popover_invocation(scope, &args, false) else {
        rv.set_undefined();
        return;
    };
    show_popover(scope, runtime_ptr, handle, source, true);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn node_hide_popover_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let _ = set_popover_open_state(scope, runtime_ptr, handle, false, None, true);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn node_toggle_popover_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_bool(false);
        return;
    };
    let Some((force, source)) = parse_popover_invocation(scope, &args, true) else {
        rv.set_bool(false);
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let showing = popover_is_showing(runtime, handle);
    let next = force.unwrap_or(!showing);
    let hiding = showing && !next;
    if !ensure_popover_supported(scope, runtime, handle, true)
        || (!hiding && !ensure_popover_connected(scope, runtime, handle))
    {
        rv.set_bool(false);
        return;
    }
    let opened = set_popover_open_state(scope, runtime_ptr, handle, next, source, true);
    rv.set_bool(opened);
}

pub(super) fn popover_target_action(runtime: &PageScriptHost, invoker: DomHandle) -> &'static str {
    match runtime
        .dom_host()
        .dom()
        .find_attribute(invoker, "popovertargetaction")
        .map(|attribute| attribute.value())
    {
        Some(value) if value.eq_ignore_ascii_case("show") => "show",
        Some(value) if value.eq_ignore_ascii_case("hide") => "hide",
        _ => "toggle",
    }
}

pub(crate) fn perform_popover_invoker_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    invoker: DomHandle,
    event_target: DomHandle,
    source: ClickEventSource<'_>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) =
        resolved_reflected_element_attribute_handle(runtime, invoker, "popovertarget")
    else {
        return false;
    };
    if effective_popover_state(runtime, target).is_none() {
        return false;
    }
    let dom = runtime.dom_host();
    if target != invoker
        && dom.shadow_including_contains(target, event_target)
        && dom.shadow_including_contains(invoker, target)
    {
        return false;
    }
    let action = popover_target_action(runtime, invoker);
    apply_popover_invoker_action(scope, runtime_ptr, invoker, target, action, source);
    true
}

pub(super) fn dismiss_menu_after_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    menu: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    if runtime.dom_host().is_html_element_named(menu, "menulist") && popover_is_open(runtime, menu)
    {
        let _ = hide_popover(scope, runtime_ptr, menu, None, HidePopover::DIRECT);
    }
}

pub(in crate::native_bridge::element) fn apply_popover_invoker_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    invoker: DomHandle,
    target: DomHandle,
    action: &str,
    source: ClickEventSource<'_>,
) {
    let open = match action {
        "show" => true,
        "hide" => false,
        _ => !popover_is_open(unsafe { &*runtime_ptr }, target),
    };
    let _ = set_popover_open_state(scope, runtime_ptr, target, open, Some(invoker), false);
    if open && matches!(source, ClickEventSource::UserAgent) {
        super::focus::enter_open_menu(scope, runtime_ptr, invoker, target, false);
    }
}

pub(super) fn menu_invoker(runtime: &PageScriptHost, list: DomHandle) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    if !dom.is_html_element_named(list, "menulist") || !popover_is_open(runtime, list) {
        return None;
    }
    dom.popover_invoker(list)
}

pub(super) fn hide_menu_for_navigation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    list: DomHandle,
) {
    // Focus moves to the destination item instead of returning to the old trigger.
    let _ = hide_popover(scope, runtime_ptr, list, None, HidePopover::DISMISS);
}
