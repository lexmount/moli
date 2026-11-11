use crate::{
    document_runtime::DomHandle,
    page_task_queue::{
        RendererPageElementToggleEventKind, RendererPageElementToggleEventState,
        RendererPageUserInteractionEventKind,
    },
    util::{v8_string, v8str},
    webidl,
};
use dom::ElementState as StyloElementState;
use moli_selector::stylo_flat_tree_heading_descendants;

use super::super::{
    PageScriptHost, node::node_runtime_and_handle_from_object_or_detached, throw_dom_exception,
};
use super::focus::{
    apply_modal_dialog_focus_fixup, remember_dialog_previously_focused_element,
    restore_dialog_focus_after_close, run_dialog_focusing_steps,
};
use super::popover::{close_open_auto_popovers, popover_is_open};
use super::reflection::set_dom_string_attribute_property_on_object;
use super::toggle_event::{construct_toggle_event_with_source, queue_element_toggle_event};
use super::{
    construct_simple_event, dispatch_public_event, has_reflected_attribute,
    html_element_getter_receiver, html_element_setter_receiver, property_dom_string_value,
    reflected_attribute, set_reflected_boolean_attribute,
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
        && has_reflected_attribute(runtime, handle, "open")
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

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLDialogElement.requestClose")]
struct DialogRequestCloseArgs {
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
        || has_reflected_attribute(runtime, details, "open")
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
            && !has_reflected_attribute(runtime, parent, "open")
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
    let was_open = has_reflected_attribute(runtime, details, "open");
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
    rv.set_bool(has_reflected_attribute(
        unsafe { &*runtime_ptr },
        handle,
        name,
    ));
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
    let _ = set_dialog_modal_state(runtime_ptr, handle, open && modal);
}

fn dispatch_dialog_toggle_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    opening: bool,
    as_modal: bool,
    source: Option<DomHandle>,
) -> bool {
    let (old_state, new_state) = if opening {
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
    if let Some(event) = construct_toggle_event_with_source(
        scope,
        "beforetoggle",
        old_state.as_str(),
        new_state.as_str(),
        opening,
        source,
    ) {
        let outcome = dispatch_public_event(scope, runtime_ptr, handle, event);
        if opening && !outcome.allows_default() {
            return false;
        }
    }
    let runtime = unsafe { &*runtime_ptr };
    if has_reflected_attribute(runtime, handle, "open") == opening
        || (as_modal
            && (!runtime.dom_host().is_connected(handle) || popover_is_open(runtime, handle)))
    {
        return false;
    }
    queue_element_toggle_event(
        scope,
        runtime_ptr,
        RendererPageElementToggleEventKind::Dialog,
        handle,
        old_state,
        new_state,
        source,
    );
    true
}

fn set_dialog_modal_state(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    modal: bool,
) -> bool {
    let old_heading_states = {
        let runtime = unsafe { &*runtime_ptr };
        stylo_flat_tree_heading_descendants(runtime.dom_host(), handle)
            .into_iter()
            .map(|heading| (heading, runtime.retained_current_element_state(heading)))
            .collect::<Vec<_>>()
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let old_state = runtime.retained_current_element_state(handle);
    let effects = runtime
        .dom_host_mut()
        .set_dialog_modal_effects(handle, modal);
    if !effects.did_change() {
        return false;
    }
    runtime.note_focus_state_changes(effects.style().focus_state_changes());
    runtime.note_element_state_style_activity_with_old_state(
        handle,
        StyloElementState::MODAL,
        old_state,
    );
    for (heading, old_state) in old_heading_states {
        runtime.note_element_state_style_activity_with_old_state(
            heading,
            StyloElementState::HEADING_LEVEL_BITS,
            old_state,
        );
    }
    true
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
    rv.set_bool(has_reflected_attribute(
        unsafe { &*runtime_ptr },
        handle,
        "open",
    ));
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
    if has_reflected_attribute(runtime, handle, "open") {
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
    if !dispatch_dialog_toggle_events(scope, runtime_ptr, handle, true, false, None) {
        return;
    }
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, true, false);
    remember_dialog_previously_focused_element(runtime_ptr, handle);
    close_open_auto_popovers(scope, runtime_ptr, handle, None);
    run_dialog_focusing_steps(scope, runtime_ptr, handle);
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
    show_modal_dialog(scope, runtime_ptr, handle, None);
}

fn dialog_is_in_active_document(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime.dom_host().is_connected(handle)
        && runtime
            .dom_host()
            .owner_document_handle(handle)
            .is_some_and(|document| runtime.document_is_fully_active(document))
}

fn show_modal_dialog(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    source: Option<DomHandle>,
) {
    let runtime = unsafe { &*runtime_ptr };
    if has_reflected_attribute(runtime, handle, "open") {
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
    if !dialog_is_in_active_document(runtime, handle) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The dialog is not connected to a fully active document.",
        );
        return;
    }
    if popover_is_open(runtime, handle) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The dialog is already open as a popover.",
        );
        return;
    }
    if !dispatch_dialog_toggle_events(scope, runtime_ptr, handle, true, true, source) {
        return;
    }
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, true, true);
    remember_dialog_previously_focused_element(runtime_ptr, handle);
    close_open_auto_popovers(scope, runtime_ptr, handle, None);
    apply_modal_dialog_focus_fixup(scope, runtime_ptr, handle);
    run_dialog_focusing_steps(scope, runtime_ptr, handle);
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
    close_dialog_element(
        scope,
        runtime_ptr,
        handle,
        parsed.return_value.as_deref(),
        None,
    );
}

