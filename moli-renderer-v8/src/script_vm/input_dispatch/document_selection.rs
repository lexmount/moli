use style::values::computed::UserSelect;

use super::{InputDocument, InputPosition, PendingDragGesture, draggable_element};
use crate::{
    context_bootstrap::{
        empty_editing_caret, selection_contains_point, selection_value_for_window,
        set_document_selection,
    },
    document_runtime::DomHandle,
    native_bridge::{
        self, DocumentSelectionSnapshot, PageScriptHost, SelectionBoundarySnapshot,
        element::{
            InputSurfaceHit, StyleObservation, contenteditable_editing_host, dispatch_selectstart,
        },
    },
};

#[derive(Clone, Copy)]
struct SelectionTarget {
    editor: Option<DomHandle>,
    document: InputDocument,
}

pub(super) fn painted_text(surface: InputSurfaceHit) -> Option<DomHandle> {
    surface
        .painted_source
        .filter(|source| source.is_text && source.pseudo.is_none())
        .map(|source| source.node)
}

impl SelectionTarget {
    fn for_hit(host: &PageScriptHost, hit: DomHandle) -> Option<Self> {
        let document = InputDocument::for_target(host, hit)?;
        let editor = contenteditable_editing_host(host, hit);
        let target = Self { editor, document };
        if !document.contains(host, hit)
            || !target.is_current(host)
            || (editor.is_none() && draggable_element(host, hit).is_some())
        {
            return None;
        }
        Some(target)
    }

    fn after_selectstart(
        self,
        host: &PageScriptHost,
        position: SelectionBoundarySnapshot,
    ) -> Result<Option<(SelectionBoundarySnapshot, bool)>, moli_layout::LayoutError> {
        if !self.is_current(host) {
            return Ok(None);
        }
        let Some(position) = self.normalize_position(
            host,
            position.container,
            Some(position.offset as usize),
            false,
        ) else {
            return Ok(None);
        };
        host.ensure_observable_document_layout(self.document.handle)?;
        let visible = host.with_latest_layout_tree_for_document(self.document.handle, |tree| {
            tree.is_caret_candidate(position.container, position.offset as usize)
        });
        Ok(Some((position, visible == Some(true))))
    }

    fn is_current(self, host: &PageScriptHost) -> bool {
        self.document.is_current(host)
            && self.editor.is_none_or(|editor| {
                self.document.contains(host, editor) && host.active_element_handle() == Some(editor)
            })
    }

    fn normalize_position(
        self,
        host: &PageScriptHost,
        source: DomHandle,
        offset: Option<usize>,
        at_source_start: bool,
    ) -> Option<SelectionBoundarySnapshot> {
        let dom = host.dom_host();
        if !self.document.contains(host, source)
            || dom.is_inert_in_document(source)
            || contenteditable_editing_host(host, source) != self.editor
            || (self.editor.is_none()
                && !StyleObservation::new(host)
                    .allows_text_selection(dom.flat_tree_parent(source), UserSelect::Auto))
        {
            return None;
        }
        let Some(text) = dom.node(source)?.as_text() else {
            // Only editable elements can supply a caret without a text hit.
            self.editor?;
            return empty_editing_caret(host, source);
        };
        let offset = moli_layout::text_caret_offset(text.data(), offset?, at_source_start)?;
        Some(SelectionBoundarySnapshot {
            container: source,
            offset: u32::try_from(offset).ok()?,
        })
    }

    fn caret_at(
        self,
        host: &PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<Option<SelectionBoundarySnapshot>, moli_layout::LayoutError> {
        // A nearby text fragment can belong to a non-editable placeholder.
        let caret =
            native_bridge::element::observable_caret_position(host, self.document.handle, point)?;
        Ok(caret.and_then(|caret| {
            self.normalize_position(
                host,
                caret.source,
                caret.utf16_offset,
                caret.at_source_start,
            )
        }))
    }

    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        anchor: SelectionBoundarySnapshot,
        focus: SelectionBoundarySnapshot,
    ) {
        let host = unsafe { &*host_ptr };
        if host
            .document_selection_snapshot(self.document.handle)
            .is_some_and(|range| {
                (range.start == anchor && range.end == focus)
                    || (range.start == focus && range.end == anchor)
            })
        {
            return;
        }
        let Some(context) =
            native_bridge::node_owner_document_relevant_context(scope, host_ptr, anchor.container)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let window = scope.get_current_context().global(scope);
        if let Some(selection) = selection_value_for_window(scope, window) {
            set_document_selection(scope, selection, anchor, focus);
        }
    }
}

