pub(crate) use moli_webapi::events::subclasses::construct_native_clipboard_event as construct_clipboard_event;
pub(super) use moli_webapi::events::subclasses::construct_native_input_event as construct_editing_input_event;
#[cfg(any(test, feature = "devtools"))]
use moli_webapi::events::subclasses::construct_native_keyboard_event;
pub(crate) use moli_webapi::events::subclasses::{
    construct_native_command_event as construct_command_event,
    construct_native_form_data_event as construct_form_data_event,
    construct_native_interest_event as construct_interest_event,
    construct_native_toggle_event as construct_toggle_event,
};
use moli_webapi::events::subclasses::{
    construct_native_focus_event, construct_native_submit_event,
};
#[cfg(any(test, feature = "devtools"))]
mod devtools;
#[cfg(any(test, feature = "devtools"))]
pub(crate) use devtools::construct_drag_event_with_related_target;
#[cfg(test)]
pub(crate) use devtools::{
    construct_mouse_event_with_detail_and_modifiers, construct_pointer_event, construct_wheel_event,
};
#[cfg(feature = "devtools")]
pub(crate) use devtools::{
    construct_mouse_event_with_detail_for_target,
    construct_mouse_event_with_related_target_for_target,
    construct_pointer_event_with_related_target_for_target,
    construct_sampled_pointer_event_for_target, construct_transfer_input_event,
    construct_wheel_event_for_target,
};

use crate::{document_runtime::DomHandle, native_bridge::PageScriptHost};
pub(crate) use moli_webapi::events::subclasses::InputEventCoordinates;
use moli_webapi::events::subclasses::{
    MouseEventInit, PointerEventProperties, construct_native_activation_pointer_event,
};
use moli_webapi::events::{construct_native_event, init::EventInit, state::mark_event_trusted};

#[derive(Clone, Copy)]
pub(crate) enum ClickEventSource<'a> {
    Pointer {
        pointer_id: i32,
        pointer_type: &'a str,
    },
    UserAgent,
    Script,
}

impl<'a> From<&'a PointerEventProperties> for ClickEventSource<'a> {
    fn from(pointer: &'a PointerEventProperties) -> Self {
        Self::Pointer {
            pointer_id: pointer.pointer_id,
            pointer_type: &pointer.pointer_type,
        }
    }
}

