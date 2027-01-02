use std::borrow::Cow;

use super::events::{queue_text_control_select_event, queue_text_control_selection_change_event};
use super::value::{
    clamp_text_control_offset, is_text_control, normalize_textarea_api_value,
    selectable_text_control, supports_variable_length_selection,
};
use super::*;
use crate::dom::forms::parse_non_negative_length_attribute;
use crate::native_bridge::element::{
    TextEditInputType, construct_input_event, dispatch_beforeinput,
    form_control_is_effectively_disabled,
    rendered_state::{ElementBoxState, ElementRenderedState},
};
#[cfg(feature = "devtools")]
use crate::script_vm::word_deletion_boundary;
#[cfg(feature = "devtools")]
use crate::util::{
    utf16_next_scalar_boundary, utf16_previous_scalar_boundary, utf16_scalar_boundary_at_or_after,
};
use crate::util::{utf16_replace_units_range_lossy, utf16_units, v8str};
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "setSelectionRange")]
struct TextControlSetSelectionRangeArgs {
    #[webidl(required)]
    start: u32,
    #[webidl(required)]
    end: u32,
    direction: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "setRangeText")]
struct TextControlSetRangeTextArgs {
    #[webidl(required)]
    replacement: String,
    start: Option<u32>,
    end: Option<u32>,
    selection_mode: Option<String>,
}

fn throw_invalid_selection_state(scope: &mut v8::PinScope<'_, '_>) {
    throw_dom_exception(
        scope,
        "InvalidStateError",
        11,
        "This input element does not support text selection.",
    );
}

fn text_control_selection_offset_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    owner: &'static str,
    member: &'static str,
) -> Option<u32> {
    match webidl::convert::<webidl::UnsignedLong>(
        scope,
        value,
        webidl::Context::member(owner, member),
    ) {
        Ok(value) => Some(value.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

fn text_control_selection_idl_owner(runtime: &PageScriptHost, handle: DomHandle) -> &'static str {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map(|element| match element.local_name() {
            "textarea" => "HTMLTextAreaElement",
            _ => "HTMLInputElement",
        })
        .unwrap_or("HTMLInputElement")
}

pub(crate) fn text_control_set_selection_range_internal(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    start: u32,
    end: u32,
) -> bool {
    text_control_set_selection_range_with_direction_internal(
        scope,
        runtime_ptr,
        handle,
        start,
        end,
        "none",
    )
}

pub(crate) fn text_control_set_selection_range_with_direction_internal(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    start: u32,
    end: u32,
    direction: &str,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let end = clamp_text_control_offset(runtime, handle, end);
    let start = start.min(end);
    #[cfg(feature = "devtools")]
    runtime.note_text_control_range_set(handle);
    let changed = runtime.set_selection_range_with_direction(handle, start, end, direction);
    if changed {
        queue_text_control_select_event(scope, runtime_ptr, handle);
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    changed
}

pub(crate) fn replace_text_control_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
) -> bool {
    replace_text_control_selection_with_events(
        scope,
        runtime_ptr,
        handle,
        replacement_text,
        input_type,
        TextControlEditEvents::BeforeInputAndInput,
    )
}

