#[cfg(feature = "devtools")]
mod devtools;
#[cfg(feature = "devtools")]
pub(crate) use devtools::{
    accepts_drop_default_action, activate_handle_after_pointer_release,
    perform_auxiliary_link_default_action, perform_drop_default_action,
};

use crate::context_bootstrap::selection_value_for_window;
use crate::dom::{
    forms::{ButtonTypeState, InputType},
    native::{Element, FragmentTarget, Node, select_display_size},
};
use crate::util::{
    call_object_method, node_wrapper_from_handle, object_number_property,
    object_property_as_object, utf16_len, utf16_replace_units_range_lossy, utf16_units, v8_string,
    v8str,
};
use crate::{
    RendererInputDispatchOutcome, RendererPendingDownloadActivation,
    RendererPendingFileChooserActivation, RendererPopupDisposition,
    document_runtime::{DomHandle, EventTargetHandle},
    frame_owner_model::DocumentId,
    native_bridge::context_host::{ChildBrowsingContextBootstrap, LocationNavigationSource},
    native_bridge::{CurrentInputEvent, InputNavigationPolicy, navigation_policy_from_event},
    runtime::{RendererDocumentLifecycleIdentity, RendererNavigationInitiator},
};
use moli_page_types::NavigationHistoryMutation;

use super::super::super::PageScriptHost;
use super::super::forms::{
    FormAssociatedResetCallbackTiming, apply_input_step, dispatch_form_reset_event,
    is_dialog_command, normalized_button_command, number_step_direction, popover_command_action,
    reset_form_default_action,
};
use super::super::url_attributes::parsed_hyperlink_url;
use super::super::{
    ClickEventSource, InputEventCoordinates, NodePublicEventDispatchOutcome, TextEditInputType,
    closed_details_ancestors_to_reveal, construct_click_event, construct_command_event,
    construct_input_event, construct_simple_event, contenteditable_editing_host,
    dispatch_beforeinput, dispatch_public_event, element_attribute, element_has_attribute,
    form_associated_form_owner, is_disabled_form_control, is_focusable, is_valid_submit_button,
    label_activation_control_handle, perform_popover_invoker_default_action,
    perform_summary_click_default_action, resolved_reflected_element_attribute_handle,
    scroll_document_to_start, scroll_node_into_view_at_start, set_reflected_boolean_attribute,
    submit_form_with_submit_event, update_focus,
};
use super::targets::{
    SpecialBrowsingContextTarget, browsing_context_window_for_dispatch_scope,
    form_navigation_target_document, named_iframe_target_handle_for_navigation,
    navigate_hyperlink_source_browsing_context, navigate_hyperlink_target_browsing_context,
    navigate_target_browsing_context, queue_top_level_location_navigation,
};

fn call_node_contains(
    scope: &mut v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    candidate: v8::Local<'_, v8::Object>,
) -> bool {
    let Some(contains) = target.get(scope, v8str(scope, "contains").into()) else {
        return false;
    };
    let Ok(contains) = v8::Local::<v8::Function>::try_from(contains) else {
        return false;
    };
    moli_v8_util::js::pending::call(scope, contains, target.into(), &[candidate.into()])
        .is_ok_and(|value| value.boolean_value(scope))
}

fn window_selection<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    selection_value_for_window(scope, global)
}

fn collapse_selection_to(
    scope: &mut v8::PinScope<'_, '_>,
    selection: v8::Local<'_, v8::Object>,
    node: v8::Local<'_, v8::Object>,
    offset: u32,
) {
    let Some(collapse) = selection.get(scope, v8str(scope, "collapse").into()) else {
        return;
    };
    let Ok(collapse) = v8::Local::<v8::Function>::try_from(collapse) else {
        return;
    };
    let offset = v8::Integer::new_from_unsigned(scope, offset);
    let _ = moli_v8_util::js::pending::call(
        scope,
        collapse,
        selection.into(),
        &[node.into(), offset.into()],
    );
}

fn selected_text_node_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, usize, usize)> {
    let anchor_node = selection.get(scope, v8str(scope, "anchorNode").into())?;
    let focus_node = selection.get(scope, v8str(scope, "focusNode").into())?;
    if anchor_node.is_null_or_undefined()
        || focus_node.is_null_or_undefined()
        || !anchor_node.strict_equals(focus_node)
    {
        return None;
    }
    let node = v8::Local::<v8::Object>::try_from(anchor_node).ok()?;
    if object_number_property(scope, node, "nodeType")? as u32 != 3 {
        return None;
    }
    if !call_node_contains(scope, target, node) {
        return None;
    }
    let anchor_offset = object_number_property(scope, selection, "anchorOffset")?;
    let focus_offset = object_number_property(scope, selection, "focusOffset")?;
    if !anchor_offset.is_finite()
        || !focus_offset.is_finite()
        || anchor_offset < 0.0
        || focus_offset < 0.0
    {
        return None;
    }
    // Selection offsets address UTF-16 code units, including within text nodes.
    let start = anchor_offset.min(focus_offset) as usize;
    let end = anchor_offset.max(focus_offset) as usize;
    Some((node, start, end))
}

fn replace_text_node_range(
    scope: &mut v8::PinScope<'_, '_>,
    node: v8::Local<'_, v8::Object>,
    start: usize,
    end: usize,
    replacement_text: &str,
) -> bool {
    let value = node
        .get(scope, v8str(scope, "textContent").into())
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let next = utf16_replace_units_range_lossy(
        &utf16_units(&value),
        start,
        end.saturating_sub(start),
        &utf16_units(replacement_text),
    );
    let Some(next_value) = v8_string(scope, &next) else {
        return false;
    };
    node.set(scope, v8str(scope, "textContent").into(), next_value.into())
        .unwrap_or(false)
}

fn selected_dom_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if object_number_property(scope, selection, "rangeCount")? < 1.0 {
        return None;
    }
    let anchor_node = object_property_as_object(scope, selection, "anchorNode")?;
    let focus_node = object_property_as_object(scope, selection, "focusNode")?;
    if !call_node_contains(scope, target, anchor_node)
        || !call_node_contains(scope, target, focus_node)
    {
        return None;
    }
    let zero = v8::Integer::new_from_unsigned(scope, 0);
    call_object_method(scope, selection, "getRangeAt", &[zero.into()])
        .and_then(|range| v8::Local::<v8::Object>::try_from(range).ok())
}

fn create_text_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let document = object_property_as_object(scope, global, "document")?;
    let text = v8_string(scope, text)?;
    call_object_method(scope, document, "createTextNode", &[text.into()])
        .and_then(|node| v8::Local::<v8::Object>::try_from(node).ok())
}

fn is_text_node(scope: &mut v8::PinScope<'_, '_>, node: v8::Local<'_, v8::Object>) -> bool {
    object_number_property(scope, node, "nodeType") == Some(3.0)
}

fn text_insertion_target_at_range_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, u32)> {
    let container = object_property_as_object(scope, range, "startContainer")?;
    let offset = object_number_property(scope, range, "startOffset")?;
    if !offset.is_finite() || offset < 0.0 || offset > u32::MAX as f64 {
        return None;
    }
    let offset = offset as u32;
    if is_text_node(scope, container) {
        return Some((container, offset));
    }

    let child_nodes = object_property_as_object(scope, container, "childNodes")?;
    let child_count = object_number_property(scope, child_nodes, "length")? as u32;
    if offset < child_count {
        let next = child_nodes.get_index(scope, offset)?;
        let next = v8::Local::<v8::Object>::try_from(next).ok()?;
        if is_text_node(scope, next) {
            return Some((next, 0));
        }
    }
    if offset == 0 || offset > child_count {
        return None;
    }
    let previous = child_nodes.get_index(scope, offset - 1)?;
    let previous = v8::Local::<v8::Object>::try_from(previous).ok()?;
    if !is_text_node(scope, previous) {
        return None;
    }
    let length = object_number_property(scope, previous, "length")?;
    (length.is_finite() && length >= 0.0 && length <= u32::MAX as f64)
        .then_some((previous, length as u32))
}

