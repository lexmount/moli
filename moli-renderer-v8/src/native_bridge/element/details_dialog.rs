use dom::ElementState as StyloElementState;

use crate::{
    document_runtime::DomHandle,
    page_task_queue::{
        RendererPageElementToggleEventKind, RendererPageElementToggleEventState,
        RendererPageUserInteractionEventKind,
    },
    util::{v8_string, v8str},
    webidl,
};

use super::super::{
    PageScriptHost, node::node_runtime_and_handle_from_object_or_detached, throw_dom_exception,
};
use super::focus::focus_dialog_autofocus_target;
use super::popover::close_open_auto_popovers;
use super::reflection::set_dom_string_attribute_property_on_object;
use super::toggle_event::queue_element_toggle_event;
use super::{
    construct_simple_event, dispatch_public_event, html_element_getter_receiver,
    html_element_setter_receiver, property_dom_string_value, set_reflected_boolean_attribute,
};

pub(crate) fn queue_details_toggle_event_for_attribute_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    namespace: Option<&str>,
    local_name: &str,
    old_value: Option<&str>,
    new_value: Option<&str>,
) {
    if namespace.is_some()
        || !local_name.eq_ignore_ascii_case("open")
        || old_value.is_some() == new_value.is_some()
        || !unsafe { &*runtime_ptr }
            .dom_host()
            .is_html_element_named(handle, "details")
    {
        return;
    }
    let (old_state, new_state) = if new_value.is_some() {
        (
            RendererPageElementToggleEventState::Closed,
            RendererPageElementToggleEventState::Open,
        )
    } else {
        (
            RendererPageElementToggleEventState::Open,
            RendererPageElementToggleEventState::Closed,
        )
    };
    queue_element_toggle_event(
        scope,
        runtime_ptr,
        RendererPageElementToggleEventKind::Details,
        handle,
        old_state,
        new_state,
        None,
    );
}

pub(crate) fn queue_parser_details_toggle_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    if runtime.dom_host().is_html_element_named(handle, "details")
        && runtime.dom_host().has_attribute_ns(handle, None, "open")
    {
        queue_element_toggle_event(
            scope,
            runtime_ptr,
            RendererPageElementToggleEventKind::Details,
            handle,
            RendererPageElementToggleEventState::Closed,
            RendererPageElementToggleEventState::Open,
            None,
        );
    }
}