pub(crate) fn replace_text_control_selection_for_insert_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
) -> bool {
    let multiline = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_textarea());
    // DOM InsertHTML skips beforeinput. Textareas use the fragment editing
    // command's unspecified inputType and null data, including for empty edits.
    replace_text_control_selection_with_events(
        scope,
        runtime_ptr,
        handle,
        replacement_text,
        if multiline {
            TextEditInputType::None
        } else {
            TextEditInputType::InsertText
        },
        TextControlEditEvents::InputOnly {
            include_noop: multiline,
            caret_start: None,
        },
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn replace_text_control_selection_after_beforeinput(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
    caret_start: Option<u32>,
) -> bool {
    replace_text_control_selection_with_events(
        scope,
        runtime_ptr,
        handle,
        replacement_text,
        input_type,
        TextControlEditEvents::InputOnly {
            include_noop: false,
            caret_start,
        },
    )
}

#[derive(Clone, Copy)]
enum TextControlEditEvents {
    BeforeInputAndInput,
    InputOnly {
        include_noop: bool,
        caret_start: Option<u32>,
    },
}

pub(crate) fn is_text_control_user_editable(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let dom = runtime.dom_host();
    if !is_text_control(runtime, handle)
        || !dom.is_connected(handle)
        || form_control_is_effectively_disabled(runtime, handle)
        || dom
            .element(handle)
            .is_none_or(|element| element.has_attribute("readonly"))
    {
        return false;
    }

    // Focus can outlive the editor until the next rendering update. Check
    // the current style again after event listeners have had a chance to hide it.
    let rendered = ElementRenderedState::read(runtime, handle);
    rendered.box_state() == ElementBoxState::Box
        && rendered
            .target_style()
            .is_some_and(|style| style.visibility_visible && !style.hides_contents)
}

/// A deletion by word that finds selected text removes only that text, and its
/// events report a plain deletion.
#[cfg(feature = "devtools")]
fn deletion_type_for_selection(
    requested_type: TextEditInputType,
    has_selected_text: impl Fn() -> bool,
) -> TextEditInputType {
    match requested_type {
        TextEditInputType::DeleteWordBackward if has_selected_text() => {
            TextEditInputType::DeleteContentBackward
        }
        TextEditInputType::DeleteWordForward if has_selected_text() => {
            TextEditInputType::DeleteContentForward
        }
        _ => requested_type,
    }
}

/// The second half of a surrogate pair is no text of its own. The deletion treats
/// such a selection as a caret behind the pair.
#[cfg(feature = "devtools")]
fn has_selected_text(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let units = utf16_units(&text_control_value(runtime, handle));
    let boundary = |offset: u32| utf16_scalar_boundary_at_or_after(&units, offset as usize);

    runtime.dom_host().element(handle).is_some_and(|element| {
        boundary(element.selection_start()) < boundary(element.selection_end())
    })
}

fn replace_text_control_selection_with_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
    events: TextControlEditEvents,
) -> bool {
    if !is_text_control(unsafe { &*runtime_ptr }, handle) {
        return false;
    }

    if matches!(events, TextControlEditEvents::BeforeInputAndInput) {
        let runtime = unsafe { &*runtime_ptr };
        let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
            return false;
        };
        #[cfg(feature = "devtools")]
        let input_type =
            deletion_type_for_selection(input_type, || has_selected_text(runtime, handle));

        if !dispatch_beforeinput(
            scope,
            runtime_ptr,
            handle,
            input_type,
            input_type.data(replacement_text),
        ) {
            return false;
        }
        // A listener can move the control into another live document.
        let runtime = unsafe { &*runtime_ptr };
        if !runtime.document_is_fully_active(document)
            || runtime.dom_host().owner_document_handle(handle) != Some(document)
        {
            return false;
        }
    }

    let runtime = unsafe { &*runtime_ptr };
    if !is_text_control_user_editable(runtime, handle) {
        return false;
    }
    let value = text_control_value(runtime, handle);
    let value_units = utf16_units(&value);
    let (start, end) = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map(|element| {
            let start = element.selection_start();
            let end = element.selection_end();
            if start <= end {
                (start, end)
            } else {
                (end, end)
            }
        })
        .unwrap_or_else(|| {
            let value_len = value_units.len() as u32;
            (value_len, value_len)
        });
    let start = (start as usize).min(value_units.len());
    let end = (end as usize).min(value_units.len()).max(start);
    #[cfg(feature = "devtools")]
    let (start, end, input_type) = {
        let (mut start, mut end, mut input_type) = (start, end, input_type);
        if matches!(
            input_type,
            TextEditInputType::DeleteContentBackward
                | TextEditInputType::DeleteContentForward
                | TextEditInputType::DeleteWordBackward
                | TextEditInputType::DeleteWordForward
        ) {
            // Recompute against the live selection after beforeinput. In particular,
            // never expose a temporary expanded deletion range to event listeners.
            start = utf16_scalar_boundary_at_or_after(&value_units, start);
            end = utf16_scalar_boundary_at_or_after(&value_units, end);
            input_type = deletion_type_for_selection(input_type, || start < end);
            if start == end {
                // Like Blink, do not show where the words of a password end.
                let is_password = runtime.dom_host().element(handle).is_some_and(|element| {
                    element.is_html_input() && element.input_type() == InputType::Password
                });
                match input_type {
                    TextEditInputType::DeleteContentBackward => {
                        start = utf16_previous_scalar_boundary(&value_units, start)
                    }
                    TextEditInputType::DeleteContentForward => {
                        end = utf16_next_scalar_boundary(&value_units, end)
                    }
                    TextEditInputType::DeleteWordBackward if is_password => start = 0,
                    TextEditInputType::DeleteWordForward if is_password => end = value_units.len(),
                    TextEditInputType::DeleteWordBackward => {
                        start = word_deletion_boundary(&value, start as u32, false) as usize
                    }
                    TextEditInputType::DeleteWordForward => {
                        end = word_deletion_boundary(&value, end as u32, true) as usize
                    }
                    _ => unreachable!(),
                }
            }
            if start == end {
                return false;
            }
        }
        (start, end, input_type)
    };
    let replacement_units = text_control_user_edit_replacement_units(
        runtime,
        handle,
        value_units.len(),
        start,
        end,
        replacement_text,
    );
    if matches!(
        events,
        TextControlEditEvents::InputOnly {
            include_noop: false,
            ..
        }
    ) && start == end
        && replacement_units.is_empty()
    {
        // The value setter also reports dirty/user-edited state changes. An
        // empty scripted input insertion must not turn those into an input event.
        return true;
    }
    let next_value = utf16_replace_units_range_lossy(
        &value_units,
        start,
        end.saturating_sub(start),
        &replacement_units,
    );

    let runtime = unsafe { &mut *runtime_ptr };
    let changed =
        runtime.set_input_value_from_user_edit(handle, &next_value, start as u32..end as u32);
    if changed {
        runtime.mark_text_control_change_pending(handle, &value);
    }
    let caret_start = match events {
        TextControlEditEvents::InputOnly {
            caret_start: Some(start),
            ..
        } => start as usize,
        _ => start,
    };
    let caret =
        u32::try_from(caret_start.saturating_add(replacement_units.len())).unwrap_or(u32::MAX);
    #[cfg(feature = "molio")]
    // ViewportEditing groups the marked range into one edit, including when
    // paste replaces an active composition. Preedit and cancel never push.
    if changed
        && !matches!(
            input_type,
            TextEditInputType::HistoryUndo
                | TextEditInputType::HistoryRedo
                | TextEditInputType::InsertCompositionText
                | TextEditInputType::InsertFromPaste
        )
    {
        crate::context_bootstrap::viewport_edit::ControlHistory::record(
            runtime,
            handle,
            value,
            start..end,
            next_value,
            caret as usize,
        );
    }
    let selection_changed =
        text_control_set_selection_range_internal(scope, runtime_ptr, handle, caret, caret);
    if changed
        || selection_changed
        || matches!(
            events,
            TextControlEditEvents::InputOnly {
                include_noop: true,
                ..
            }
        )
    {
        // beforeinput describes the request; input describes the text actually
        // inserted after single-line normalization and maxlength truncation.
        let inserted_text = String::from_utf16_lossy(&replacement_units);
        if let Some(event) =
            construct_input_event(scope, "input", input_type, input_type.data(&inserted_text))
        {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        }
    }
    changed || selection_changed || matches!(events, TextControlEditEvents::InputOnly { .. })
}