fn insert_text_into_text_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    offset: u32,
    text: &str,
) -> bool {
    let offset = v8::Integer::new_from_unsigned(scope, offset);
    let Some(text) = v8_string(scope, text) else {
        return false;
    };
    call_object_method(scope, node, "insertData", &[offset.into(), text.into()]).is_some()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TextRangeInsertionMode {
    Typing,
    #[cfg(feature = "devtools")]
    Replacement,
}

fn replace_selected_dom_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
    replacement_text: &str,
    mode: TextRangeInsertionMode,
) -> bool {
    let Some(range) = selected_dom_range(scope, target, selection) else {
        return false;
    };
    let Some(text_node) = create_text_node(scope, replacement_text) else {
        return false;
    };
    if call_object_method(scope, range, "deleteContents", &[]).is_none() {
        return false;
    }
    if mode == TextRangeInsertionMode::Typing
        && let Some((target, offset)) = text_insertion_target_at_range_start(scope, range)
    {
        if !insert_text_into_text_node(scope, target, offset, replacement_text) {
            return false;
        }
        collapse_selection_to(
            scope,
            selection,
            target,
            offset.saturating_add(utf16_len(replacement_text) as u32),
        );
        return true;
    }
    if call_object_method(scope, range, "insertNode", &[text_node.into()]).is_none() {
        return false;
    }
    if mode == TextRangeInsertionMode::Typing && !replacement_text.is_empty() {
        remove_trailing_padding_break(scope, text_node);
    }
    collapse_selection_to(
        scope,
        selection,
        text_node,
        utf16_len(replacement_text) as u32,
    );
    true
}

fn remove_trailing_padding_break<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: v8::Local<'s, v8::Object>,
) {
    let Ok((ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, text)
    else {
        return;
    };
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let Some(parent) = dom.parent_node(handle) else {
        return;
    };
    // Only the newly inserted text and the candidate padding break may be present.
    if dom.first_child(parent) == Some(handle)
        && let Some(br) = dom.next_sibling(handle)
        && dom.next_sibling(br).is_none()
        && dom
            .node(br)
            .and_then(Node::as_element)
            .is_some_and(|element| element.is_html_element("br") && !element.has_attributes())
        && contenteditable_editing_host(runtime, parent).is_some()
    {
        crate::native_bridge::node::remove_child_in_reaction_scope(scope, ptr, parent, br);
    }
}

fn append_text_to_editing_host(
    scope: &mut v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    text: &str,
) -> bool {
    let current = target
        .get(scope, v8str(scope, "textContent").into())
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let Some(next) = v8_string(scope, &(current + text)) else {
        return false;
    };
    target
        .set(scope, v8str(scope, "textContent").into(), next.into())
        .unwrap_or(false)
}

fn contenteditable_editing_host_in_document(
    runtime: &PageScriptHost,
    handle: DomHandle,
    document: DomHandle,
) -> Option<DomHandle> {
    if runtime.dom_host().owner_document_handle(handle) != Some(document)
        || !runtime.dom_host().is_connected(handle)
    {
        return None;
    }
    contenteditable_editing_host(runtime, handle)
}

pub(crate) fn replace_contenteditable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
) -> bool {
    let Some(document) = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(handle)
    else {
        return false;
    };
    // CDP starts in the top-level realm even when focus is inside a child
    // Document. Editing must use that Document's Selection and Range realm.
    if let Some(context) =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, handle)
        && context != scope.get_current_context()
    {
        let scope = &mut v8::ContextScope::new(scope, context);
        return replace_contenteditable_selection(
            scope,
            runtime_ptr,
            handle,
            replacement_text,
            input_type,
        );
    }
    if !dispatch_beforeinput(
        scope,
        runtime_ptr,
        handle,
        input_type,
        input_type.data(replacement_text),
    ) {
        return false;
    }
    // beforeinput can disconnect or adopt the editor, or disable editing.
    // Revalidate native state before changing its DOM or selection.
    let Some(handle) =
        contenteditable_editing_host_in_document(unsafe { &*runtime_ptr }, handle, document)
    else {
        return false;
    };
    replace_contenteditable_selection_after_beforeinput(
        scope,
        runtime_ptr,
        handle,
        replacement_text,
        input_type,
    )
}

pub(crate) fn replace_contenteditable_selection_after_beforeinput(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
) -> bool {
    let Some(handle) = contenteditable_editing_host(unsafe { &*runtime_ptr }, handle) else {
        return false;
    };
    let Some(target) = node_wrapper_from_handle(scope, handle) else {
        return false;
    };
    let edited = if matches!(
        input_type,
        TextEditInputType::DeleteContentBackward | TextEditInputType::DeleteContentForward
    ) {
        crate::context_bootstrap::delete_editing_host_selection(
            scope,
            handle,
            matches!(input_type, TextEditInputType::DeleteContentBackward),
        )
        .is_some()
    } else if let Some(selection) = window_selection(scope) {
        if let Some((node, start, end)) = selected_text_node_range(scope, target, selection) {
            if !replace_text_node_range(scope, node, start, end, replacement_text) {
                return false;
            }
            let caret = u32::try_from(start.saturating_add(utf16_len(replacement_text)))
                .unwrap_or(u32::MAX);
            collapse_selection_to(scope, selection, node, caret);
            true
        } else {
            replace_selected_dom_range(
                scope,
                target,
                selection,
                replacement_text,
                TextRangeInsertionMode::Typing,
            ) || append_text_to_editing_host(scope, target, replacement_text)
        }
    } else {
        append_text_to_editing_host(scope, target, replacement_text)
    };
    if !edited {
        return false;
    }
    if let Some(event) = construct_input_event(
        scope,
        "input",
        input_type,
        input_type.data(replacement_text),
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
    }
    true
}

fn is_radio_input(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_input() && element.input_type() == InputType::Radio)
}

fn is_checkbox_input(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.is_html_input() && element.input_type() == InputType::Checkbox
        })
}

fn is_button_input(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_input() && element.input_type() == InputType::Button)
}

fn radio_group_members(runtime: &PageScriptHost, handle: DomHandle) -> Vec<DomHandle> {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return Vec::new();
    };
    let Some(root) = runtime.dom_host().root_node_handle(handle) else {
        return Vec::new();
    };
    let name = element.attribute("name").unwrap_or_default();
    if name.is_empty() {
        return vec![handle];
    }
    let form_owner = form_associated_form_owner(runtime, handle);
    runtime
        .dom_host()
        .elements_by_tag_name(root, "input", true)
        .into_iter()
        .filter(|candidate| {
            runtime
                .dom_host()
                .node(*candidate)
                .and_then(Node::as_element)
                .is_some_and(|candidate_element| {
                    candidate_element.is_html_input()
                        && candidate_element.input_type() == InputType::Radio
                        && candidate_element.attribute("name") == Some(name)
                        && form_associated_form_owner(runtime, *candidate) == form_owner
                })
        })
        .collect()
}

fn radio_group_checked_snapshot(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Vec<(DomHandle, bool)> {
    radio_group_members(runtime, handle)
        .iter()
        .copied()
        .map(|radio| {
            let checked = runtime
                .dom_host()
                .node(radio)
                .and_then(Node::as_element)
                .is_some_and(Element::checked);
            (radio, checked)
        })
        .collect()
}

pub(crate) fn dispatch_click_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
    source: ClickEventSource<'_>,
) -> Option<NodePublicEventDispatchOutcome> {
    let event = {
        let document = unsafe { &*runtime_ptr }
            .dom_host()
            .owner_document_handle(handle);
        let view = document.and_then(|document| {
            crate::native_bridge::document::document_associated_window_for_handle(
                scope,
                runtime_ptr,
                document,
            )
        });
        // The event Realm follows the current node Document, independently of
        // the Realm of a borrowed click() method and of the nullable view.
        let context =
            crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, handle)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        construct_click_event(
            scope,
            event_type,
            coordinates,
            detail,
            button,
            buttons,
            modifiers,
            view,
            source,
        )?
    };
    crate::context_bootstrap::set_event_trusted(scope, event, source.is_trusted());
    Some(dispatch_public_event(scope, runtime_ptr, handle, event))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClickFocusBehavior {
    Apply,
    Preserve,
}

