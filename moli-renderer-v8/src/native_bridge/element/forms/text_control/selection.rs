use std::borrow::Cow;

use super::events::{queue_text_control_select_event, queue_text_control_selection_change_event};
use super::value::{
    clamp_text_control_offset, is_text_control, normalize_textarea_api_value,
    selectable_text_control, supports_variable_length_selection,
};
use super::*;
use crate::dom::forms::parse_non_negative_length_attribute;
#[cfg(feature = "devtools")]
use crate::native_bridge::element::dispatch_beforeinput;
use crate::native_bridge::element::{
    TextEditInputType, construct_input_event, form_control_is_effectively_disabled,
    rendered_state::{ElementBoxState, ElementRenderedState},
};
#[cfg(feature = "devtools")]
use crate::util::{
    utf16_next_scalar_boundary, utf16_previous_scalar_boundary, utf16_scalar_boundary_at_or_after,
};
use crate::util::{utf16_units, v8str};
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
    #[webidl(required, converter = "raw")]
    replacement: webidl::DomString16,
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
    // Setting a range or selectionEnd during mouse focus can reassert an
    // existing range. Updating only its start or direction cannot.
    #[cfg(feature = "devtools")]
    runtime.note_text_control_range_set(handle);
    apply_text_control_selection(scope, runtime_ptr, handle, start, end, direction)
}

fn apply_text_control_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    start: u32,
    end: u32,
    direction: &str,
) -> bool {
    let changed =
        unsafe { &mut *runtime_ptr }.set_text_control_selection(handle, start, end, direction);
    finish_text_control_selection_update(scope, runtime_ptr, handle, changed);
    changed
}

fn finish_text_control_selection_update(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    changed: bool,
) {
    restore_focused_text_control_selection(scope, runtime_ptr, handle);
    if changed {
        queue_text_control_select_event(scope, runtime_ptr, handle);
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
}

pub(crate) fn restore_focused_text_control_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    // The control's cached offsets and the Document's Selection are separate.
    // Even an unchanged setter restores a cleared/replaced Selection while the
    // control is focused. Background changes must only update the cache.
    if unsafe { &*runtime_ptr }.active_element_handle() == Some(handle)
        && crate::context_bootstrap::focus_element_selection(scope, runtime_ptr, handle).is_some()
    {
        unsafe { &mut *runtime_ptr }.note_text_control_selection(handle);
    }
}

#[cfg(feature = "devtools")]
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
        true,
    )
}

pub(crate) fn replace_text_control_selection_for_insert_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    single_text_node: bool,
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
        if multiline {
            TextControlEditEvents::TextareaHtml { single_text_node }
        } else {
            TextControlEditEvents::InputOnly { caret_start: None }
        },
        false,
    )
}

pub(crate) fn replace_text_control_selection_with_input_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
    caret_start: Option<u32>,
    user_initiated: bool,
) -> bool {
    replace_text_control_selection_with_events(
        scope,
        runtime_ptr,
        handle,
        replacement_text,
        input_type,
        TextControlEditEvents::InputOnly { caret_start },
        user_initiated,
    )
}

