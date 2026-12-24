use crate::context_bootstrap::{
    build_clipboard_data_transfer, clipboard_data_transfer_contents,
    disable_clipboard_data_transfer,
};
#[cfg(feature = "devtools")]
use crate::dom::{forms::InputType, native::Node};
use crate::native_bridge::element::*;
use crate::runtime::ClipboardSnapshot;
#[cfg(feature = "devtools")]
use crate::util::utf16_units;

#[cfg(feature = "devtools")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipboardAction {
    Copy,
    Cut,
    Paste { plain_text: bool },
}

#[cfg(feature = "devtools")]
impl ClipboardAction {
    fn for_key(key: &str, modifiers: u8) -> Option<Self> {
        let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
        if modifiers & !8 != accelerator {
            return None;
        }
        match (key, modifiers & 8 != 0) {
            ("c", false) => Some(Self::Copy),
            ("x", false) => Some(Self::Cut),
            ("v", plain_text) => Some(Self::Paste { plain_text }),
            _ => None,
        }
    }
}

#[cfg(feature = "devtools")]
fn active_target(runtime: &PageScriptHost) -> Option<DomHandle> {
    runtime
        .active_element_handle()
        .or_else(|| runtime.document_focus_fallback_handle())
}

#[cfg(feature = "devtools")]
fn is_password(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.is_html_input() && element.input_type() == InputType::Password
        })
}

#[cfg(feature = "devtools")]
fn is_writable_text_control(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return false;
    };
    (element.is_html_textarea()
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
        && !form_control_is_effectively_disabled(runtime, handle)
        && !element.has_attribute("readonly")
}

#[cfg(feature = "devtools")]
fn selected_cut_text(runtime: &PageScriptHost, handle: DomHandle) -> Option<String> {
    if is_password(runtime, handle) {
        return None;
    }
    let element = runtime.dom_host().node(handle)?.as_element()?;
    let units = utf16_units(&runtime.dom_host().text_control_editing_text(handle));
    let start = (element.selection_start() as usize).min(units.len());
    let end = (element.selection_end() as usize).min(units.len());
    (start < end).then(|| String::from_utf16_lossy(&units[start..end]))
}

#[cfg(feature = "devtools")]
pub(crate) fn perform_clipboard_key_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    key: &str,
    modifiers: u8,
) -> Option<bool> {
    let action = ClipboardAction::for_key(key, modifiers)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(handle) = active_target(runtime) else {
        return Some(false);
    };
    if matches!(action, ClipboardAction::Copy | ClipboardAction::Cut)
        && is_password(runtime, handle)
    {
        return Some(false);
    }
    // Copy is owned by the document selection, which can be outside the
    // focused editor. Reuse the command's event targeting and live read.
    if action == ClipboardAction::Copy {
        let document = runtime.dom_host().owner_document_handle(handle)?;
        return Some(super::clipboard_copy::run_document_copy_command(
            scope,
            runtime_ptr,
            document,
            false,
        ));
    }
    let context = runtime
        .owner_dispatch_scope_for_node(handle)
        .and_then(|target| {
            runtime
                .current_window_execution_context_owner(target)
                .and_then(|owner| runtime.window_execution_context(scope, owner, target))
        })
        .map(|(_, context)| context);
    let Some(context) = context else {
        return Some(false);
    };
    let context_scope = &mut v8::ContextScope::new(scope, context);
    if let ClipboardAction::Paste { plain_text } = action {
        return Some(perform_clipboard_paste(
            context_scope,
            runtime_ptr,
            handle,
            plain_text,
        ));
    }
    Some(perform_clipboard_cut(context_scope, runtime_ptr, handle))
}