#[allow(clippy::too_many_arguments)]
fn click_handle_internal(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    click_detail: i32,
    modifiers: u8,
    source: ClickEventSource<'_>,
    focus_behavior: ClickFocusBehavior,
) -> RendererInputDispatchOutcome {
    let user_initiated = source.is_trusted();
    let runtime = unsafe { &*runtime_ptr };
    if is_disabled_form_control(runtime, handle)
        || runtime
            .document_execution_context_for_node(handle)
            .is_none()
    {
        return RendererInputDispatchOutcome {
            handled: false,
            ..Default::default()
        };
    }
    let focus_handle = if focus_behavior == ClickFocusBehavior::Apply
        && (user_initiated || synthetic_click_focuses_element(runtime, handle))
    {
        // Label activation forwards the click to the control itself, but
        // a shadow host can delegate the preceding focus step.
        super::super::focus::element_focus_target(runtime, handle).or_else(|| {
            contenteditable_editing_host(runtime, handle)
                .filter(|host| is_focusable(runtime, *host))
        })
    } else {
        None
    };
    if let Some(focus_handle) = focus_handle {
        update_focus(scope, runtime_ptr, Some(focus_handle));
    }
    // Focus can run author code. Reborrow and revalidate before legacy
    // preactivation changes checkedness, dirty flags or indeterminate state.
    let runtime = unsafe { &*runtime_ptr };
    if is_disabled_form_control(runtime, handle)
        || runtime
            .document_execution_context_for_node(handle)
            .is_none()
    {
        return RendererInputDispatchOutcome::default();
    }
    // A click listener may change an input to or from `type=file`, and may then
    // synchronously call `document.open()`. Chromium decides whether to open a
    // chooser from the input's post-callback type, but reports it against the
    // element and LocalFrame that began click activation. Freeze only that
    // causal identity here; do not freeze the pre-callback file state.
    let file_chooser_source = file_chooser_activation_source(scope, runtime_ptr, handle);
    let had_pending_top_level_navigation_before_click =
        unsafe { &*runtime_ptr }.has_pending_location_navigation();

    if is_checkbox_input(runtime, handle) {
        let (previous, previous_indeterminate) = runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .map(|element| (element.checked(), element.indeterminate()))
            .unwrap_or_default();
        let runtime = unsafe { &mut *runtime_ptr };
        let _ = runtime.set_checked_state(scope, runtime_ptr, handle, !previous);
        let _ = runtime.set_indeterminate_state(scope, runtime_ptr, handle, false);
        if let Some(outcome) = dispatch_click_event(
            scope,
            runtime_ptr,
            handle,
            "click",
            coordinates,
            click_detail,
            button,
            buttons,
            modifiers,
            source,
        ) && !outcome.allows_default()
        {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.set_checked_state(scope, runtime_ptr, handle, previous);
            let _ =
                runtime.set_indeterminate_state(scope, runtime_ptr, handle, previous_indeterminate);
            return input_dispatch_outcome_after_click(
                runtime_ptr,
                false,
                had_pending_top_level_navigation_before_click,
                None,
                None,
            );
        }
        dispatch_input_and_change_events(scope, runtime_ptr, handle, user_initiated);
        let pending_child_navigations_before_default =
            unsafe { &*runtime_ptr }.pending_live_child_browsing_context_navigation_snapshot();
        let pending_download = perform_click_default_action(
            scope,
            runtime_ptr,
            handle,
            coordinates.client_x,
            coordinates.client_y,
            button,
            modifiers,
            source,
            &pending_child_navigations_before_default,
        );
        return input_dispatch_outcome_after_click(
            runtime_ptr,
            true,
            had_pending_top_level_navigation_before_click,
            pending_download,
            None,
        );
    }

    if is_radio_input(runtime, handle) {
        let snapshot = radio_group_checked_snapshot(runtime, handle);
        let already_checked = runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(Element::checked);
        if !already_checked {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.set_checked_state(scope, runtime_ptr, handle, true);
        }
        if let Some(outcome) = dispatch_click_event(
            scope,
            runtime_ptr,
            handle,
            "click",
            coordinates,
            click_detail,
            button,
            buttons,
            modifiers,
            source,
        ) && !outcome.allows_default()
        {
            let runtime = unsafe { &mut *runtime_ptr };
            for (radio, checked) in snapshot {
                let _ = runtime.set_checked_state(scope, runtime_ptr, radio, checked);
            }
            return input_dispatch_outcome_after_click(
                runtime_ptr,
                false,
                had_pending_top_level_navigation_before_click,
                None,
                None,
            );
        }
        if !already_checked {
            dispatch_input_and_change_events(scope, runtime_ptr, handle, user_initiated);
        }
        let pending_child_navigations_before_default =
            unsafe { &*runtime_ptr }.pending_live_child_browsing_context_navigation_snapshot();
        let pending_download = perform_click_default_action(
            scope,
            runtime_ptr,
            handle,
            coordinates.client_x,
            coordinates.client_y,
            button,
            modifiers,
            source,
            &pending_child_navigations_before_default,
        );
        return input_dispatch_outcome_after_click(
            runtime_ptr,
            true,
            had_pending_top_level_navigation_before_click,
            pending_download,
            None,
        );
    }

    let pending_child_navigations_before_click =
        unsafe { &*runtime_ptr }.pending_live_child_browsing_context_navigation_snapshot();
    if let Some(outcome) = dispatch_click_event(
        scope,
        runtime_ptr,
        handle,
        "click",
        coordinates,
        click_detail,
        button,
        buttons,
        modifiers,
        source,
    ) {
        let _listener_threw = outcome.had_exception();
        if !outcome.allows_default() {
            return input_dispatch_outcome_after_click(
                runtime_ptr,
                false,
                had_pending_top_level_navigation_before_click,
                None,
                None,
            );
        }
        let runtime = unsafe { &*runtime_ptr };
        let action = click_activation_default_action_handle(runtime, handle);
        // A label forwards the click to its control before its own DOMActivate.
        let label = matches!(action, Some(ClickActivationDefaultAction::LabelControl(_)))
            && runtime.dom_host().is_html_element_named(handle, "label");
        if !label && !dispatch_dom_activate(scope, runtime_ptr, handle, true, click_detail) {
            return input_dispatch_outcome_after_click(
                runtime_ptr,
                true,
                had_pending_top_level_navigation_before_click,
                None,
                None,
            );
        }
        let mut pending_file_chooser = None;
        let pending_download = action.and_then(|default_action| match default_action {
            ClickActivationDefaultAction::Element(handle) => perform_click_default_action(
                scope,
                runtime_ptr,
                handle,
                coordinates.client_x,
                coordinates.client_y,
                button,
                modifiers,
                source,
                &pending_child_navigations_before_click,
            ),
            ClickActivationDefaultAction::LabelControl(control) => {
                let control_outcome = click_handle_internal(
                    scope,
                    runtime_ptr,
                    control,
                    coordinates,
                    button,
                    buttons,
                    click_detail,
                    modifiers,
                    source,
                    // Label activation focuses its associated control,
                    // even when the initiating script click does not.
                    ClickFocusBehavior::Apply,
                );
                if label {
                    dispatch_dom_activate(scope, runtime_ptr, handle, true, click_detail);
                }
                pending_file_chooser = control_outcome.pending_file_chooser;
                control_outcome.pending_download
            }
        });
        return input_dispatch_outcome_after_click(
            runtime_ptr,
            true,
            had_pending_top_level_navigation_before_click,
            pending_download,
            pending_file_chooser.or_else(|| {
                perform_file_chooser_default_action_with_source(
                    scope,
                    runtime_ptr,
                    handle,
                    file_chooser_source,
                )
            }),
        );
    }
    RendererInputDispatchOutcome {
        handled: true,
        ..Default::default()
    }
}

fn input_dispatch_outcome_after_click(
    runtime_ptr: *mut PageScriptHost,
    handled: bool,
    had_pending_top_level_navigation_before_click: bool,
    pending_download: Option<RendererPendingDownloadActivation>,
    pending_file_chooser: Option<crate::RendererPendingFileChooserActivation>,
) -> RendererInputDispatchOutcome {
    RendererInputDispatchOutcome {
        handled,
        wheel: None,
        triggered_top_level_navigation: !had_pending_top_level_navigation_before_click
            && unsafe { &*runtime_ptr }.has_pending_location_navigation(),
        pending_download,
        pending_file_chooser,
        ..Default::default()
    }
}