fn text_control_user_edit_replacement_units(
    runtime: &PageScriptHost,
    handle: DomHandle,
    current_value_len: usize,
    selection_start: usize,
    selection_end: usize,
    replacement_text: &str,
) -> Vec<u16> {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return Vec::new();
    };
    let replacement_text = if element.is_html_input() {
        Cow::Owned(normalize_single_line_text_insertion(replacement_text))
    } else {
        normalize_textarea_api_value(replacement_text)
    };
    let mut replacement_units = utf16_units(&replacement_text);

    let max_length = (element.is_html_textarea()
        || (element.is_html_input() && element.input_type().supports_text_length_validation()))
    .then(|| element.attribute("maxlength"))
    .flatten()
    .and_then(parse_non_negative_length_attribute);
    let Some(max_length) = max_length else {
        return replacement_units;
    };

    let selection_len = if runtime.active_element_handle() == Some(handle) {
        selection_end.saturating_sub(selection_start)
    } else {
        0
    };
    let base_len = current_value_len.saturating_sub(selection_len);
    let appendable_len = max_length.saturating_sub(base_len);
    if replacement_units.len() <= appendable_len {
        return replacement_units;
    }
    replacement_units.truncate(appendable_len);
    if replacement_units
        .last()
        .is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
    {
        let _ = replacement_units.pop();
    }
    replacement_units
}