impl ClickEventSource<'_> {
    pub(in crate::native_bridge::element) fn is_trusted(self) -> bool {
        !matches!(self, Self::Script)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TextEditInputType {
    None,
    FormatBackColor,
    FormatBold,
    FormatFontColor,
    FormatFontName,
    FormatIndent,
    FormatItalic,
    FormatJustifyCenter,
    FormatJustifyFull,
    FormatJustifyLeft,
    FormatJustifyRight,
    FormatOutdent,
    FormatRemove,
    FormatStrikeThrough,
    FormatSubscript,
    FormatSuperscript,
    FormatUnderline,
    InsertText,
    #[cfg(feature = "molio")]
    InsertCompositionText,
    InsertHorizontalRule,
    InsertLineBreak,
    InsertLink,
    InsertOrderedList,
    InsertParagraph,
    InsertUnorderedList,
    #[cfg(feature = "devtools")]
    InsertFromDrop,
    #[cfg(feature = "molio")]
    InsertFromViewportPaste,
    #[cfg(feature = "devtools")]
    InsertFromPaste,
    #[cfg(any(feature = "devtools", feature = "molio"))]
    DeleteByCut,
    DeleteContentBackward,
    DeleteContentForward,
    DeleteWordBackward,
    DeleteWordForward,
    HistoryUndo,
    HistoryRedo,
}

impl TextEditInputType {
    pub(crate) fn deletion(forward: bool, by_word: bool) -> Self {
        match (forward, by_word) {
            (false, false) => Self::DeleteContentBackward,
            (true, false) => Self::DeleteContentForward,
            (false, true) => Self::DeleteWordBackward,
            (true, true) => Self::DeleteWordForward,
        }
    }

    pub(crate) fn deletion_direction(self) -> Option<bool> {
        match self {
            Self::DeleteContentBackward | Self::DeleteWordBackward => Some(false),
            Self::DeleteContentForward | Self::DeleteWordForward => Some(true),
            _ => None,
        }
    }

    pub(crate) fn deletes_word(self) -> bool {
        matches!(self, Self::DeleteWordForward | Self::DeleteWordBackward)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::FormatBackColor => "formatBackColor",
            Self::FormatBold => "formatBold",
            Self::FormatFontColor => "formatFontColor",
            Self::FormatFontName => "formatFontName",
            Self::FormatIndent => "formatIndent",
            Self::FormatItalic => "formatItalic",
            Self::FormatJustifyCenter => "formatJustifyCenter",
            Self::FormatJustifyFull => "formatJustifyFull",
            Self::FormatJustifyLeft => "formatJustifyLeft",
            Self::FormatJustifyRight => "formatJustifyRight",
            Self::FormatOutdent => "formatOutdent",
            Self::FormatRemove => "formatRemove",
            Self::FormatStrikeThrough => "formatStrikeThrough",
            Self::FormatSubscript => "formatSubscript",
            Self::FormatSuperscript => "formatSuperscript",
            Self::FormatUnderline => "formatUnderline",
            Self::InsertText => "insertText",
            #[cfg(feature = "molio")]
            Self::InsertCompositionText => "insertCompositionText",
            Self::InsertHorizontalRule => "insertHorizontalRule",
            Self::InsertLineBreak => "insertLineBreak",
            Self::InsertLink => "insertLink",
            Self::InsertOrderedList => "insertOrderedList",
            Self::InsertParagraph => "insertParagraph",
            Self::InsertUnorderedList => "insertUnorderedList",
            #[cfg(feature = "devtools")]
            Self::InsertFromDrop => "insertFromDrop",
            #[cfg(feature = "molio")]
            Self::InsertFromViewportPaste => "insertFromPaste",
            #[cfg(feature = "devtools")]
            Self::InsertFromPaste => "insertFromPaste",
            #[cfg(any(feature = "devtools", feature = "molio"))]
            Self::DeleteByCut => "deleteByCut",
            Self::DeleteContentBackward => "deleteContentBackward",
            Self::DeleteContentForward => "deleteContentForward",
            Self::DeleteWordBackward => "deleteWordBackward",
            Self::DeleteWordForward => "deleteWordForward",
            Self::HistoryUndo => "historyUndo",
            Self::HistoryRedo => "historyRedo",
        }
    }

    pub(crate) fn data(self, text: &str) -> Option<&str> {
        match self {
            Self::FormatBackColor
            | Self::FormatFontColor
            | Self::FormatFontName
            | Self::InsertText
            | Self::InsertLink => Some(text),
            #[cfg(feature = "molio")]
            Self::InsertCompositionText | Self::InsertFromViewportPaste => Some(text),
            #[cfg(feature = "devtools")]
            Self::InsertFromDrop => Some(text),
            #[cfg(feature = "devtools")]
            Self::InsertFromPaste => (!text.is_empty()).then_some(text),
            #[cfg(any(feature = "devtools", feature = "molio"))]
            Self::DeleteByCut => None,
            Self::None
            | Self::FormatBold
            | Self::FormatIndent
            | Self::FormatItalic
            | Self::FormatJustifyCenter
            | Self::FormatJustifyFull
            | Self::FormatJustifyLeft
            | Self::FormatJustifyRight
            | Self::FormatOutdent
            | Self::FormatRemove
            | Self::FormatStrikeThrough
            | Self::FormatSubscript
            | Self::FormatSuperscript
            | Self::FormatUnderline
            | Self::InsertHorizontalRule
            | Self::InsertLineBreak
            | Self::InsertOrderedList
            | Self::InsertParagraph
            | Self::InsertUnorderedList
            | Self::DeleteContentBackward
            | Self::DeleteContentForward
            | Self::DeleteWordBackward
            | Self::DeleteWordForward
            | Self::HistoryUndo
            | Self::HistoryRedo => None,
        }
    }
}

#[cfg(any(test, feature = "devtools"))]
fn keyboard_event_legacy_codes(event_type: &str, key: &str, code: &str) -> (u32, u32, u32) {
    let char_code = keyboard_event_char_code(event_type, key);
    let mut key_code = keyboard_event_key_code(key, code);
    if event_type == "keypress" && char_code != 0 {
        key_code = char_code;
    }
    let which = if event_type == "keypress" && char_code != 0 {
        char_code
    } else {
        key_code
    };
    (char_code, key_code, which)
}

#[cfg(any(test, feature = "devtools"))]
fn keyboard_event_char_code(event_type: &str, key: &str) -> u32 {
    if event_type != "keypress" {
        return 0;
    }
    if key == "Enter" {
        return 13;
    }
    let mut chars = key.chars();
    let Some(ch) = chars.next() else {
        return 0;
    };
    if chars.next().is_some() || ch.is_control() {
        return 0;
    }
    ch as u32
}