fn dispatch_dom_activate(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    composed: bool,
    detail: i32,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if element_is_anchor_with_href(runtime, target)
        || is_checkbox_input(runtime, target)
        || is_radio_input(runtime, target)
        || runtime.dom_host().is_html_element_named(target, "select")
    {
        return true;
    }
    // Check after click dispatch: a listener may have moved the node or
    // registered a DOMActivate listener. Avoid allocating an unobserved UIEvent.
    if !runtime.has_listener_on_event_path(runtime_ptr, target, "DOMActivate", composed) {
        return true;
    }
    let Some(context) =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, target)
    else {
        return true;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(event) = moli_webapi::events::subclasses::construct_native_dom_activate_event(
        scope, detail, composed,
    ) else {
        return false;
    };
    dispatch_public_event(scope, runtime_ptr, target, event).allows_default()
}

fn click_activation_default_action_handle(
    runtime: &PageScriptHost,
    target: DomHandle,
) -> Option<ClickActivationDefaultAction> {
    if let Some(control) = label_activation_control_handle(runtime, target) {
        return Some(ClickActivationDefaultAction::LabelControl(control));
    }

    let mut current = Some(target);
    while let Some(handle) = current {
        if is_disabled_form_control(runtime, handle) {
            return None;
        }
        if element_has_click_activation_behavior(runtime, handle) {
            return Some(ClickActivationDefaultAction::Element(handle));
        }
        current = runtime.dom_host().parent_node(handle);
    }
    None
}

enum ClickActivationDefaultAction {
    Element(DomHandle),
    LabelControl(DomHandle),
}

fn element_has_click_activation_behavior(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    element_is_anchor_with_href(runtime, handle)
        || is_html_option_element(runtime, handle)
        || is_valid_submit_button(runtime, handle)
        || is_valid_reset_button(runtime, handle)
        || is_button_input(runtime, handle)
        || runtime.dom_host().is_html_element_named(handle, "button")
        || runtime.dom_host().is_html_element_named(handle, "summary")
}

fn element_has_activation_behavior(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return false;
    };
    element.is_html_input()
        || element.is_html_button()
        || element.is_html_label()
        || element.is_html_element("summary")
        || element_is_anchor_with_href(runtime, handle)
        || (element.is_html_element("link") && element.has_attribute("href"))
}

pub(crate) fn dispatched_click_activation_target(
    runtime: &PageScriptHost,
    target: DomHandle,
    bubbles: bool,
    composed: bool,
) -> Option<DomHandle> {
    runtime
        .build_propagation_path(EventTargetHandle::Node(target), composed)
        .into_iter()
        .enumerate()
        .take_while(|(index, _)| *index == 0 || bubbles)
        .find_map(|(_, candidate)| match candidate {
            EventTargetHandle::Node(handle) if element_has_activation_behavior(runtime, handle) => {
                Some(handle)
            }
            EventTargetHandle::Window
            | EventTargetHandle::ChildWindow(_)
            | EventTargetHandle::PopupWindow(_)
            | EventTargetHandle::Node(_) => None,
        })
}

fn synthetic_click_focuses_element(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            matches!(
                element.local_name(),
                "button" | "input" | "select" | "textarea"
            )
        })
}

#[cfg(test)]
pub(crate) fn activate_handle_via_click(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
    button: i32,
    buttons: i32,
) -> RendererInputDispatchOutcome {
    activate_handle_via_click_with_detail_and_modifiers(
        scope,
        runtime_ptr,
        handle,
        x,
        y,
        button,
        buttons,
        0,
        0,
    )
}

#[cfg(any(test, feature = "ace-protocol"))]
pub(crate) fn activate_handle_via_click_with_detail_and_modifiers(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
    button: i32,
    buttons: i32,
    click_detail: i32,
    modifiers: u8,
) -> RendererInputDispatchOutcome {
    click_handle_internal(
        scope,
        runtime_ptr,
        handle,
        InputEventCoordinates::from_root(x, y),
        button,
        buttons,
        click_detail,
        modifiers,
        ClickEventSource::from(&crate::runtime::RendererPointerEventProperties::default()),
        ClickFocusBehavior::Apply,
    )
}

pub(crate) fn activate_handle_via_keyboard(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    modifiers: u8,
) -> RendererInputDispatchOutcome {
    // Keyboard activation uses a trusted non-pointer click without moving focus.
    // This also preserves focus on the text control during implicit submission.
    click_handle_internal(
        scope,
        runtime_ptr,
        handle,
        InputEventCoordinates::default(),
        0,
        0,
        0,
        modifiers,
        ClickEventSource::UserAgent,
        ClickFocusBehavior::Preserve,
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn activate_handle_after_touch_release(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    coordinates: InputEventCoordinates,
    pointer_id: i32,
    click_count: i32,
) -> RendererInputDispatchOutcome {
    click_handle_internal(
        scope,
        runtime_ptr,
        handle,
        coordinates,
        0,
        0,
        click_count,
        0,
        ClickEventSource::Pointer {
            pointer_id,
            pointer_type: "touch",
        },
        ClickFocusBehavior::Preserve,
    )
}

pub(crate) fn activate_handle_via_synthetic_click(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
    button: i32,
    buttons: i32,
) -> RendererInputDispatchOutcome {
    // Adoption can change the owning document while the native handle stays live.
    if !unsafe { &mut *runtime_ptr }
        .synthetic_clicks_in_progress
        .insert(handle)
    {
        return RendererInputDispatchOutcome::default();
    }
    let outcome = click_handle_internal(
        scope,
        runtime_ptr,
        handle,
        InputEventCoordinates::from_root(x, y),
        button,
        buttons,
        0,
        0,
        ClickEventSource::Script,
        ClickFocusBehavior::Preserve,
    );
    unsafe { &mut *runtime_ptr }
        .synthetic_clicks_in_progress
        .remove(&handle);
    outcome
}

pub(crate) fn perform_click_default_action_for_dispatched_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    activation_target: Option<DomHandle>,
    composed: bool,
    event: v8::Local<'_, v8::Object>,
) {
    let detail = crate::context_bootstrap::event_attribute(scope, event, "detail")
        .and_then(|value| value.int32_value(scope))
        .unwrap_or_default();
    let runtime = unsafe { &*runtime_ptr };
    let label = runtime.dom_host().is_html_element_named(target, "label")
        && label_activation_control_handle(runtime, target).is_some();
    if !label && !dispatch_dom_activate(scope, runtime_ptr, target, composed, detail) {
        return;
    }
    let Some(handle) = activation_target else {
        return;
    };
    if is_disabled_form_control(unsafe { &*runtime_ptr }, handle) {
        return;
    }
    let x = crate::context_bootstrap::event_attribute(scope, event, "clientX")
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0);
    let y = crate::context_bootstrap::event_attribute(scope, event, "clientY")
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0);
    let button = crate::context_bootstrap::event_attribute(scope, event, "button")
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0) as i32;
    let modifiers = mouse_event_modifier_bits(scope, event);
    let _ = perform_click_default_action(
        scope,
        runtime_ptr,
        handle,
        x,
        y,
        button,
        modifiers,
        ClickEventSource::Script,
        &[],
    );
    if label {
        dispatch_dom_activate(scope, runtime_ptr, target, composed, detail);
    }
}

pub(crate) enum DispatchedClickLegacyActivation {
    Checkbox {
        handle: DomHandle,
        previous: bool,
        previous_indeterminate: bool,
    },
    Radio {
        handle: DomHandle,
        snapshot: Vec<(DomHandle, bool)>,
        already_checked: bool,
    },
}