pub(super) fn long_press(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    hit: DomHandle,
    source: DomHandle,
    point: moli_layout::LayoutPoint,
) -> Result<(), moli_layout::LayoutError> {
    use super::{InputHitTestMode, InputHitTestPolicy, input_surface_hit_test, text_boundaries};

    let host = unsafe { &*host_ptr };
    let Some(target) = SelectionTarget::for_hit(host, hit) else {
        return Ok(());
    };
    // A nearest caret can belong to text outside the pressed element.
    let surface = input_surface_hit_test(
        host,
        host.document_handle(),
        point,
        InputHitTestPolicy::INTERACTIVE,
        InputHitTestMode::Dom,
    )?;
    let Some(input) = surface.input.filter(|input| input.handle == hit) else {
        return Ok(());
    };
    if painted_text(surface) != Some(source) {
        return Ok(());
    }
    let point = input.root_to_frame.map_point(point);
    let Some(caret) =
        native_bridge::element::observable_caret_position(host, target.document.handle, point)?
            .filter(|caret| caret.source == source)
    else {
        return Ok(());
    };
    let Some(position) = target.normalize_position(
        host,
        caret.source,
        caret.utf16_offset,
        caret.at_source_start,
    ) else {
        return Ok(());
    };
    // A trailing caret belongs to the character just before the boundary.
    let offset = position
        .offset
        .saturating_sub(u32::from(!caret.at_source_start));
    let word = |host: &PageScriptHost| {
        let text = host.dom_host().node(position.container)?.as_text()?;
        let (start, end) = text_boundaries::word_at(text.data(), offset);
        (start < end).then_some((start, end))
    };
    let Some((start, end)) = word(host) else {
        return Ok(());
    };
    // Even cancellation consumes the gesture. A compatibility click on
    // touchend would otherwise undo the page's selection decision.
    unsafe { &mut *host_ptr }.clear_touch_tap();
    if !dispatch_selectstart(scope, host_ptr, position.container) {
        return Ok(());
    }
    // Keep the original DOM word through reflow, never hit-test the new
    // location of the finger after the listener moves the text.
    let host = unsafe { &*host_ptr };
    if target.after_selectstart(host, position)? == Some((position, true))
        && word(host) == Some((start, end))
    {
        target.apply(
            scope,
            host_ptr,
            SelectionBoundarySnapshot {
                offset: start,
                ..position
            },
            SelectionBoundarySnapshot {
                offset: end,
                ..position
            },
        );
    }
    Ok(())
}

/// A press inside a selection may start a drag. Retain the selection, but
/// resolve the insertion point only after the mouseup listeners have run.
#[derive(Clone, Copy)]
pub(in crate::script_vm) struct PendingSelectionCollapse {
    target: SelectionTarget,
    selection: (DocumentSelectionSnapshot, u64),
}