#[cfg(feature = "devtools")]
fn perform_clipboard_paste<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    plain_text: bool,
) -> bool {
    let clipboard = unsafe { &*runtime_ptr }.browser_context_runtime();
    let snapshot = clipboard.clipboard_snapshot_for_paste();
    let all = &snapshot.representations;
    let plain = all.iter().find(|(mime, _)| mime == "text/plain");
    let contents = if plain_text {
        plain.map_or(&[][..], std::slice::from_ref)
    } else {
        all.as_slice()
    };
    let Some(allowed) =
        dispatch_clipboard_action_event(scope, runtime_ptr, handle, "paste", contents, true)
    else {
        return false;
    };
    if !allowed {
        return true;
    }

    // Resolve the destination after paste listeners. A clipboard write in
    // either event still permits beforeinput, but invalidates the pending edit.
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = active_target(runtime) else {
        return true;
    };
    let current = || std::sync::Arc::ptr_eq(&snapshot, &clipboard.clipboard_snapshot_for_paste());
    let text = plain
        .map(|(_, bytes)| String::from_utf8_lossy(bytes))
        .unwrap_or_default();
    let input_type = TextEditInputType::InsertFromPaste;
    if is_writable_text_control(runtime, target) {
        if !text.is_empty()
            && dispatch_beforeinput(scope, runtime_ptr, target, input_type, Some(&text))
            && current()
        {
            replace_text_control_selection_with_input_event(
                scope,
                runtime_ptr,
                target,
                &text,
                input_type,
                None,
                true,
            );
        }
        return true;
    }

    use crate::native_bridge::document::{
        editing_host_for_input, node_has_rich_editing_host, paste_into_editing_host,
    };
    let Some(host) = editing_host_for_input(runtime, target) else {
        return true;
    };
    let Some(document) = runtime.dom_host().owner_document_handle(host) else {
        return true;
    };
    let Some(selection) = runtime.document_editing_selection(document) else {
        return true;
    };
    let rich = node_has_rich_editing_host(runtime, document, host, selection.start.container);
    let html = contents
        .iter()
        .find(|(mime, bytes)| mime == "text/html" && !bytes.is_empty())
        .map(|(_, bytes)| String::from_utf8_lossy(bytes));
    if text.is_empty() && (!rich || html.is_none()) {
        return true;
    }
    // The paste event's clipboardData was disabled after dispatch. The two
    // InputEvents share their own read-only transfer in a rich editing host.
    let transfer = if rich {
        let Some(data) = build_clipboard_data_transfer(scope, contents, true) else {
            return false;
        };
        Some(data)
    } else {
        None
    };
    let make_event = |scope: &mut v8::PinScope<'s, '_>, event_type: &str| match transfer {
        Some(data) => construct_transfer_input_event(scope, event_type, input_type, data),
        None => construct_input_event(scope, event_type, input_type, Some(&text)),
    };
    let Some(before) = make_event(scope, "beforeinput") else {
        return false;
    };
    if rich {
        crate::context_bootstrap::set_beforeinput_target_range(
            scope, runtime, before, host, input_type,
        );
    }
    if !dispatch_public_event(scope, runtime_ptr, host, before).allows_default() || !current() {
        return true;
    }
    let runtime = unsafe { &*runtime_ptr };
    if active_target(runtime).and_then(|target| editing_host_for_input(runtime, target))
        == Some(host)
        && paste_into_editing_host(scope, runtime_ptr, host, html.as_deref(), &text)
        && let Some(event) = make_event(scope, "input")
    {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}

#[cfg(feature = "devtools")]
fn perform_clipboard_cut(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(allowed) =
        dispatch_clipboard_action_event(scope, runtime_ptr, handle, "cut", &[], false)
    else {
        return false;
    };
    if !allowed {
        return true;
    }
    let runtime = unsafe { &*runtime_ptr };
    let Some(handle) = active_target(runtime) else {
        return true;
    };
    let clipboard = runtime.browser_context_runtime();
    if is_writable_text_control(runtime, handle) {
        let Some(text) = selected_cut_text(runtime, handle) else {
            return true;
        };
        clipboard.set_clipboard_snapshot(ClipboardSnapshot {
            representations: vec![("text/plain".to_owned(), native_clipboard_text_bytes(&text))],
            ..ClipboardSnapshot::default()
        });
        replace_text_control_selection(
            scope,
            runtime_ptr,
            handle,
            "",
            TextEditInputType::DeleteByCut,
        );
        return true;
    }

    use crate::native_bridge::document::{
        DeletionSource, delete_in_editing_host, editing_host_for_input,
    };
    let Some(host) = editing_host_for_input(runtime, handle) else {
        return true;
    };
    let Some(document) = runtime.dom_host().owner_document_handle(host) else {
        return true;
    };
    if runtime.selection_has_select_boundary(document) {
        return true;
    }
    // A cut listener can change the range. Capture it now, before
    // beforeinput can cancel deletion or move the selection again.
    let Some(snapshot) =
        super::clipboard_copy::selection_clipboard_snapshot(scope, runtime, document)
    else {
        return true;
    };
    clipboard.set_clipboard_snapshot(snapshot);
    let input_type = TextEditInputType::DeleteByCut;
    if !dispatch_beforeinput(scope, runtime_ptr, host, input_type, None) {
        return true;
    }
    let runtime = unsafe { &*runtime_ptr };
    if active_target(runtime).and_then(|target| editing_host_for_input(runtime, target))
        == Some(host)
    {
        delete_in_editing_host(
            scope,
            runtime_ptr,
            document,
            host,
            input_type,
            DeletionSource::Keyboard,
        );
    }
    true
}

pub(super) fn dispatch_clipboard_action_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    event_type: &str,
    contents: &[(String, Vec<u8>)],
    read_only: bool,
) -> Option<bool> {
    let clipboard = unsafe { &*runtime_ptr }.browser_context_runtime();
    let transfer = build_clipboard_data_transfer(scope, contents, read_only)?;
    let Some(event) = construct_clipboard_event(scope, event_type, transfer) else {
        disable_clipboard_data_transfer(scope, transfer);
        return None;
    };
    let outcome = dispatch_public_event(scope, runtime_ptr, handle, event);
    let authored_contents = if !outcome.allows_default() && !read_only {
        clipboard_data_transfer_contents(scope, transfer)
    } else {
        Vec::new()
    };
    disable_clipboard_data_transfer(scope, transfer);
    if !outcome.allows_default() {
        if !authored_contents.is_empty() {
            clipboard.set_clipboard_snapshot(ClipboardSnapshot {
                representations: authored_contents,
                ..ClipboardSnapshot::default()
            });
        }
        return Some(false);
    }

    Some(true)
}

pub(super) fn native_clipboard_text_bytes(text: &str) -> Vec<u8> {
    // Like Blob's native endings, the virtual clipboard uses the browser's
    // platform profile. Clipboard writes preserve lone CR characters.
    if !moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE
        .platform
        .starts_with("Win")
    {
        return text.as_bytes().to_vec();
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut previous = None;
    for byte in text.bytes() {
        if byte == b'\n' && previous != Some(b'\r') {
            bytes.push(b'\r');
        }
        bytes.push(byte);
        previous = Some(byte);
    }
    bytes
}