pub(crate) fn prepare_legacy_activation_for_dispatched_click(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<DispatchedClickLegacyActivation> {
    let runtime = unsafe { &*runtime_ptr };
    if is_checkbox_input(runtime, handle) {
        let (previous, previous_indeterminate) = runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .map(|element| (element.checked(), element.indeterminate()))
            .unwrap_or_default();
        let runtime = unsafe { &mut *runtime_ptr };
        let _ = runtime.set_checked_state(scope, runtime_ptr, handle, !previous);
        let _ = runtime.set_indeterminate_state(scope, runtime_ptr, handle, false);
        return Some(DispatchedClickLegacyActivation::Checkbox {
            handle,
            previous,
            previous_indeterminate,
        });
    }
    if is_radio_input(runtime, handle) {
        let snapshot = radio_group_checked_snapshot(runtime, handle);
        let already_checked = runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(Element::checked);
        if !already_checked {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.set_checked_state(scope, runtime_ptr, handle, true);
        }
        return Some(DispatchedClickLegacyActivation::Radio {
            handle,
            snapshot,
            already_checked,
        });
    }
    None
}

pub(crate) fn finish_legacy_activation_for_dispatched_click(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    activation: DispatchedClickLegacyActivation,
    allows_default: bool,
) {
    match activation {
        DispatchedClickLegacyActivation::Checkbox {
            handle,
            previous,
            previous_indeterminate,
        } => {
            if !allows_default {
                let runtime = unsafe { &mut *runtime_ptr };
                let _ = runtime.set_checked_state(scope, runtime_ptr, handle, previous);
                let _ = runtime.set_indeterminate_state(
                    scope,
                    runtime_ptr,
                    handle,
                    previous_indeterminate,
                );
                return;
            }
            dispatch_input_and_change_events(scope, runtime_ptr, handle, false);
        }
        DispatchedClickLegacyActivation::Radio {
            handle,
            snapshot,
            already_checked,
        } => {
            if !allows_default {
                let runtime = unsafe { &mut *runtime_ptr };
                for (radio, checked) in snapshot {
                    let _ = runtime.set_checked_state(scope, runtime_ptr, radio, checked);
                }
                return;
            }
            if !already_checked {
                dispatch_input_and_change_events(scope, runtime_ptr, handle, false);
            }
        }
    }
}

fn dispatch_input_and_change_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    user_initiated: bool,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.dom_host().is_connected_to_document(handle) {
        return;
    }
    if user_initiated {
        runtime.set_user_validity(handle, true);
    }
    for event_type in ["input", "change"] {
        // A click or input listener can adopt the control into another Document.
        // Resolve the creation realm separately for each subsequent event.
        let Some(context) =
            crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, handle)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(event) =
            construct_simple_event(scope, event_type, true, false, event_type == "input")
        {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        }
    }
}

fn mouse_event_modifier_bits(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) -> u8 {
    let mut modifiers = 0;
    if crate::context_bootstrap::event_bool_attribute(scope, event, "altKey") {
        modifiers |= 1;
    }
    if crate::context_bootstrap::event_bool_attribute(scope, event, "ctrlKey") {
        modifiers |= 2;
    }
    if crate::context_bootstrap::event_bool_attribute(scope, event, "metaKey") {
        modifiers |= 4;
    }
    if crate::context_bootstrap::event_bool_attribute(scope, event, "shiftKey") {
        modifiers |= 8;
    }
    modifiers
}

fn perform_click_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
    button: i32,
    modifiers: u8,
    source: ClickEventSource<'_>,
    pending_child_navigations_before_default: &[(DomHandle, ChildBrowsingContextBootstrap)],
) -> Option<RendererPendingDownloadActivation> {
    let user_initiated = source.is_trusted();
    let runtime = unsafe { &*runtime_ptr };
    if element_is_anchor_with_href(runtime, handle) {
        return anchor_click_default_action(
            scope,
            runtime_ptr,
            handle,
            button,
            modifiers,
            user_initiated,
            pending_child_navigations_before_default,
        );
    }
    if perform_option_click_default_action(scope, runtime_ptr, handle, button, modifiers, source) {
        return None;
    }
    if perform_summary_click_default_action(scope, runtime_ptr, handle) {
        return None;
    }
    if let Some(control) = label_activation_control_handle(runtime, handle) {
        let _ = click_handle_internal(
            scope,
            runtime_ptr,
            control,
            InputEventCoordinates::default(),
            0,
            0,
            0,
            modifiers,
            if user_initiated {
                ClickEventSource::UserAgent
            } else {
                ClickEventSource::Script
            },
            ClickFocusBehavior::Apply,
        );
        return None;
    }
    let form_handle = form_associated_form_owner(runtime, handle);
    if is_valid_submit_button(runtime, handle)
        && let Some(form_handle) = form_handle
    {
        let previous = if is_image_submit_button(runtime, handle) {
            let (local_x, local_y) = match image_submitter_coordinate(runtime, handle, x, y) {
                Ok(coordinates) => coordinates,
                Err(error) => {
                    throw_activation_layout_error(
                        scope,
                        "resolving image submit coordinates",
                        error,
                    );
                    return None;
                }
            };
            let runtime = unsafe { &mut *runtime_ptr };
            runtime.replace_active_image_submitter_coordinate(Some((handle, local_x, local_y)))
        } else {
            None
        };
        let _ = submit_form_with_submit_event(scope, runtime_ptr, form_handle, Some(handle), true);
        if is_image_submit_button(unsafe { &*runtime_ptr }, handle) {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.replace_active_image_submitter_coordinate(previous);
        }
        return None;
    }
    if is_valid_reset_button(runtime, handle)
        && let Some(form_handle) = form_handle
    {
        if dispatch_form_reset_event(scope, runtime_ptr, form_handle).allows_default() {
            let _ = reset_form_default_action(
                scope,
                runtime_ptr,
                form_handle,
                FormAssociatedResetCallbackTiming::Microtask,
            );
        }
        return None;
    }
    if form_handle.is_some()
        && runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_button() && element.button_type_state() == ButtonTypeState::Auto
            })
    {
        return None;
    }
    if dispatch_button_command_event_if_needed(scope, runtime_ptr, handle) {
        return None;
    }
    if apply_form_control_popover_action_if_needed(scope, runtime_ptr, handle) {
        return None;
    }
    if perform_popover_invoker_default_action(scope, runtime_ptr, handle) {
        return None;
    }
    None
}

fn perform_option_click_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    button: i32,
    modifiers: u8,
    source: ClickEventSource<'_>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(select_handle) = runtime.dom_host().option_nearest_ancestor_select(handle) else {
        return false;
    };
    if is_disabled_form_control(runtime, handle) || is_disabled_form_control(runtime, select_handle)
    {
        return true;
    }
    let Some(select) = runtime.dom_host().dom().element(select_handle) else {
        return false;
    };
    let is_multiple = select.has_attribute("multiple");
    // A plain mouse click in a list box replaces the whole selection,
    // even if the clicked option was already one of the selected options.
    let replace_selection = is_multiple
        && button == 0
        && modifiers == 0
        && matches!(
            source,
            ClickEventSource::Pointer {
                pointer_type: "mouse",
                ..
            }
        )
        && select_display_size(select) != 1;
    let changed = {
        let runtime = unsafe { &mut *runtime_ptr };
        let changed = if is_multiple && !replace_selection {
            let was_selected = runtime
                .dom_host()
                .dom()
                .element(handle)
                .is_some_and(Element::selected);
            runtime.set_selected_state(scope, runtime_ptr, handle, !was_selected)
        } else {
            runtime.pick_select_option(scope, runtime_ptr, select_handle, handle)
        };
        if source.is_trusted() {
            runtime.set_user_validity(select_handle, true);
        }
        changed
    };
    if changed {
        if let Some(event) = construct_simple_event(scope, "input", true, false, true) {
            let _ = dispatch_public_event(scope, runtime_ptr, select_handle, event);
        }
        if let Some(event) = construct_simple_event(scope, "change", true, false, false) {
            let _ = dispatch_public_event(scope, runtime_ptr, select_handle, event);
        }
    }
    true
}

fn is_html_option_element(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(Element::is_html_option)
}

fn element_is_anchor_with_href(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::hyperlink_href)
        .is_some()
}