fn normalize_single_line_text_insertion(value: &str) -> String {
    let value = value.trim_end_matches(['\r', '\n']);
    let mut normalized = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                normalized.push(' ');
            }
            '\n' => normalized.push(' '),
            _ => normalized.push(ch),
        }
    }
    normalized
}

fn current_selection_or_end(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value_len: u32,
) -> (u32, u32) {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map(|element| {
            let start = element.selection_start().min(value_len);
            let end = element.selection_end().min(value_len);
            if start <= end {
                (start, end)
            } else {
                (end, start)
            }
        })
        .unwrap_or((value_len, value_len))
}

pub(in crate::native_bridge) fn text_control_selection_start_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_uint32(0);
        return;
    };
    let Some(element) = selectable_text_control(unsafe { &*runtime_ptr }, handle) else {
        rv.set_null();
        return;
    };
    rv.set_uint32(element.selection_start());
}

pub(in crate::native_bridge) fn text_control_selection_start_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !supports_variable_length_selection(runtime, handle) {
        throw_invalid_selection_state(scope);
        return;
    }
    let owner = text_control_selection_idl_owner(runtime, handle);
    let value = args.get(0);
    let Some(next) = text_control_selection_offset_value(scope, value, owner, "selectionStart")
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let next = clamp_text_control_offset(runtime, handle, next);
    if runtime.set_selection_start(handle, next) {
        queue_text_control_select_event(scope, runtime_ptr, handle);
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn text_control_selection_end_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_uint32(0);
        return;
    };
    let Some(element) = selectable_text_control(unsafe { &*runtime_ptr }, handle) else {
        rv.set_null();
        return;
    };
    rv.set_uint32(element.selection_end());
}

pub(in crate::native_bridge) fn text_control_selection_end_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !supports_variable_length_selection(runtime, handle) {
        throw_invalid_selection_state(scope);
        return;
    }
    let owner = text_control_selection_idl_owner(runtime, handle);
    let value = args.get(0);
    let Some(next) = text_control_selection_offset_value(scope, value, owner, "selectionEnd")
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let next = clamp_text_control_offset(runtime, handle, next);
    // At mouse focus, setting selectionEnd can establish a range from the
    // initial caret even if the same end was cached. Setting only the start
    // cannot extend a caret at zero.
    #[cfg(feature = "devtools")]
    runtime.note_text_control_range_set(handle);
    if runtime.set_selection_end(handle, next) {
        queue_text_control_select_event(scope, runtime_ptr, handle);
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn text_control_selection_direction_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let Some(element) = selectable_text_control(unsafe { &*runtime_ptr }, handle) else {
        rv.set_null();
        return;
    };
    rv.set(v8str(scope, element.selection_direction()).into());
}

