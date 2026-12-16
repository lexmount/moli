use moli_webapi::events::subclasses::construct_native_clipboard_event;
use std::ops::ControlFlow;

use super::{
    ControlHistory, ViewportEditing, composition_event,
    editor::{Editor, active_target, is_password_control, read_editor, replace_range, text_at},
};
use crate::{
    context_bootstrap::{
        DragDataStoreMode, file_api::create_clipboard_data_transfer,
        finish_drag_data_transfer_view, native_data_transfer_get_data,
        native_data_transfer_has_type, range_algorithms::range_selection_string_contents,
        selection::selection_range, selection_value_for_window,
    },
    document_runtime::DomHandle,
    dom::native::Node,
    native_bridge::{
        PageScriptHost,
        element::{
            TextEditInputType, contenteditable_editing_host, dispatch_public_event,
            is_text_control, text_control_value,
        },
        node_owner_document_relevant_context,
    },
};

fn clipboard_selection_target(
    host: &PageScriptHost,
    focus_target: DomHandle,
    document: DomHandle,
) -> Option<DomHandle> {
    let dom = host.dom_host();
    let (start, end) = host
        .document_selection_snapshot(document)?
        .ordered_in_dom(dom)?;
    let container = start.container;
    // An unfocused caret is hidden, while a document range can remain visible.
    if start == end {
        let editor = contenteditable_editing_host(host, focus_target)?;
        if !dom.dom().contains(editor, container) {
            return None;
        }
    }
    let node = dom.node(container)?;
    if !node.is_connected() || dom.owner_document_handle(container) != Some(document) {
        return None;
    }
    if node.is_element() {
        Some(container)
    } else {
        node.parent_node()
            .filter(|parent| dom.node(*parent).is_some_and(Node::is_element))
    }
}

pub(crate) fn selected_viewport_text(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
) -> Option<String> {
    if let Some(target) = unsafe { &*host }.active_element_handle() {
        let realm = node_owner_document_relevant_context(scope, host, target)?;
        let scope = &mut v8::ContextScope::new(scope, realm);
        let host = unsafe { &*host };
        if is_text_control(host, target) {
            let element = host.dom_host().node(target)?.as_element()?;
            if is_password_control(element) {
                return None;
            }
            let range = element.selection_start() as usize..element.selection_end() as usize;
            return (!range.is_empty()).then(|| text_at(&text_control_value(host, target), &range));
        }
        return document_selection_text(scope);
    }
    document_selection_text(scope)
}

fn document_selection_text(scope: &mut v8::PinScope<'_, '_>) -> Option<String> {
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    range_selection_string_contents(scope, range).filter(|text| !text.is_empty())
}

struct ClipboardTarget {
    document: DomHandle,
    event_target: DomHandle,
}

fn active_clipboard_document(host: &PageScriptHost, target: DomHandle) -> Option<DomHandle> {
    let document = host.dom_host().owner_document_handle(target)?;
    host.document_is_fully_active(document).then_some(document)
}

pub(crate) fn clipboard_document(host: &PageScriptHost) -> Option<DomHandle> {
    active_clipboard_document(
        host,
        host.active_element_handle()
            .unwrap_or_else(|| host.document_handle()),
    )
}

impl ClipboardTarget {
    fn resolve(host: &PageScriptHost) -> Option<Self> {
        let focus_target = host
            .active_element_handle()
            .or_else(|| host.document_focus_fallback_handle())?;
        let document = active_clipboard_document(host, focus_target)?;
        let event_target = if is_text_control(host, focus_target) {
            focus_target
        } else {
            clipboard_selection_target(host, focus_target, document).unwrap_or(focus_target)
        };
        Some(Self {
            document,
            event_target,
        })
    }

    fn is_current_document(&self, host: &PageScriptHost) -> bool {
        clipboard_document(host) == Some(self.document)
    }
}

enum ClipboardEvent<'a> {
    Copy,
    Cut,
    Paste(Option<&'a str>),
}

/// A cancelled event owns both the clipboard write and (for cut) the deletion.
/// A paste exposes only the supplied read-only text. All views expire on return.
fn dispatch_clipboard_event(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    target: DomHandle,
    event: ClipboardEvent<'_>,
) -> ControlFlow<Option<String>> {
    let (event_type, mode, text) = match event {
        ClipboardEvent::Copy => ("copy", DragDataStoreMode::ReadWrite, None),
        ClipboardEvent::Cut => ("cut", DragDataStoreMode::ReadWrite, None),
        ClipboardEvent::Paste(text) => ("paste", DragDataStoreMode::ReadOnly, text),
    };
    let Some(data) = create_clipboard_data_transfer(scope, mode, text) else {
        return ControlFlow::Break(None);
    };
    let result = match construct_native_clipboard_event(scope, event_type, data) {
        Some(event) if dispatch_public_event(scope, host, target, event).allows_default() => {
            ControlFlow::Continue(())
        }
        Some(_)
            if mode == DragDataStoreMode::ReadWrite
                && native_data_transfer_has_type(scope, data, "text/plain") =>
        {
            ControlFlow::Break(Some(native_data_transfer_get_data(
                scope,
                data,
                "text/plain",
            )))
        }
        _ => ControlFlow::Break(None),
    };
    finish_drag_data_transfer_view(scope, data);
    result
}