fn dispatch_button_command_event_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "button") {
        return false;
    }
    let command = normalized_button_command(runtime, handle);
    if command.is_empty() {
        return false;
    };
    let Some(target) = command_for_element_target(runtime_ptr, handle) else {
        return false;
    };
    if is_dialog_command(&command) && !runtime.dom_host().is_html_element_named(target, "dialog") {
        return true;
    }
    let media = super::super::media::MediaCommand::from_keyword(&command);
    if media.is_some()
        && !runtime
            .dom_host()
            .element(target)
            .is_some_and(Element::is_html_media)
    {
        return true;
    }
    let step = number_step_direction(&command);
    let is_number = |runtime: &PageScriptHost| {
        runtime
            .dom_host()
            .node(target)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_input() && element.input_type() == InputType::Number
            })
    };
    if step.is_some() && !is_number(runtime) {
        return true;
    }
    let popover_action = popover_command_action(&command);
    // A listener can add or remove the popover attribute during dispatch.
    // Only the default action needs a live popover.
    if popover_action.is_some()
        && !runtime
            .dom_host()
            .node(target)
            .and_then(Node::as_element)
            .is_some_and(|element| element.namespace() == "http://www.w3.org/1999/xhtml")
    {
        return true;
    }
    let Some(source) = node_wrapper_from_handle(scope, handle) else {
        return popover_action.is_some();
    };
    let Some(event) = construct_command_event(scope, &command, source.into()) else {
        return popover_action.is_some();
    };
    if !dispatch_public_event(scope, runtime_ptr, target, event).allows_default() {
        return true;
    }
    if let Some(direction) = step {
        // Command listeners can change the target type, mutability, or step.
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime.dom_host().is_connected(target)
            && is_number(runtime)
            && runtime
                .dom_host()
                .get_attribute(target, "readonly")
                .is_none()
            && !is_disabled_form_control(runtime, target)
        {
            // No allowed step means no default action.
            let _ = apply_input_step(runtime, target, direction, 1.0);
        }
    } else if let Some(command) = media {
        if unsafe { &*runtime_ptr }.dom_host().is_connected(target) {
            command.invoke(scope, runtime_ptr, target);
        }
    } else if let Some(action) = popover_action {
        let runtime = unsafe { &*runtime_ptr };
        if runtime.dom_host().is_connected(target)
            && super::super::popover::effective_popover_state(runtime, target).is_some()
        {
            super::super::popover::apply_popover_invoker_action(
                scope,
                runtime_ptr,
                handle,
                target,
                action,
            );
        }
    }
    // Dispatch consumed this activation even when the command was custom
    // or canceled. Do not run a second action through popovertarget.
    true
}

fn apply_form_control_popover_action_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return false;
    };
    if element.is_html_input() {
        if !matches!(
            element.input_type(),
            InputType::Button | InputType::Submit | InputType::Reset | InputType::Image
        ) {
            // Other input types reflect the attributes but cannot invoke a popover.
            return true;
        }
    } else if !element.is_html_button() {
        return false;
    }
    let Some(target) = popover_target_element_target(runtime_ptr, handle) else {
        return false;
    };
    let action = super::super::popover::popover_target_action(runtime, handle);
    super::super::popover::apply_popover_invoker_action(scope, runtime_ptr, handle, target, action);
    true
}

fn popover_target_element_target(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    resolved_reflected_element_attribute_handle(unsafe { &*runtime_ptr }, handle, "popovertarget")
}

fn command_for_element_target(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    resolved_reflected_element_attribute_handle(unsafe { &*runtime_ptr }, handle, "commandfor")
}

fn is_valid_reset_button(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            (element.is_html_input() && element.input_type() == InputType::Reset)
                || (element.is_html_element("button")
                    && element.button_type_state() == ButtonTypeState::Reset)
        })
}

fn is_image_submit_button(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_input() && element.input_type() == InputType::Image)
}

fn image_submitter_coordinate(
    runtime: &PageScriptHost,
    handle: DomHandle,
    client_x: f64,
    client_y: f64,
) -> Result<(u32, u32), moli_layout::LayoutError> {
    let rect = super::super::geometry::read_bounding_client_rect(runtime, handle)?;
    Ok((
        image_submitter_coordinate_component(client_x - rect.left, rect.width),
        image_submitter_coordinate_component(client_y - rect.top, rect.height),
    ))
}

fn throw_activation_layout_error(
    scope: &mut v8::PinScope<'_, '_>,
    operation: &str,
    error: moli_layout::LayoutError,
) {
    let Some(message) = v8_string(scope, &format!("Layout failed while {operation}: {error}"))
    else {
        return;
    };
    let exception = v8::Exception::error(scope, message);
    scope.throw_exception(exception);
}

fn image_submitter_coordinate_component(value: f64, max: f64) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    value.round().clamp(0.0, max.max(0.0)) as u32
}

fn send_anchor_ping_requests(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    destination_url: &str,
) {
    let Some((base_url, ping_urls)) = anchor_ping_urls(unsafe { &*runtime_ptr }, handle) else {
        return;
    };
    for ping_url in ping_urls
        .split_ascii_whitespace()
        .filter_map(|raw_url| base_url.join(raw_url).ok())
    {
        crate::network_host::send_link_audit_ping(runtime_ptr, handle, ping_url, destination_url);
    }
}

fn anchor_ping_urls(runtime: &PageScriptHost, handle: DomHandle) -> Option<(url::Url, String)> {
    let ping_urls = element_attribute(runtime, handle, "ping")?;
    if ping_urls.is_empty() {
        return None;
    }
    if (ping_urls.contains('\n') || ping_urls.contains('\r') || ping_urls.contains('\t'))
        && ping_urls.contains('<')
    {
        return None;
    }
    let document = runtime.dom_host().owner_document_handle(handle)?;
    let base_url = runtime.document_base_url_for_handle(document);
    Some((base_url, ping_urls))
}

pub(in crate::native_bridge) fn perform_file_chooser_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<RendererPendingFileChooserActivation> {
    let source = file_chooser_activation_source(scope, runtime_ptr, handle);
    perform_file_chooser_default_action_with_source(scope, runtime_ptr, handle, source)
}

struct FileChooserActivationSource {
    source_document: RendererDocumentLifecycleIdentity,
    source_frame_id: Option<String>,
    source_node_document_id: DocumentId,
}