pub(in crate::native_bridge) fn text_control_selection_direction_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !supports_variable_length_selection(runtime, handle) {
        throw_invalid_selection_state(scope);
        return;
    }
    let owner = text_control_selection_idl_owner(runtime, handle);
    let value = args.get(0);
    let Some(direction) =
        form_dom_string_property_value(scope, value, owner, "selectionDirection", false)
    else {
        return;
    };
    if unsafe { &mut *runtime_ptr }.set_selection_direction(handle, &direction) {
        queue_text_control_select_event(scope, runtime_ptr, handle);
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn text_control_set_selection_range_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let Some(parsed) = webidl::parse_args::<TextControlSetSelectionRangeArgs>(scope, &args) else {
        return;
    };
    if !supports_variable_length_selection(unsafe { &*runtime_ptr }, handle) {
        throw_invalid_selection_state(scope);
        return;
    }
    text_control_set_selection_range_with_direction_internal(
        scope,
        runtime_ptr,
        handle,
        parsed.start,
        parsed.end,
        parsed.direction.as_deref().unwrap_or("none"),
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn text_control_set_range_text_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let Some(parsed) = webidl::parse_args::<TextControlSetRangeTextArgs>(scope, &args) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !supports_variable_length_selection(runtime, handle) {
        throw_invalid_selection_state(scope);
        return;
    }

    let value = text_control_value(runtime, handle);
    let value_units = utf16_units(&value);
    let value_len = value_units.len() as u32;
    let (current_start, current_end) = current_selection_or_end(runtime, handle, value_len);
    let start = parsed.start.unwrap_or(current_start);
    let end = parsed.end.unwrap_or(current_end);
    // Validate before clamping so reversed out-of-bounds ranges still throw.
    if end < start {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "The end offset is less than the start offset.",
        );
        return;
    }
    let start = start.min(value_len);
    let end = end.min(value_len);

    let replacement_units = utf16_units(&parsed.replacement);
    let replacement_len = replacement_units.len() as u32;
    let next_value = utf16_replace_units_range_lossy(
        &value_units,
        start as usize,
        end.saturating_sub(start) as usize,
        &replacement_units,
    );

    let mode = parsed.selection_mode.as_deref().unwrap_or("preserve");
    if !matches!(mode, "select" | "start" | "end" | "preserve") {
        throw_type_error(scope, "Invalid selectionMode.");
        return;
    }

    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_input_value_replacing(handle, &next_value, Some(start..end));
    let replacement_end = start + replacement_len;
    let (next_start, next_end) = match mode {
        "select" => (start, replacement_end),
        "start" => (start, start),
        "end" => (replacement_end, replacement_end),
        _ => (
            preserve_selection_position(
                current_start,
                start,
                end,
                replacement_end,
                replacement_len,
            ),
            preserve_selection_position(current_end, start, end, replacement_end, replacement_len),
        ),
    };
    // A replacement can change the focused control's content without moving the caret.
    let focused_value_changed = runtime.active_element_handle() == Some(handle)
        && text_control_value(runtime, handle) != value;
    let range_changed =
        text_control_set_selection_range_internal(scope, runtime_ptr, handle, next_start, next_end);
    if focused_value_changed && !range_changed {
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    rv.set_undefined();
}

fn preserve_selection_position(
    position: u32,
    start: u32,
    end: u32,
    replacement_end: u32,
    replacement_len: u32,
) -> u32 {
    if position <= start {
        return position;
    }
    if position >= end {
        let replaced_len = end - start;
        return if replacement_len >= replaced_len {
            position.saturating_add(replacement_len - replaced_len)
        } else {
            position.saturating_sub(replaced_len - replacement_len)
        };
    }
    replacement_end
}

pub(in crate::native_bridge) fn text_control_select_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    // The setter clamps the end to the current UTF-16 value length.
    text_control_set_selection_range_internal(scope, runtime_ptr, handle, 0, u32::MAX);
    rv.set_undefined();
}
