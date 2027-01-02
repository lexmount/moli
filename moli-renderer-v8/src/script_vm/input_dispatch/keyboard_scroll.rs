use moli_input::InputModifiers;

use super::*;
use crate::dom::native::select_display_size;
use crate::native_bridge::element::{
    KeyboardScroll, KeyboardScrollStep, perform_keyboard_scroll_default_action, text_control_value,
};
use crate::util::utf16_len;

/// The scroll of a key that types nothing.
pub(super) fn keyboard_scroll_for_key(
    key: &str,
    modifiers: InputModifiers,
) -> Option<KeyboardScroll> {
    use KeyboardScrollStep::{Document, Line, Page};

    let (step, is_horizontal, is_forward) = match (key, modifiers) {
        ("pageup", InputModifiers::NONE) | ("arrowup" | "up", InputModifiers::ALT) => {
            (Page, false, false)
        }
        ("pagedown", InputModifiers::NONE) | ("arrowdown" | "down", InputModifiers::ALT) => {
            (Page, false, true)
        }
        ("arrowup" | "up", InputModifiers::NONE) => (Line, false, false),
        ("arrowdown" | "down", InputModifiers::NONE) => (Line, false, true),
        ("arrowleft" | "left", InputModifiers::NONE) => (Line, true, false),
        ("arrowright" | "right", InputModifiers::NONE) => (Line, true, true),
        ("home", InputModifiers::NONE | InputModifiers::CONTROL) => (Document, false, false),
        ("end", InputModifiers::NONE | InputModifiers::CONTROL) => (Document, false, true),
        _ => return None,
    };

    Some(KeyboardScroll {
        step,
        is_horizontal,
        is_forward,
        is_space: false,
    })
}

/// Space scrolls when it is typed, so canceling keypress stops it.
pub(super) fn keyboard_scroll_for_text(
    text: &str,
    modifiers: InputModifiers,
) -> Option<KeyboardScroll> {
    let is_forward = match (text, modifiers) {
        (" ", InputModifiers::NONE) => true,
        (" ", InputModifiers::SHIFT) => false,
        _ => return None,
    };

    Some(KeyboardScroll {
        step: KeyboardScrollStep::Page,
        is_horizontal: false,
        is_forward,
        is_space: true,
    })
}

/// Scroll from the focused element or, without one, from the last press in the
/// document of the event target.
pub(super) fn scroll_by_key(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event_target: DomHandle,
    scroll: KeyboardScroll,
) -> Result<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let document = dom.owner_document_handle(event_target);
    let is_in_document = |node: &DomHandle| dom.owner_document_handle(*node) == document;
    // A listener may have moved the focus since the key reached its target. In
    // another frame it no longer tells where to start.
    let focused = runtime.active_element_handle().filter(is_in_document);
    if focused.is_some_and(|handle| focused_control_uses_key(runtime, handle, scroll)) {
        return Ok(());
    }

    // Without a focused element, a key goes to the page even after a press in
    // one of its frames.
    let is_page_target = runtime.document_focus_fallback_handle() == Some(event_target);
    let start = focused
        .or_else(|| {
            runtime
                .last_mouse_press_target()
                .filter(|node| is_page_target || is_in_document(node))
        })
        .or_else(|| dom.document_element_handle_for_document(document?));
    if let Some(start) = start {
        perform_keyboard_scroll_default_action(scope, runtime_ptr, start, scroll)?;
    }
    Ok(())
}

/// Whether the focused control or editor keeps a key from scrolling.
fn focused_control_uses_key(
    runtime: &PageScriptHost,
    handle: DomHandle,
    scroll: KeyboardScroll,
) -> bool {
    // A page key moves the caret, unless there is no text to move through.
    let is_page_key = scroll.step == KeyboardScrollStep::Page && !scroll.is_space;
    if let Some(editing_host) = contenteditable_editing_host(runtime, handle) {
        let has_text = runtime
            .dom_host()
            .text_content(editing_host)
            .is_some_and(|text| !text.trim().is_empty());
        return !is_page_key || has_text;
    }

    let Some(element) = runtime.dom_host().element(handle) else {
        return false;
    };
    let target = key_target_info(runtime, handle);
    if target.is_select {
        let is_list_box = element.has_attribute("multiple") || select_display_size(element) != 1;
        return !(is_list_box && scroll.is_horizontal);
    }
    if target.is_checkbox || target.is_radio || target.is_button_like {
        return scroll.is_space;
    }
    if !target.is_text_control {
        return false;
    }

    if element.is_html_input() {
        match element.input_type() {
            InputType::Range => return !scroll.is_space,
            InputType::Color | InputType::File | InputType::Image => return scroll.is_space,
            _ => {}
        }
    }
    if element.has_attribute("readonly") {
        return false;
    }
    !is_page_key
        || (target.is_textarea && can_move_caret_by_page(runtime, handle, scroll.is_forward))
}

/// At the edge of its text the caret stays, and the key scrolls instead.
fn can_move_caret_by_page(
    runtime: &PageScriptHost,
    text_area: DomHandle,
    is_forward: bool,
) -> bool {
    let (start, end, _) = current_selection_state(runtime, text_area);
    if is_forward {
        (end as usize) < utf16_len(&text_control_value(runtime, text_area))
    } else {
        start > 0
    }
}