fn file_chooser_activation_source(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<FileChooserActivationSource> {
    let runtime = unsafe { &*runtime_ptr };
    let element = runtime.dom_host().node(handle).and_then(Node::as_element)?;
    if !element.is_html_input() {
        return None;
    }
    Some(FileChooserActivationSource {
        source_document: runtime.root_document_lifecycle_identity()?,
        source_frame_id: crate::context_bootstrap::current_child_frame_id_for_runtime_scope(
            scope, runtime,
        ),
        source_node_document_id: file_chooser_document_id_for_handle(runtime, handle)?,
    })
}

fn perform_file_chooser_default_action_with_source(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    source: Option<FileChooserActivationSource>,
) -> Option<RendererPendingFileChooserActivation> {
    let (allow_multiple, should_auto_cancel) = {
        let runtime = unsafe { &*runtime_ptr };
        let element = runtime.dom_host().node(handle).and_then(Node::as_element)?;
        if !element.is_html_input() || element.input_type() != InputType::File {
            return None;
        }
        (
            element.attribute("multiple").is_some(),
            runtime.webdriver_bidi_should_auto_cancel_file_chooser(),
        )
    };
    if should_auto_cancel {
        if let Some(event) = construct_simple_event(scope, "cancel", true, false, false) {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        }
        return None;
    }
    let source = source?;
    Some(RendererPendingFileChooserActivation::from_live_node(
        source.source_document,
        source.source_frame_id,
        allow_multiple,
        handle,
        source.source_node_document_id,
    ))
}

fn file_chooser_document_id_for_handle(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DocumentId> {
    let document_handle = runtime.dom_host().owner_document_handle(handle)?;
    if document_handle == runtime.dom_host().document_handle() {
        return runtime
            .current_main_document_task_owner()
            .map(|owner| owner.document_id);
    }

    let child_handle = runtime.child_browsing_context_host_for_document_handle(document_handle)?;
    let snapshot = runtime.frame_owner_current_child_snapshot(child_handle)?;
    (snapshot.document_handle == document_handle).then_some(snapshot.document_id)
}

fn anchor_click_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    button: i32,
    modifiers: u8,
    user_initiated: bool,
    pending_child_navigations_before_default: &[(DomHandle, ChildBrowsingContextBootstrap)],
) -> Option<RendererPendingDownloadActivation> {
    // Click listeners can move the link. Only HTML anchors may navigate while disconnected.
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "a")
        && !runtime.dom_host().is_connected(handle)
    {
        return None;
    }
    let url = parsed_hyperlink_url(runtime, handle)?;
    send_anchor_ping_requests(runtime_ptr, handle, url.as_str());
    let runtime = unsafe { &*runtime_ptr };
    if let Some(download) = runtime.dom_host().get_attribute(handle, "download") {
        let suggested_filename = (!download.is_empty()).then_some(download);
        return anchor_download_activation(
            scope,
            runtime_ptr,
            handle,
            url,
            user_initiated,
            suggested_filename,
        );
    }
    let navigation_policy =
        hyperlink_navigation_policy(button, modifiers, runtime.current_input_event());
    if navigation_policy == HyperlinkNavigationPolicy::Download {
        return anchor_download_activation(scope, runtime_ptr, handle, url, user_initiated, None);
    }
    let resolved = url.as_str();
    let (target_name, popup_disposition) = match navigation_policy {
        HyperlinkNavigationPolicy::Auxiliary(disposition) => {
            (Some("_blank".to_owned()), disposition)
        }
        HyperlinkNavigationPolicy::Current => {
            let target = runtime
                .dom_host()
                .dom()
                .element(handle)
                .and_then(|element| element.attribute("target"))
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    let document = runtime.dom_host().owner_document_handle(handle)?;
                    runtime
                        .dom_host()
                        .document_base_target_for_handle(document)
                        .filter(|target| !target.is_empty())
                })
                .filter(|name| {
                    !SpecialBrowsingContextTarget::names_top_level_source(runtime, handle, name)
                })
                .map(str::to_owned);
            (target, RendererPopupDisposition::Foreground)
        }
        HyperlinkNavigationPolicy::Download => {
            unreachable!("download hyperlink policy returned before target selection")
        }
    };
    let special_target = target_name
        .as_deref()
        .and_then(SpecialBrowsingContextTarget::parse);
    if (target_name.is_none() || special_target == Some(SpecialBrowsingContextTarget::Current))
        && navigate_hyperlink_source_browsing_context(scope, runtime_ptr, handle, resolved)
    {
        return None;
    }
    let source_element = node_wrapper_from_handle(scope, handle);
    if click_listener_changed_named_child_navigation(
        scope,
        runtime_ptr,
        handle,
        target_name.as_deref(),
        resolved,
        pending_child_navigations_before_default,
    ) {
        return None;
    }
    let _ = navigate_hyperlink_target_browsing_context(
        scope,
        runtime_ptr,
        handle,
        target_name.as_deref(),
        resolved,
        source_element,
        user_initiated,
        popup_disposition,
    );
    None
}

fn anchor_download_activation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    url: url::Url,
    user_initiated: bool,
    suggested_filename: Option<String>,
) -> Option<RendererPendingDownloadActivation> {
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.document_allows_downloads_for_handle(handle) {
        return None;
    }
    let desktop = runtime
        .browser_context_runtime()
        .has_desktop_download_receiver();
    let navigation_initiator = if desktop && matches!(url.scheme(), "http" | "https") {
        super::targets::hyperlink_download_initiator(runtime, handle)
    } else {
        None
    };
    let frame_id = runtime
        .dom_host()
        .owner_document_handle(handle)
        .and_then(|document| runtime.child_browsing_context_host_for_document_handle(document))
        .and_then(|child| runtime.frame_owner_frame_id_for_child_handle(child))
        .map(|frame| frame.0);
    let source_element = node_wrapper_from_handle(scope, handle);
    let download_request = suggested_filename.as_deref().unwrap_or("");
    let proceed =
        navigation_owner_window_for_handle(scope, runtime_ptr, handle).is_none_or(|owner| {
            crate::context_bootstrap::dispatch_cross_document_navigation_navigate_event_for_window(
                scope,
                owner,
                url.as_str(),
                source_element,
                user_initiated,
                Some(download_request),
            )
        });
    if !proceed {
        return None;
    }
    if desktop && url.scheme() == "data" {
        // Keep the full URL in the navigation event and pass the decoded
        // bytes as retained backing to the download task.
        let source = "data:,";
        let response = moli_web_mime::data_url_body_and_mime_type(url.as_str()).map(|(body, _)| {
            crate::runtime::RendererPendingDownloadResponse {
                final_url: source.to_owned(),
                status: 200,
                headers: Vec::new(),
                body: crate::runtime::RendererDownloadBody::Blob(body.into()),
            }
        });
        let mut download = RendererPendingDownloadActivation::new(
            source.to_owned(),
            frame_id,
            suggested_filename,
            response,
        );
        if download.response.is_none() {
            download.desktop_failure = Some("Invalid data URL");
        }
        return Some(download);
    }
    // Retain the authorized backing at activation, before script can revoke
    // the URL. Reading it belongs to the asynchronous download task.
    let response = if url.scheme() == "blob" {
        crate::blob::object_url_download_data(unsafe { &mut *runtime_ptr }, handle, url.as_str())
            .map(
                |(data, mime_type)| crate::runtime::RendererPendingDownloadResponse {
                    final_url: url.to_string(),
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_owned(), mime_type.into_bytes()),
                        (
                            "Content-Length".to_owned(),
                            data.len().to_string().into_bytes(),
                        ),
                    ],
                    body: crate::runtime::RendererDownloadBody::Blob(data),
                },
            )
    } else {
        None
    };
    Some(RendererPendingDownloadActivation {
        navigation_initiator,
        ..RendererPendingDownloadActivation::new(url.into(), frame_id, suggested_filename, response)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HyperlinkNavigationPolicy {
    Current,
    Download,
    Auxiliary(RendererPopupDisposition),
}

fn hyperlink_navigation_policy(
    button: i32,
    modifiers: u8,
    current_input: Option<CurrentInputEvent>,
) -> HyperlinkNavigationPolicy {
    match navigation_policy_from_event(button, modifiers, current_input) {
        InputNavigationPolicy::Current => HyperlinkNavigationPolicy::Current,
        InputNavigationPolicy::Download => HyperlinkNavigationPolicy::Download,
        InputNavigationPolicy::NewBackgroundSurface => {
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Background)
        }
        InputNavigationPolicy::NewWindow => {
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::NewWindow)
        }
        InputNavigationPolicy::NewForegroundSurface => {
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Foreground)
        }
    }
}

fn click_listener_changed_named_child_navigation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    target_name: Option<&str>,
    resolved: &str,
    pending_before: &[(DomHandle, ChildBrowsingContextBootstrap)],
) -> bool {
    let Some(target_name) = target_name else {
        return false;
    };
    if SpecialBrowsingContextTarget::parse(target_name).is_some() {
        return false;
    }
    let source_document = {
        let runtime = unsafe { &*runtime_ptr };
        runtime.dom_host().owner_document_handle(handle)
    };
    let Some(target_handle) =
        named_iframe_target_handle_for_navigation(scope, runtime_ptr, target_name, source_document)
    else {
        return false;
    };
    if !anchor_default_navigation_yields_to_pending_child_navigation(
        runtime_ptr,
        handle,
        target_handle,
        resolved,
    ) {
        return false;
    }
    let Some(current) =
        unsafe { &*runtime_ptr }.child_browsing_context_pending_live_navigation(target_handle)
    else {
        return false;
    };
    pending_before
        .iter()
        .find(|(handle, _)| *handle == target_handle)
        .is_none_or(|(_, pending)| pending != &current)
}

fn anchor_default_navigation_yields_to_pending_child_navigation(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    target_handle: DomHandle,
    resolved: &str,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if runtime
        .dom_host()
        .dom()
        .element(handle)
        .and_then(|element| element.attribute("href"))
        .is_some_and(|href| href.trim_start().starts_with('#'))
    {
        return true;
    }
    let Ok(url) = url::Url::parse(resolved) else {
        return false;
    };
    if url.scheme() == "javascript" {
        let script = resolved
            .strip_prefix("javascript:")
            .or_else(|| resolved.strip_prefix("JAVASCRIPT:"))
            .unwrap_or_default()
            .trim();
        return matches!(script, "void(0)" | "void 0" | "undefined");
    }
    runtime
        .child_browsing_context_document_handle(target_handle)
        .map(|document| runtime.document_url_for_handle(document))
        .is_some_and(|current| {
            url.fragment().is_some() && moli_url::equal_ignoring_fragment(&current, &url)
        })
}