#[derive(Clone, Copy)]
enum TextControlEditEvents {
    #[cfg(feature = "devtools")]
    BeforeInputAndInput,
    InputOnly {
        caret_start: Option<u32>,
    },
    TextareaHtml {
        single_text_node: bool,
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

fn replace_text_control_selection_with_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    replacement_text: &str,
    input_type: TextEditInputType,
    events: TextControlEditEvents,
    user_initiated: bool,
) -> bool {
    if !is_text_control(unsafe { &*runtime_ptr }, handle) {
        return false;
    }

    #[cfg(feature = "devtools")]
    if matches!(events, TextControlEditEvents::BeforeInputAndInput) {
        let runtime = unsafe { &*runtime_ptr };
        let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
            return false;
        };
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
    #[cfg(feature = "devtools")]
    let clipboard_edit = matches!(
        input_type,
        TextEditInputType::InsertFromPaste | TextEditInputType::DeleteByCut
    );
    #[cfg(not(feature = "devtools"))]
    let clipboard_edit = false;
    let handle = if clipboard_edit {
        let Some(active) = runtime.active_element_handle() else {
            return false;
        };
        active
    } else {
        handle
    };
    if !is_text_control_user_editable(runtime, handle) {
        return false;
    }
    if clipboard_edit
        && runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_none_or(|element| {
                !(element.is_html_textarea()
                    || (element.is_html_input()
                        && matches!(
                            element.input_type(),
                            InputType::Text
                                | InputType::Search
                                | InputType::Tel
                                | InputType::Url
                                | InputType::Email
                                | InputType::Password
                                | InputType::Number
                        )))
            })
    {
        return false;
    }
    let value = runtime.dom_host().text_control_editing_value(handle);
    let value_units = value.utf16_units();
    let selection = runtime.text_control_selection(handle);
    let (start, end) = selection
        .map(|selection| {
            let start = selection.start;
            let end = selection.end;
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
    let (start, end) = {
        let (mut start, mut end) = (start, end);
        if matches!(
            input_type,
            TextEditInputType::DeleteContentBackward | TextEditInputType::DeleteContentForward
        ) {
            // Recompute against the live selection after beforeinput. In particular,
            // never expose a temporary expanded deletion range to event listeners.
            start = utf16_scalar_boundary_at_or_after(&value_units, start);
            end = utf16_scalar_boundary_at_or_after(&value_units, end);
            if start == end {
                match input_type {
                    TextEditInputType::DeleteContentBackward => {
                        start = utf16_previous_scalar_boundary(&value_units, start)
                    }
                    TextEditInputType::DeleteContentForward => {
                        end = utf16_next_scalar_boundary(&value_units, end)
                    }
                    _ => unreachable!(),
                }
            }
            if start == end {
                return false;
            }
        }
        (start, end)
    };
    let Some(replacement_units) = text_control_user_edit_replacement_units(
        runtime,
        handle,
        &value_units,
        start,
        end,
        replacement_text,
    ) else {
        return false;
    };
    if matches!(events, TextControlEditEvents::InputOnly { .. })
        && start == end
        && replacement_units.is_empty()
    {
        // The value setter also reports dirty/user-edited state changes. An
        // empty scripted input insertion must not turn those into an input event.
        return true;
    }
    let next_value =
        value.replace_utf16_range(start, end.saturating_sub(start), &replacement_units);

    let runtime = unsafe { &mut *runtime_ptr };
    let changed =
        runtime.set_input_value_from_user_edit(handle, &next_value, start as u32..end as u32);
    if changed && user_initiated {
        runtime
            .dom_host_mut()
            .mark_text_control_user_validity_pending(handle);
    }
    let caret = match events {
        TextControlEditEvents::InputOnly {
            caret_start: Some(start),
        } => (start as usize).saturating_add(replacement_units.len()),
        // At the end of a textarea a directly inserted Text node keeps its
        // final newline in the value but places the caret just before it.
        // A maxlength truncation can leave a different newline at the end.
        TextControlEditEvents::TextareaHtml {
            single_text_node: true,
        } if end == value_units.len()
            && replacement_text.ends_with('\n')
            && replacement_units.len() == replacement_text.encode_utf16().count() =>
        {
            start + replacement_units.len() - 1
        }
        _ => start + replacement_units.len(),
    };
    let caret = u32::try_from(caret).unwrap_or(u32::MAX);
    let selection_changed =
        text_control_set_selection_range_internal(scope, runtime_ptr, handle, caret, caret);
    if changed || selection_changed || matches!(events, TextControlEditEvents::TextareaHtml { .. })
    {
        // A viewport paste may replace a marked range. The viewport records
        // it and completed compositions against the value before preedit.
        #[cfg(feature = "molio")]
        let grouped = matches!(
            input_type,
            TextEditInputType::InsertCompositionText | TextEditInputType::InsertFromViewportPaste
        );
        #[cfg(not(feature = "molio"))]
        let grouped = false;
        if changed && !grouped {
            unsafe { &mut *runtime_ptr }.record_text_control_edit(
                handle,
                selection,
                &value_units,
                start..end,
            );
        }
        // beforeinput describes the request; input describes the text actually
        // inserted after single-line normalization and maxlength truncation.
        let inserted_text = String::from_utf16_lossy(&replacement_units);
        if let Some(event) =
            construct_input_event(scope, "input", input_type, input_type.data(&inserted_text))
        {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        }
    }
    changed
        || selection_changed
        || matches!(
            events,
            TextControlEditEvents::InputOnly { .. } | TextControlEditEvents::TextareaHtml { .. }
        )
}

fn text_control_user_edit_replacement_units(
    runtime: &PageScriptHost,
    handle: DomHandle,
    current_value: &[u16],
    selection_start: usize,
    selection_end: usize,
    replacement_text: &str,
) -> Option<Vec<u16>> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    if element.is_html_input() && element.input_type() == InputType::Number {
        let units = number_input_replacement_units(
            &current_value[..selection_start],
            &current_value[selection_end..],
            replacement_text,
        );
        // Rejecting a keystroke must leave even a nonempty selection untouched.
        return (replacement_text.is_empty() || !units.is_empty()).then_some(units);
    }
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
        return Some(replacement_units);
    };

    let selection_len = if runtime.active_element_handle() == Some(handle) {
        selection_end.saturating_sub(selection_start)
    } else {
        0
    };
    let base_len = current_value.len().saturating_sub(selection_len);
    let appendable_len = max_length.saturating_sub(base_len);
    if replacement_units.len() <= appendable_len {
        return Some(replacement_units);
    }
    replacement_units.truncate(appendable_len);
    if replacement_units
        .last()
        .is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
    {
        let _ = replacement_units.pop();
    }
    Some(replacement_units)
}

// Filter the insertion against both sides of the caret. Incomplete numbers
// such as "-" and "1e+" must stay editable until the next keystroke.
fn number_input_replacement_units(before: &[u16], after: &[u16], text: &str) -> Vec<u16> {
    let exponent = |unit: &u16| *unit == u16::from(b'e') || *unit == u16::from(b'E');
    let sign = |unit: &u16| *unit == u16::from(b'+') || *unit == u16::from(b'-');
    let dot = u16::from(b'.');
    let mut has_dot = before.contains(&dot) || after.contains(&dot);
    let mut in_exponent = before.iter().any(exponent);
    let suffix_exponent = after.iter().any(exponent);
    let sign_on_right = after.first().is_some_and(sign);
    let mut signs = before.iter().chain(after).filter(|unit| sign(unit)).count();
    let mut at_start = before.is_empty();
    let mut after_marker = before.last().is_some_and(exponent);
    let mut units = Vec::new();
    for byte in text.bytes() {
        let has_exponent = in_exponent || suffix_exponent;
        match byte {
            b'0'..=b'9' if !sign_on_right || !(at_start || after_marker) => {}
            b'.' if !has_dot && !in_exponent && !sign_on_right => has_dot = true,
            b'e' | b'E' if !has_exponent && !after.contains(&dot) => in_exponent = true,
            // A second sign may be waiting for its exponent ("1-2" can
            // become "1e-2"). Never silently turn such text into "12".
            b'+' | b'-'
                if signs < 2
                    && !sign_on_right
                    && (!has_exponent || after_marker || (at_start && byte == b'-')) =>
            {
                signs += 1;
            }
            _ => continue,
        }
        at_start = false;
        after_marker = matches!(byte, b'e' | b'E');
        units.push(u16::from(byte));
    }
    units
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
        .text_control_selection(handle)
        .map(|selection| {
            let start = selection.start.min(value_len);
            let end = selection.end.min(value_len);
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
    let runtime = unsafe { &*runtime_ptr };
    if selectable_text_control(runtime, handle).is_none() {
        rv.set_null();
        return;
    }
    let value = runtime
        .text_control_selection(handle)
        .map(|selection| selection.start)
        .unwrap_or(0);
    rv.set_uint32(value);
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
    let runtime = unsafe { &*runtime_ptr };
    let next = clamp_text_control_offset(runtime, handle, next);
    if let Some(current) = runtime.text_control_selection(handle) {
        apply_text_control_selection(
            scope,
            runtime_ptr,
            handle,
            next,
            next.max(current.end),
            current.direction,
        );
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
    let runtime = unsafe { &*runtime_ptr };
    if selectable_text_control(runtime, handle).is_none() {
        rv.set_null();
        return;
    }
    let value = runtime
        .text_control_selection(handle)
        .map(|selection| selection.end)
        .unwrap_or(0);
    rv.set_uint32(value);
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
    let runtime = unsafe { &*runtime_ptr };
    let next = clamp_text_control_offset(runtime, handle, next);
    if let Some(current) = runtime.text_control_selection(handle) {
        text_control_set_selection_range_with_direction_internal(
            scope,
            runtime_ptr,
            handle,
            current.start.min(next),
            next,
            current.direction,
        );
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
    let runtime = unsafe { &*runtime_ptr };
    if selectable_text_control(runtime, handle).is_none() {
        rv.set_null();
        return;
    }
    let direction = runtime
        .text_control_selection(handle)
        .map(|selection| selection.direction)
        .unwrap_or("none");
    rv.set(v8str(scope, direction).into());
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
    if let Some(current) = unsafe { &*runtime_ptr }.text_control_selection(handle) {
        apply_text_control_selection(
            scope,
            runtime_ptr,
            handle,
            current.start,
            current.end,
            &direction,
        );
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

    let value = text_control_value_dom_string(runtime, handle);
    let value_units = value.utf16_units();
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

    let replacement_units = parsed.replacement.0;
    let replacement_len = replacement_units.len() as u32;
    let next_value = value.replace_utf16_range(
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
    let value_changed = text_control_value_dom_string(runtime, handle) != value;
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
    let focused_value_changed = value_changed && runtime.active_element_handle() == Some(handle);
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

pub(crate) fn select_text_control_contents(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    // The setter clamps the end to the current UTF-16 value length.
    text_control_set_selection_range_internal(scope, runtime_ptr, handle, 0, u32::MAX);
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
    if unsafe { &*runtime_ptr }.text_control_has_selection_editor(handle) {
        select_text_control_contents(scope, runtime_ptr, handle);
    }
    crate::native_bridge::element::focus_element_preserving_selection(scope, runtime_ptr, handle);
    // Focus listeners may redirect focus, replace the value, or set a different
    // cached selection. Restore only the state left by those listeners.
    restore_focused_text_control_selection(scope, runtime_ptr, handle);
    rv.set_undefined();
}