pub(crate) fn queue_parser_details_toggle_events_in_subtree(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
) {
    let mut stack = vec![root];
    while let Some(handle) = stack.pop() {
        queue_parser_details_toggle_event(scope, runtime_ptr, handle);
        let runtime = unsafe { &*runtime_ptr };
        stack.extend(runtime.dom_host().child_handles(handle));
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLDialogElement.close")]
struct DialogCloseArgs {
    return_value: Option<String>,
}

pub(super) fn main_summary_child(
    runtime: &PageScriptHost,
    details: DomHandle,
) -> Option<DomHandle> {
    runtime.dom_host().dom().main_summary_child(details)
}

pub(super) fn closed_details_child_participates(
    runtime: &PageScriptHost,
    details: DomHandle,
    child: DomHandle,
) -> bool {
    if !runtime.dom_host().is_html_element_named(details, "details")
        || runtime.dom_host().has_attribute_ns(details, None, "open")
    {
        return true;
    }
    main_summary_child(runtime, details) == Some(child)
}

pub(super) fn node_is_hidden_by_closed_details(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let mut branch = handle;
    while let Some(parent) = runtime.dom_host().parent_node(branch) {
        if !closed_details_child_participates(runtime, parent, branch) {
            return true;
        }
        branch = parent;
    }
    false
}

pub(super) fn closed_details_ancestors_to_reveal(
    runtime: &PageScriptHost,
    target: DomHandle,
) -> Vec<DomHandle> {
    let mut ancestors = Vec::new();
    let mut branch = target;
    while let Some(parent) = details_reveal_flat_tree_parent(runtime, branch) {
        if runtime.dom_host().is_html_element_named(parent, "details")
            && !runtime.dom_host().has_attribute_ns(parent, None, "open")
            && main_summary_child(runtime, parent) != Some(branch)
        {
            ancestors.push(parent);
        }
        branch = parent;
    }
    ancestors
}

fn details_reveal_flat_tree_parent(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    if let Some(slot) = runtime.dom_host().assigned_slot_for_node(handle) {
        return Some(slot);
    }
    let parent = runtime.dom_host().parent_node(handle)?;
    if runtime.dom_host().is_shadow_root(parent) {
        return runtime.dom_host().shadow_root_host(parent);
    }
    if runtime.dom_host().is_html_element_named(parent, "slot")
        && !runtime
            .dom_host()
            .assigned_nodes_for_slot_with_options(parent, false)
            .is_empty()
    {
        return None;
    }
    if runtime.dom_host().shadow_root_handle(parent).is_some()
        && runtime
            .dom_host()
            .node(handle)
            .is_some_and(|node| node.is_element() || node.is_text())
    {
        return None;
    }
    Some(parent)
}

fn main_summary_details_handle(runtime: &PageScriptHost, summary: DomHandle) -> Option<DomHandle> {
    let summary_element = runtime
        .dom_host()
        .node(summary)
        .and_then(|node| node.as_element())?;
    if !summary_element.is_html_element("summary") {
        return None;
    }
    let details = runtime.dom_host().parent_node(summary)?;
    (main_summary_child(runtime, details) == Some(summary)).then_some(details)
}

pub(super) fn perform_summary_click_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let is_summary = runtime
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .is_some_and(|element| element.is_html_element("summary"));
    if !is_summary {
        return false;
    }
    let Some(details) = main_summary_details_handle(runtime, handle) else {
        return true;
    };
    let was_open = runtime.dom_host().has_attribute_ns(details, None, "open");
    unsafe { &mut *runtime_ptr }
        .set_reflected_boolean_attribute_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            details,
            "open",
            !was_open,
        );
    true
}

fn dialog_runtime_and_handle_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    node_runtime_and_handle_from_object_or_detached(scope, object)
}

fn dialog_boolean_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, object) else {
        rv.set_undefined();
        return;
    };
    rv.set_bool(
        (unsafe { &*runtime_ptr })
            .dom_host()
            .has_attribute_ns(handle, None, name),
    );
}

fn dialog_set_open_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    open: bool,
    modal: bool,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, object) else {
        return;
    };
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, open, modal);
}

fn dialog_set_open_state_for_handle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    open: bool,
    modal: bool,
) {
    set_reflected_boolean_attribute(scope, runtime_ptr, handle, "open", open);
    let runtime = unsafe { &mut *runtime_ptr };
    let old_state = runtime.retained_current_element_state(handle);
    let effects = runtime
        .dom_host_mut()
        .set_dialog_modal_effects(handle, open && modal);
    if effects.did_change() {
        runtime.note_focus_state_changes(effects.style().focus_state_changes());
        runtime.note_element_state_style_activity_with_old_state(
            handle,
            StyloElementState::MODAL,
            old_state,
        );
    }
}

fn dialog_is_modal(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .is_some_and(|element| element.dialog_modal())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogClosedBy {
    Any,
    CloseRequest,
    None,
}

impl DialogClosedBy {
    fn for_dialog(runtime: &PageScriptHost, handle: DomHandle) -> Self {
        let value = runtime
            .dom_host()
            .get_attribute_ns(handle, None, "closedby");
        match value.as_deref() {
            Some(value) if value.eq_ignore_ascii_case("any") => Self::Any,
            Some(value) if value.eq_ignore_ascii_case("closerequest") => Self::CloseRequest,
            Some(value) if value.eq_ignore_ascii_case("none") => Self::None,
            _ if dialog_is_modal(runtime, handle) => Self::CloseRequest,
            _ => Self::None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::CloseRequest => "closerequest",
            Self::None => "none",
        }
    }
}

pub(super) fn dialog_closed_by_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, args.this())
    else {
        return;
    };
    let closed_by = DialogClosedBy::for_dialog(unsafe { &*runtime_ptr }, handle);
    rv.set(v8str(scope, closed_by.as_str()).into());
}