pub(crate) fn copy_or_cut_viewport_selection(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    editing: &ViewportEditing,
    cut: bool,
) -> Option<String> {
    let runtime = unsafe { &*host };
    let clipboard = ClipboardTarget::resolve(runtime)?;
    let initial_focus = runtime.active_element_handle();
    if runtime
        .dom_host()
        .node(clipboard.event_target)
        .and_then(Node::as_element)
        .is_some_and(is_password_control)
    {
        return None;
    }
    let realm = node_owner_document_relevant_context(scope, host, clipboard.event_target)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    // Match versioned cut: neither dispatch cut nor delete a live preedit.
    // A stale composition from another editor or revision must not block cut.
    if cut
        && let Some(state) = &editing.composition
        && active_target(runtime) == Some(state.target)
        && read_editor(scope, runtime, state.target)
            .is_some_and(|editor| editor.revision(runtime) == state.revision)
    {
        return None;
    }
    let event = if cut {
        ClipboardEvent::Cut
    } else {
        ClipboardEvent::Copy
    };
    if let ControlFlow::Break(text) =
        dispatch_clipboard_event(scope, host, clipboard.event_target, event)
    {
        return text;
    }

    let runtime = unsafe { &*host };
    if !clipboard.is_current_document(runtime)
        || (cut && runtime.active_element_handle() != initial_focus)
    {
        return None;
    }
    if !cut {
        return selected_viewport_text(scope, host);
    }
    // Use the current selection, including changes made by the cut listener.
    let target = active_target(runtime)?;
    let editor = read_editor(scope, runtime, target)?;
    // Native cut writes the selection even when beforeinput vetoes deletion.
    cut_selection(scope, host, &editor, editor.revision(runtime)).map(|(text, _)| text)
}

/// A versioned edit cannot follow a selection changed by a cut listener.
/// Its caller receives the default text only if deletion succeeded.
pub(super) fn cut_versioned_selection(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    editor: &Editor,
    revision: u64,
    reply: tokio::sync::oneshot::Sender<Option<String>>,
) -> bool {
    if let ControlFlow::Break(text) =
        dispatch_clipboard_event(scope, host, editor.target, ClipboardEvent::Cut)
    {
        let _ = reply.send(text);
        return true;
    }
    let runtime = unsafe { &*host };
    if active_target(runtime) != Some(editor.target)
        || read_editor(scope, runtime, editor.target)
            .is_none_or(|live| live.revision(runtime) != revision)
    {
        return false;
    }
    let text = cut_selection(scope, host, editor, revision)
        .and_then(|(text, deleted)| deleted.then_some(text));
    let applied = text.is_some();
    let _ = reply.send(text);
    applied
}

fn cut_selection(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    editor: &Editor,
    revision: u64,
) -> Option<(String, bool)> {
    if editor.password || editor.selection.is_empty() {
        return None;
    }
    let text = text_at(&editor.text, &editor.selection);
    let deleted = replace_range(
        scope,
        host,
        editor,
        revision,
        &editor.selection,
        "",
        TextEditInputType::DeleteByCut,
    );
    Some((text, deleted))
}

impl ViewportEditing {
    pub(crate) fn paste_from_clipboard(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        text: Option<&str>,
    ) -> bool {
        let Some(clipboard) = ClipboardTarget::resolve(unsafe { &*host }) else {
            return false;
        };
        let Some(realm) = node_owner_document_relevant_context(scope, host, clipboard.document)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        if dispatch_clipboard_event(
            scope,
            host,
            clipboard.event_target,
            ClipboardEvent::Paste(text),
        )
        .is_continue()
            && clipboard.is_current_document(unsafe { &*host })
            && let Some(text) = text.filter(|text| !text.is_empty())
        {
            self.insert_clipboard_text(scope, host, text)
                .unwrap_or(false)
        } else {
            false
        }
    }

    fn insert_clipboard_text(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        text: &str,
    ) -> Option<bool> {
        let runtime = unsafe { &*host };
        let target = active_target(runtime)?;
        let editor = read_editor(scope, runtime, target)?;
        let revision = editor.revision(runtime);
        let existing = self.take_composition(target, revision);
        let range = existing
            .as_ref()
            .map_or(&editor.selection, |state| &state.marked);
        let applied = replace_range(
            scope,
            host,
            &editor,
            revision,
            range,
            text,
            TextEditInputType::InsertFromPaste,
        );
        if applied {
            ControlHistory::record_replacement(unsafe { &mut *host }, editor, existing.as_ref());
        }
        if existing.is_some() {
            composition_event(scope, host, target, "compositionend", "");
        }
        Some(applied)
    }
}