impl PendingSelectionCollapse {
    pub(super) fn release(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<(), moli_layout::LayoutError> {
        let host = unsafe { &*host_ptr };
        if self.target.is_current(host)
            && host.mouse_selection_snapshot(self.target.document.handle) == Some(self.selection)
            && let Some(position) = self.target.caret_at(host, point)?
        {
            self.target.apply(scope, host_ptr, position, position);
        }
        Ok(())
    }
}

/// Resolve the position after mousedown and focus handlers have run.
pub(super) fn begin(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    hit: DomHandle,
    surface: InputSurfaceHit,
    point: moli_layout::LayoutPoint,
    selection_before_focus: Option<(DocumentSelectionSnapshot, u64)>,
    press: &mut PendingDragGesture,
) -> Result<Option<DocumentMouseSelection>, moli_layout::LayoutError> {
    // SAFETY: the input dispatch owns the live host for the current isolate.
    let host = unsafe { &*host_ptr };
    let Some(target) = SelectionTarget::for_hit(host, hit) else {
        return Ok(None);
    };
    let document = target.document.handle;
    let range = host
        .mouse_selection_snapshot(document)
        .filter(|(selection, _)| selection.start != selection.end);
    // A range created by focus or focusin belongs to the page. A press
    // outside it still fires selectstart, but neither press nor release
    // should collapse it.
    let selected_on_focus = range.is_some() && range != selection_before_focus;
    // A background click clears the previous highlight. Only rendered DOM
    // text starts a new drag outside an editor.
    if target.editor.is_none() && painted_text(surface).is_none() {
        if range.is_some() && !selected_on_focus {
            let caret = SelectionBoundarySnapshot {
                container: hit,
                offset: 0,
            };
            target.apply(scope, host_ptr, caret, caret);
        }
        return Ok(None);
    }
    if let Some(selection) = range
        && selection_contains_point(scope, host, selection.0, point)
    {
        press.deferred_caret =
            (!selected_on_focus).then_some(PendingSelectionCollapse { target, selection });
        return Ok(None);
    }

    let Some(position) = target.caret_at(host, point)? else {
        return Ok(None);
    };
    // Text hits target the text node. Blank space targets the hit element,
    // even when the nearest caret is at the end of a descendant's text.
    let event_target = surface
        .hover_source()
        .filter(|node| *node == position.container)
        .unwrap_or(hit);
    if !dispatch_selectstart(scope, host_ptr, event_target) || selected_on_focus {
        return Ok(None);
    }

    let host = unsafe { &*host_ptr };
    let Some((position, visible)) = target.after_selectstart(host, position)? else {
        return Ok(None);
    };
    // A mouse press may fall back to nearby visible text in the same editor.
    let anchor = if visible {
        position
    } else if let Some(replacement) = target.caret_at(host, point)? {
        replacement
    } else {
        return Ok(None);
    };
    target.apply(scope, host_ptr, anchor, anchor);
    let host = unsafe { &*host_ptr };
    Ok(host
        .document_selection_snapshot(document)
        .filter(|range| range.start == anchor && range.end == anchor)
        .map(|selection| DocumentMouseSelection {
            target,
            anchor,
            selection,
        }))
}

pub(in crate::script_vm) struct DocumentMouseSelection {
    target: SelectionTarget,
    anchor: SelectionBoundarySnapshot,
    selection: DocumentSelectionSnapshot,
}

impl DocumentMouseSelection {
    pub(super) fn extend(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        position: InputPosition,
        hit: Option<DomHandle>,
    ) -> Result<bool, moli_layout::LayoutError> {
        let host = unsafe { &*host_ptr };
        let document = self.target.document.handle;
        // A handler may have detached the press target or taken over the
        // selection. Never overwrite a range that no longer belongs to us.
        if host.mouse_press_target(0).is_none()
            || !self.target.is_current(host)
            || host.document_selection_snapshot(document) != Some(self.selection)
            || !self.target.document.contains(host, self.anchor.container)
        {
            return Ok(false);
        }
        // A caret lookup can snap across a gap to selectable text. Keep the
        // last focus while the pointer is over an unselectable background.
        if self.target.editor.is_none()
            && let Some(hit) = hit
            && self.target.document.contains(host, hit)
            && !StyleObservation::new(host).allows_text_selection(Some(hit), UserSelect::Auto)
        {
            return Ok(true);
        }
        let Some(transform) = host.input_frame_transform(document, None) else {
            return Ok(false);
        };
        let point = transform.map_point(position.layout_point());
        let Some(focus) = self.target.caret_at(host, point)? else {
            // Moving across an image or a gap does not end the drag.
            return Ok(true);
        };
        self.target.apply(scope, host_ptr, self.anchor, focus);
        let Some(selection) = unsafe { &*host_ptr }.document_selection_snapshot(document) else {
            return Ok(false);
        };
        self.selection = selection;
        Ok(true)
    }
}