#[cfg(any(test, feature = "devtools"))]
fn keyboard_event_key_code(key: &str, code: &str) -> u32 {
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Clear" => 12,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" | "Esc" => 27,
        " " | "Space" | "Spacebar" => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" | "Left" => 37,
        "ArrowUp" | "Up" => 38,
        "ArrowRight" | "Right" => 39,
        "ArrowDown" | "Down" => 40,
        "PrintScreen" => 44,
        "Insert" => 45,
        "Delete" | "Del" => 46,
        "Meta" | "OS" => 91,
        "ContextMenu" => 93,
        "NumLock" => 144,
        "ScrollLock" => 145,
        _ => keyboard_event_key_code_for_code(code)
            .or_else(|| keyboard_event_key_code_for_printable_key(key))
            .unwrap_or(0),
    }
}

#[cfg(any(test, feature = "devtools"))]
fn keyboard_event_key_code_for_code(code: &str) -> Option<u32> {
    if let Some(suffix) = code.strip_prefix("Key")
        && suffix.len() == 1
    {
        let ch = suffix.as_bytes()[0];
        if ch.is_ascii_uppercase() {
            return Some(ch as u32);
        }
    }

    if let Some(digit) = code.strip_prefix("Digit").and_then(single_ascii_digit) {
        return Some(b'0' as u32 + digit as u32);
    }
    if let Some(digit) = code.strip_prefix("Numpad").and_then(single_ascii_digit) {
        return Some(96 + digit as u32);
    }
    if let Some(function) = code
        .strip_prefix('F')
        .and_then(|value| value.parse::<u32>().ok())
        && (1..=24).contains(&function)
    {
        return Some(111 + function);
    }

    Some(match code {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" | "NumpadEnter" => 13,
        "ShiftLeft" | "ShiftRight" => 16,
        "ControlLeft" | "ControlRight" => 17,
        "AltLeft" | "AltRight" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "Space" => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "PrintScreen" => 44,
        "Insert" => 45,
        "Delete" => 46,
        "MetaLeft" | "MetaRight" | "OSLeft" | "OSRight" => 91,
        "ContextMenu" => 93,
        "NumpadMultiply" => 106,
        "NumpadAdd" => 107,
        "NumpadSeparator" | "NumpadComma" => 108,
        "NumpadSubtract" => 109,
        "NumpadDecimal" => 110,
        "NumpadDivide" => 111,
        "NumLock" => 144,
        "ScrollLock" => 145,
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        "IntlBackslash" => 226,
        _ => return None,
    })
}

#[cfg(any(test, feature = "devtools"))]
fn single_ascii_digit(value: &str) -> Option<u8> {
    if value.len() != 1 {
        return None;
    }
    let digit = value.as_bytes()[0];
    digit.is_ascii_digit().then_some(digit - b'0')
}

#[cfg(any(test, feature = "devtools"))]
fn keyboard_event_key_code_for_printable_key(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(match ch {
        'a'..='z' => ch.to_ascii_uppercase() as u32,
        'A'..='Z' | '0'..='9' => ch as u32,
        ' ' => 32,
        ';' | ':' => 186,
        '=' | '+' => 187,
        ',' | '<' => 188,
        '-' | '_' => 189,
        '.' | '>' => 190,
        '/' | '?' => 191,
        '`' | '~' => 192,
        '[' | '{' => 219,
        '\\' | '|' => 220,
        ']' | '}' => 221,
        '\'' | '"' => 222,
        _ => return None,
    })
}

fn mouse_event_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
    related_target: Option<v8::Local<'s, v8::Value>>,
    view: Option<v8::Local<'s, v8::Object>>,
) -> Option<MouseEventInit<'s>> {
    let is_boundary = matches!(event_type, "mouseenter" | "mouseleave");
    MouseEventInit::from_native(
        scope,
        EventInit {
            bubbles: !is_boundary,
            cancelable: !is_boundary,
            composed: !is_boundary,
        },
        coordinates,
        detail,
        button,
        buttons,
        modifiers,
        related_target,
        view,
    )
}

#[cfg(any(feature = "devtools", test))]
#[derive(Clone, Copy)]
pub(crate) struct TouchEventPoint<'s> {
    pub identifier: i32,
    pub coordinates: InputEventCoordinates,
    pub page: (f64, f64),
    pub target: v8::Local<'s, v8::Object>,
    pub is_target_touch: bool,
}