pub(super) fn dialog_closed_by_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_dom_string_attribute_property_on_object(
        scope,
        args.this(),
        "closedby",
        args.get(0),
        "HTMLDialogElement",
        "closedBy",
    );
}

pub(super) fn details_open_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_element_getter_receiver(scope, args.this(), "HTMLDetailsElement", "open", "details")
    else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(
        (unsafe { &*runtime_ptr })
            .dom_host()
            .has_attribute_ns(handle, None, "open"),
    );
}

pub(super) fn details_open_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_element_setter_receiver(scope, args.this(), "HTMLDetailsElement", "open", "details")
    else {
        rv.set_undefined();
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        "open",
        args.get(0).boolean_value(scope),
    );
    rv.set_undefined();
}

pub(super) fn dialog_open_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    dialog_boolean_attribute_getter(scope, args.this(), "open", rv);
}

pub(super) fn dialog_open_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    dialog_set_open_state(scope, args.this(), args.get(0).boolean_value(scope), false);
    rv.set_undefined();
}

pub(super) fn dialog_return_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let value = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .map(|element| element.dialog_return_value())
        .unwrap_or_default();
    let Some(value) = v8_string(scope, value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(super) fn dialog_return_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) =
        property_dom_string_value(scope, args.get(0), "HTMLDialogElement", "returnValue")
    else {
        return;
    };
    let _ = unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .set_dialog_return_value(handle, &value);
    rv.set_undefined();
}

pub(super) fn dialog_show_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if runtime.dom_host().has_attribute_ns(handle, None, "open") {
        if dialog_is_modal(runtime, handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The dialog is already open as a modal dialog.",
            );
        }
        return;
    }
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, true, false);
    close_open_auto_popovers(scope, runtime_ptr, handle, None);
    focus_dialog_autofocus_target(scope, runtime_ptr, handle);
}

pub(super) fn dialog_show_modal_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if runtime.dom_host().has_attribute_ns(handle, None, "open") {
        if !dialog_is_modal(runtime, handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The dialog is already open as a non-modal dialog.",
            );
        }
        return;
    }
    if !runtime.dom_host().is_connected(handle) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The dialog is not connected to a fully active document.",
        );
        return;
    }
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, true, true);
    close_open_auto_popovers(scope, runtime_ptr, handle, None);
    focus_dialog_autofocus_target(scope, runtime_ptr, handle);
}

pub(super) fn dialog_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let object = args.this();
    let Some(parsed) = webidl::parse_args::<DialogCloseArgs>(scope, &args) else {
        return;
    };
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, object) else {
        return;
    };
    close_dialog_element(scope, runtime_ptr, handle, parsed.return_value.as_deref());
}

pub(in crate::native_bridge::element) fn close_dialog_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    return_value: Option<&str>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "dialog")
        || !runtime.dom_host().has_attribute_ns(handle, None, "open")
    {
        return false;
    }

    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, false, false);
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(return_value) = return_value {
        let _ = runtime
            .dom_host_mut()
            .set_dialog_return_value(handle, return_value);
    }
    queue_dialog_close_event(scope, runtime, handle);
    true
}

fn queue_dialog_close_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    handle: DomHandle,
) {
    let _ = runtime.queue_user_interaction_event_task(
        scope,
        RendererPageUserInteractionEventKind::DialogClose,
        handle,
    );
}

struct DialogCloseRequest {
    document: DomHandle,
    dialog: DomHandle,
    opening: u64,
}

impl DialogCloseRequest {
    fn new(runtime: &PageScriptHost, document: DomHandle, dialog: DomHandle) -> Option<Self> {
        let opening = runtime.dom_host().dialog_opening(document, dialog)?;
        Some(Self {
            document,
            dialog,
            opening,
        })
    }