pub(super) fn dialog_request_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let object = args.this();
    let Some(parsed) = webidl::parse_args::<DialogRequestCloseArgs>(scope, &args) else {
        return;
    };
    let Ok((runtime_ptr, handle)) = dialog_runtime_and_handle_from_object(scope, object) else {
        return;
    };
    request_close_dialog(
        scope,
        runtime_ptr,
        handle,
        parsed.return_value.as_deref(),
        None,
    );
}

fn request_close_dialog(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    return_value: Option<&str>,
    source: Option<DomHandle>,
) {
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "dialog")
        || !has_reflected_attribute(runtime, handle, "open")
        || !dialog_is_in_active_document(runtime, handle)
    {
        return;
    }
    let Some(event) = construct_simple_event(scope, "cancel", false, true, false) else {
        return;
    };
    if !unsafe { &mut *runtime_ptr }.begin_dialog_request_close(handle) {
        return;
    }
    let allows_close = dispatch_public_event(scope, runtime_ptr, handle, event).allows_default();
    if allows_close {
        close_dialog_element(scope, runtime_ptr, handle, return_value, source);
    }
    unsafe { &mut *runtime_ptr }.end_dialog_request_close(handle);
}

pub(super) fn run_dialog_command_steps(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    source: DomHandle,
    command: &str,
) {
    let runtime = unsafe { &*runtime_ptr };
    if popover_is_open(runtime, handle) {
        return;
    }
    let is_open = has_reflected_attribute(runtime, handle, "open");
    match command {
        "show-modal" if !is_open => show_modal_dialog(scope, runtime_ptr, handle, Some(source)),
        "close" | "request-close" if is_open => {
            let value = reflected_attribute(runtime, source, "value");
            if command == "close" {
                close_dialog_element(scope, runtime_ptr, handle, value.as_deref(), Some(source));
            } else {
                request_close_dialog(scope, runtime_ptr, handle, value.as_deref(), Some(source));
            }
        }
        _ => {}
    }
}

pub(in crate::native_bridge::element) fn close_dialog_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    return_value: Option<&str>,
    source: Option<DomHandle>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "dialog")
        || !has_reflected_attribute(runtime, handle, "open")
    {
        return false;
    }

    if !dispatch_dialog_toggle_events(scope, runtime_ptr, handle, false, false, source) {
        return false;
    }
    let was_modal = dialog_is_modal(unsafe { &*runtime_ptr }, handle);
    dialog_set_open_state_for_handle(scope, runtime_ptr, handle, false, false);
    if let Some(return_value) = return_value {
        let _ = unsafe { &mut *runtime_ptr }
            .dom_host_mut()
            .set_dialog_return_value(handle, return_value);
    }
    restore_dialog_focus_after_close(scope, runtime_ptr, handle, was_modal);
    let runtime = unsafe { &mut *runtime_ptr };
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
    fn new(runtime: &PageScriptHost, document: DomHandle) -> Option<Self> {
        let dialog = runtime
            .dom_host()
            .active_modal_dialog_for_document(document)?;
        let opening = runtime
            .dom_host()
            .node(dialog)?
            .as_element()?
            .dialog_modal_generation();
        Some(Self {
            document,
            dialog,
            opening,
        })
    }

    fn is_active(&self, runtime: &PageScriptHost) -> bool {
        runtime.dom_host().is_connected(self.dialog)
            && runtime.dom_host().owner_document_handle(self.dialog) == Some(self.document)
            && runtime
                .dom_host()
                .node(self.dialog)
                .and_then(|node| node.as_element())
                .is_some_and(|element| {
                    element.dialog_modal()
                        && element.has_attribute("open")
                        && element.dialog_modal_generation() == self.opening
                })
    }

    fn is_enabled(&self, runtime: &PageScriptHost) -> bool {
        DialogClosedBy::for_dialog(runtime, self.dialog) != DialogClosedBy::None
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
    let Some(request) = DialogCloseRequest::new(unsafe { &*runtime_ptr }, document) else {
        return;
    };
    if !request.is_enabled(unsafe { &*runtime_ptr }) {
        return;
    }
    let Some(cancel_event) = construct_simple_event(scope, "cancel", false, true, false) else {
        return;
    };
    let outcome = dispatch_public_event(scope, runtime_ptr, request.dialog, cancel_event);
    // A cancel listener can destroy the original opening and start a new one.
    // That new opening does not belong to this close request.
    if outcome.allows_default()
        && request.is_active(unsafe { &*runtime_ptr })
        && request.is_enabled(unsafe { &*runtime_ptr })
    {
        close_dialog_element(scope, runtime_ptr, request.dialog, None, None);
    }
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