#[cfg(any(feature = "devtools", test))]
pub(crate) fn construct_touch_event_with_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    active_points: &[TouchEventPoint<'s>],
    changed_points: &[TouchEventPoint<'s>],
) -> Option<v8::Local<'s, v8::Object>> {
    let touches = construct_touches(scope, active_points)?;
    let target_touches = touches
        .iter()
        .copied()
        .zip(active_points)
        .filter_map(|(touch, point)| point.is_target_touch.then_some(touch))
        .collect();
    let changed_touches = construct_touches(scope, changed_points)?;
    crate::context_bootstrap::construct_native_touch_event(
        scope,
        event_type,
        touches,
        target_touches,
        changed_touches,
    )
}

#[cfg(any(feature = "devtools", test))]
fn construct_touches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: &[TouchEventPoint<'s>],
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    points
        .iter()
        .map(|point| {
            crate::context_bootstrap::construct_native_touch(
                scope,
                point.identifier,
                point.target,
                point.coordinates,
                point.page,
            )
        })
        .collect()
}

#[cfg(any(test, feature = "devtools"))]
pub(crate) fn construct_keyboard_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    key: &str,
    code: &str,
    alt: bool,
    ctrl: bool,
    meta: bool,
    shift: bool,
    repeat: bool,
    location: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let (char_code, key_code, which) = keyboard_event_legacy_codes(event_type, key, code);
    construct_native_keyboard_event(
        scope, event_type, key, code, alt, ctrl, meta, shift, repeat, location, char_code,
        key_code, which,
    )
}

pub(crate) fn construct_focus_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    related_target: Option<v8::Local<'s, v8::Value>>,
    bubbles: bool,
    view: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let event = construct_native_focus_event(scope, event_type, related_target, bubbles, view)?;
    mark_event_trusted(scope, event);
    Some(event)
}

/// The caller enters the target Window's realm before dispatch. The Window
/// itself is the view, and there is no related element across documents.
pub(crate) fn construct_window_focus_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let view = scope.get_current_context().global(scope);
    construct_focus_event(scope, event_type, None, false, Some(view))
}

/// An element's focus event carries its Document's Window as `view` and is
/// created in that Document's Realm.
pub(crate) fn construct_element_focus_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    related_target: Option<v8::Local<'s, v8::Value>>,
    bubbles: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let view = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(target)
        .and_then(|document| {
            crate::native_bridge::document::document_associated_window_for_handle(
                scope,
                runtime_ptr,
                document,
            )
        });
    let context =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    construct_focus_event(scope, event_type, related_target, bubbles, view)
}

pub(crate) fn construct_input_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    input_type: TextEditInputType,
    data: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    construct_editing_input_event(scope, event_type, input_type.as_str(), data, None)
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_text_input_event_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    text: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    crate::context_bootstrap::construct_original_text_input_event(scope, text)
}

pub(crate) fn construct_simple_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let event = construct_native_event(
        scope,
        event_type,
        EventInit {
            bubbles,
            cancelable,
            composed,
        },
    )?;
    mark_event_trusted(scope, event);
    Some(event)
}

pub(crate) fn construct_submit_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    submitter: Option<v8::Local<'s, v8::Value>>,
    bubbles: bool,
    cancelable: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    construct_native_submit_event(scope, submitter, bubbles, cancelable)
}

pub(crate) fn construct_simple_event_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    construct_simple_event(scope, event_type, bubbles, cancelable, composed)
}

pub(in crate::native_bridge::element) fn construct_click_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
    view: Option<v8::Local<'s, v8::Object>>,
    source: ClickEventSource<'_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let init = mouse_event_init(
        scope,
        event_type,
        coordinates,
        if event_type == "contextmenu" {
            0
        } else {
            detail
        },
        button,
        buttons,
        modifiers,
        None,
        view,
    )?;
    // Only the pointer identity carries over to click, auxclick and contextmenu.
    let (pointer_id, pointer_type, positionless) = match source {
        ClickEventSource::Pointer {
            pointer_id,
            pointer_type,
        } => (pointer_id, pointer_type, false),
        ClickEventSource::UserAgent | ClickEventSource::Script => (-1, "", true),
    };
    let event = construct_native_activation_pointer_event(
        scope,
        event_type,
        init,
        pointer_id,
        pointer_type,
    )?;
    if positionless {
        moli_webapi::events::state::set_event_internal_flag(
            scope,
            event,
            moli_webapi::events::state::EVENT_MOUSE_POSITIONLESS_SLOT,
            true,
        );
    }
    Some(event)
}