fn navigation_owner_window_for_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    let document_handle = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::owner_document)?;
    if document_handle == runtime.document_handle() {
        return browsing_context_window_for_dispatch_scope(
            scope,
            runtime_ptr,
            crate::native_bridge::OwnerDispatchScope::Top,
        );
    }
    if let Some(popup_id) = runtime.lightweight_popup_id_for_document_handle(document_handle) {
        return runtime.lightweight_popup_window(scope, popup_id);
    }
    let child_handle =
        runtime.child_browsing_context_handle_by_document_handle(scope, document_handle)?;
    runtime.existing_child_browsing_context_window_wrapper(scope, child_handle)
}

pub(crate) fn scroll_to_url_fragment_or_top(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    target_url: &url::Url,
) -> Result<(), moli_layout::LayoutError> {
    let fragment = target_url.fragment().unwrap_or_default();
    let runtime = unsafe { &*runtime_ptr };
    match runtime
        .dom_host()
        .resolve_fragment_target(document, fragment)
    {
        Some(FragmentTarget::Element(target)) => {
            reveal_details_ancestors_for_fragment_target(scope, runtime_ptr, target);
            scroll_node_into_view_at_start(scope, runtime_ptr, target)?;
        }
        Some(FragmentTarget::Top) => scroll_document_to_start(scope, runtime_ptr, document)?,
        None => {}
    }
    Ok(())
}

fn reveal_details_ancestors_for_fragment_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
) {
    let ancestors = closed_details_ancestors_to_reveal(unsafe { &*runtime_ptr }, target);
    for details in ancestors {
        let runtime = unsafe { &*runtime_ptr };
        if !runtime.dom_host().is_connected(details)
            || element_has_attribute(runtime, details, "open")
        {
            return;
        }
        set_reflected_boolean_attribute(scope, runtime_ptr, details, "open", true);
    }
}

pub(in crate::native_bridge) fn navigate_form_target_browsing_context(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    target_name: Option<&str>,
    resolved_url: &str,
    history: NavigationHistoryMutation,
    user_initiated: bool,
    initiator: RendererNavigationInitiator,
) -> bool {
    let special_target = target_name.and_then(SpecialBrowsingContextTarget::parse);
    let exposes_opener = {
        let runtime = unsafe { &*runtime_ptr };
        let rel = runtime
            .dom_host()
            .node(form_handle)
            .and_then(Node::as_element)
            .and_then(|element| element.attribute("rel"))
            .unwrap_or_default();
        let mut has_opener = false;
        let mut has_noopener = false;
        let mut has_noreferrer = false;
        for token in rel.split_ascii_whitespace() {
            if token.eq_ignore_ascii_case("opener") {
                has_opener = true;
            } else if token.eq_ignore_ascii_case("noopener") {
                has_noopener = true;
            } else if token.eq_ignore_ascii_case("noreferrer") {
                has_noreferrer = true;
            }
        }
        !has_noreferrer
            && !has_noopener
            && (has_opener || special_target != Some(SpecialBrowsingContextTarget::Blank))
    };
    let target_document = {
        let runtime = unsafe { &*runtime_ptr };
        runtime
            .dom_host()
            .owner_document_handle(form_handle)
            .and_then(|source| form_navigation_target_document(runtime, source, target_name))
    };
    if let Some(document_handle) = target_document {
        let runtime = unsafe { &*runtime_ptr };
        if document_handle != runtime.document_handle() {
            let Some(child_handle) =
                runtime.child_browsing_context_handle_by_document_handle(scope, document_handle)
            else {
                return false;
            };
            let runtime = unsafe { &mut *runtime_ptr };
            let navigated =
                runtime.navigate_child_browsing_context_to_url(scope, child_handle, resolved_url);
            if navigated {
                crate::context_bootstrap::web_mcp::bind_child_navigation(
                    runtime,
                    form_handle,
                    child_handle,
                );
            }
            return navigated;
        }
        let Some(window) = browsing_context_window_for_dispatch_scope(
            scope,
            runtime_ptr,
            crate::native_bridge::OwnerDispatchScope::Top,
        ) else {
            return false;
        };
        let source_element = node_wrapper_from_handle(scope, form_handle);
        let Ok(url) = url::Url::parse(resolved_url) else {
            return false;
        };
        if !crate::context_bootstrap::begin_top_level_element_navigation(
            scope,
            window,
            &url,
            history,
            source_element,
            true,
            user_initiated,
            None,
        ) {
            return true;
        }
        let source = LocationNavigationSource::Document {
            initiator,
            initial_document_environment: None,
        };
        queue_top_level_location_navigation(runtime_ptr, url, history, Some(source));
        crate::context_bootstrap::web_mcp::bind_root_navigation(
            unsafe { &mut *runtime_ptr },
            form_handle,
        );
        return true;
    }
    navigate_target_browsing_context(
        scope,
        runtime_ptr,
        target_name,
        resolved_url,
        None,
        exposes_opener,
    )
}

#[cfg(test)]
mod hyperlink_popup_disposition_tests {
    use super::*;

    const CTRL: u8 = 2;
    const META: u8 = 4;
    const SHIFT: u8 = 8;
    const ALT: u8 = 1;

    #[cfg(target_os = "macos")]
    const PLATFORM_NEW_TAB_MODIFIER: u8 = META;
    #[cfg(not(target_os = "macos"))]
    const PLATFORM_NEW_TAB_MODIFIER: u8 = CTRL;

    #[cfg(target_os = "macos")]
    const NON_PLATFORM_NEW_TAB_MODIFIER: u8 = CTRL;
    #[cfg(not(target_os = "macos"))]
    const NON_PLATFORM_NEW_TAB_MODIFIER: u8 = META;

    #[test]
    fn ordinary_click_uses_the_declared_target() {
        assert_eq!(
            hyperlink_navigation_policy(0, 0, None),
            HyperlinkNavigationPolicy::Current
        );
        assert_eq!(
            hyperlink_navigation_policy(0, NON_PLATFORM_NEW_TAB_MODIFIER, None),
            HyperlinkNavigationPolicy::Current
        );
    }

    #[test]
    fn trusted_new_context_input_matches_chromium_surface_selection() {
        assert_eq!(
            hyperlink_navigation_policy(1, 0, Some(CurrentInputEvent::mouse("mouseup", 1, 0)),),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Background)
        );
        assert_eq!(
            hyperlink_navigation_policy(
                0,
                PLATFORM_NEW_TAB_MODIFIER,
                Some(CurrentInputEvent::mouse(
                    "mouseup",
                    0,
                    PLATFORM_NEW_TAB_MODIFIER,
                )),
            ),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Background)
        );
        assert_eq!(
            hyperlink_navigation_policy(
                0,
                SHIFT,
                Some(CurrentInputEvent::mouse("mouseup", 0, SHIFT)),
            ),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::NewWindow)
        );
        assert_eq!(
            hyperlink_navigation_policy(
                1,
                SHIFT,
                Some(CurrentInputEvent::mouse("mouseup", 1, SHIFT)),
            ),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Foreground)
        );
    }

    #[test]
    fn synthetic_new_tab_input_cannot_create_a_background_tab_under() {
        assert_eq!(
            hyperlink_navigation_policy(1, 0, None),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Foreground)
        );
        assert_eq!(
            hyperlink_navigation_policy(0, PLATFORM_NEW_TAB_MODIFIER, None),
            HyperlinkNavigationPolicy::Auxiliary(RendererPopupDisposition::Foreground)
        );
    }

    #[test]
    fn only_trusted_alt_click_requests_a_download() {
        assert_eq!(
            hyperlink_navigation_policy(0, ALT, Some(CurrentInputEvent::mouse("mouseup", 0, ALT)),),
            HyperlinkNavigationPolicy::Download
        );
        assert_eq!(
            hyperlink_navigation_policy(0, ALT, None),
            HyperlinkNavigationPolicy::Current
        );
    }
}
