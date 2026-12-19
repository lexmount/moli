use super::{
    range::{
        RangeBoundarySide, native_range_boundary_handles, new_range_for_document,
        set_range_boundary,
    },
    range_algorithms::{range_delete_contents, range_insert_node_at_boundary},
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        document::XHTML_NS,
        element::{TextEditInputType, construct_input_event, dispatch_public_event},
    },
    util::node_wrapper_from_handle,
};

struct CellSpan {
    cell: DomHandle,
    text: DomHandle,
    from: u32,
    to: u32,
    length: u32,
}

// Validate all cells before changing the first. A single Range.deleteContents
// across cells would remove the intervening td and th elements themselves.
fn row_spans(
    runtime: &PageScriptHost,
    start: (DomHandle, u32),
    end: (DomHandle, u32),
) -> Option<(DomHandle, Vec<CellSpan>)> {
    let dom = runtime.dom_host();
    let first = dom.parent_node(start.0)?;
    let last = dom.parent_node(end.0)?;
    let row = dom.parent_node(first)?;
    if first == last
        || dom.parent_node(last) != Some(row)
        || !dom.node(row)?.is_html_element_named("tr")
    {
        return None;
    }
    let host = dom.dom().contenteditable_editing_host(start.0)?;
    let mut spans = Vec::new();
    for cell in dom.child_handles(row).skip_while(|node| *node != first) {
        let node = dom.node(cell)?;
        if node.as_text().is_some() {
            continue;
        }
        if !node.is_html_element_named("td") && !node.is_html_element_named("th") {
            return None;
        }
        let text = dom.first_child(cell)?;
        dom.node(text)?.as_text()?;
        if dom.next_sibling(text).is_some()
            || dom.is_inert_in_document(text)
            || dom.dom().contenteditable_editing_host(text) != Some(host)
        {
            return None;
        }
        let length = runtime.character_data_utf16_units(text)?.len() as u32;
        let from = if cell == first { start.1 } else { 0 };
        let to = if cell == last { end.1 } else { length };
        if from > to || to > length {
            return None;
        }
        spans.push(CellSpan {
            cell,
            text,
            from,
            to,
            length,
        });
        if cell == last {
            return Some((host, spans));
        }
    }
    None
}

pub(crate) fn delete_cells<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
    command: &str,
) -> Option<bool> {
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    if bounds.start.container == bounds.end.container {
        return None;
    }
    let (host, spans) = row_spans(
        unsafe { &*ptr },
        (bounds.start.container, bounds.start.offset),
        (bounds.end.container, bounds.end.offset),
    )?;
    let mut edit = || -> Option<bool> {
        let first = spans.first()?;
        let owner = unsafe { &*ptr }.dom_host().owner_document_handle(host)?;
        let range = new_range_for_document(scope, document)?;
        let mut changed = false;
        for span in spans.iter().rev() {
            if span.from == span.to {
                continue;
            }
            let empty = span.from == 0 && span.to == span.length;
            let (container, from, to) = if empty {
                (span.cell, 0, 1)
            } else {
                (span.text, span.from, span.to)
            };
            let node = node_wrapper_from_handle(scope, container)?;
            set_range_boundary(scope, range, RangeBoundarySide::Start, node, from);
            set_range_boundary(scope, range, RangeBoundarySide::End, node, to);
            range_delete_contents(scope, range)?;
            changed = true;
            if empty {
                let br = unsafe { &mut *ptr }
                    .dom_host_mut()
                    .create_element_without_attributes_for_document(
                        owner,
                        "br".to_owned(),
                        XHTML_NS.to_owned(),
                        None,
                    );
                let br = node_wrapper_from_handle(scope, br)?;
                range_insert_node_at_boundary(scope, range, node, 0, br)?;
            }
        }
        let caret = if first.from == 0 && first.to == first.length {
            first.cell
        } else {
            first.text
        };
        let caret = node_wrapper_from_handle(scope, caret)?;
        if !selection_set_collapsed(scope, selection, caret, first.from) {
            return None;
        }
        selection_dispatch_change(scope);
        let kind = if command == "forwarddelete" {
            TextEditInputType::DeleteContentForward
        } else {
            TextEditInputType::DeleteContentBackward
        };
        if changed && let Some(event) = construct_input_event(scope, "input", kind, None) {
            let _ = dispatch_public_event(scope, ptr, host, event);
        }
        Some(true)
    };
    Some(edit().unwrap_or(false))
}