    fn is_active(&self, runtime: &PageScriptHost) -> bool {
        runtime.document_is_fully_active(self.document)
            && runtime
                .dom_host()
                .dialog_opening(self.document, self.dialog)
                == Some(self.opening)
    }

    fn dispatch(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        allowed: impl Fn(DialogClosedBy) -> bool,
    ) {
        let runtime = unsafe { &*runtime_ptr };
        if !self.is_active(runtime) || !allowed(DialogClosedBy::for_dialog(runtime, self.dialog)) {
            return;
        }
        let Some(cancel_event) = construct_simple_event(scope, "cancel", false, true, false) else {
            return;
        };
        let outcome = dispatch_public_event(scope, runtime_ptr, self.dialog, cancel_event);
        let runtime = unsafe { &*runtime_ptr };
        // A listener can close the dialog and start a different opening.
        if outcome.allows_default()
            && self.is_active(runtime)
            && allowed(DialogClosedBy::for_dialog(runtime, self.dialog))
        {
            close_dialog_element(scope, runtime_ptr, self.dialog, None);
        }
    }
}

/// Default action for a trusted `keydown` on Escape: request closure of the
/// topmost open modal dialog. A cancelable, non-bubbling
/// `cancel` event is fired at the dialog, and the dialog closes unless the
/// event is canceled (or the keydown itself was prevented, which the caller
/// already checks).
pub(crate) fn perform_dialog_escape_default_action_for_dispatched_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event: v8::Local<'_, v8::Object>,
    document: DomHandle,
) {
    if event_string_property(scope, event, "key").as_deref() != Some("Escape") {
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    let Some(dialog) = runtime
        .dom_host()
        .active_modal_dialog_for_document(document)
    else {
        return;
    };
    if let Some(request) = DialogCloseRequest::new(runtime, document, dialog) {
        request.dispatch(scope, runtime_ptr, |policy| policy != DialogClosedBy::None);
    }
}

#[cfg(feature = "devtools")]
pub(crate) fn light_dismiss_dialogs_for_pointer_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event_name: &str,
    target: DomHandle,
    pointer_id: i32,
    point: (f64, f64),
) {
    if !matches!(event_name, "pointerdown" | "pointerup" | "pointercancel") {
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(target) else {
        return;
    };
    if event_name == "pointercancel" {
        runtime
            .dom_host_mut()
            .take_dialog_pointer_press(document, pointer_id);
        return;
    }
    let Some(dialog) = runtime.dom_host().last_open_dialog(document) else {
        return;
    };
    let clicked = nearest_clicked_dialog(runtime, document, target, point);
    if event_name == "pointerdown" {
        runtime
            .dom_host_mut()
            .record_dialog_pointer_press(document, pointer_id, clicked);
    } else if runtime
        .dom_host_mut()
        .take_dialog_pointer_press(document, pointer_id)
        == Some(clicked)
        && clicked != Some(dialog)
        && let Some(request) = DialogCloseRequest::new(runtime, document, dialog)
    {
        request.dispatch(scope, runtime_ptr, |policy| policy == DialogClosedBy::Any);
    }
}

#[cfg(feature = "devtools")]
fn nearest_clicked_dialog(
    runtime: &PageScriptHost,
    document: DomHandle,
    target: DomHandle,
    (x, y): (f64, f64),
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    if dom.dialog_opening(document, target).is_some()
        && dialog_is_modal(runtime, target)
        && let Ok(rect) = super::geometry::read_bounding_client_rect(runtime, target)
        && (x < rect.left || x > rect.right || y < rect.top || y > rect.bottom)
    {
        // Hit testing retargets the backdrop to its modal dialog.
        return None;
    }
    std::iter::successors(Some(target), |&handle| dom.flat_tree_parent(handle))
        .find(|&handle| dom.dialog_opening(document, handle).is_some())
}

fn event_string_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    name: &str,
) -> Option<String> {
    let key = v8_string(scope, name)?;
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, key.into())
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .map(|value| value.to_rust_string_lossy(scope))
}
