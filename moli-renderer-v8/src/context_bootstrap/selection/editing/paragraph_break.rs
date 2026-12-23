use super::block_selection::ordered_selection;
use super::deletion::prune_empty_editor;
use super::horizontal_rule::requires_phrasing_content;
use super::indentation::allows_list_item;
use super::inline_style::EditingInlineStyleOverrides;
use super::line_break::{
    BreakInsertion, InsertionKind, PreparedBreak, allows_inline_editing_content, collapsed_suffix,
    create_break, insert_line_break_at_range, is_inline_container, prepare_break,
    requires_text_break,
};
use super::whitespace::is_collapsed_whitespace;
use super::{
    collapse_editing_selection, editing_boundary_length, is_inline_formatting,
    is_paragraph_or_heading, is_prohibited_paragraph_child, lone_editor_break, new_editing_range,
    range, range_extract_contents, range_insert_node_at_boundary, replace_text_span,
    split_editing_ancestor,
};
use crate::context_bootstrap::selection::editing_caret::is_replaced_element;
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Node, NodeType};
use crate::native_bridge::document::XHTML_NS;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot, element::ComputedStyleRead};
use crate::style_engine::ComputedDisplayKind;
use crate::util::node_wrapper_from_handle;

enum ParagraphContainer {
    Block(DomHandle),
    InlineRun(DomHandle),
    LineBreak { force_element: bool },
}

struct ParagraphInsertion<'s> {
    document: DomHandle,
    host: DomHandle,
    separator: &'static str,
    edit: BreakInsertion<'s>,
}

pub(crate) fn replace_editable_selection_paragraph(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let mut bounds = ordered_selection(runtime, document)?;
    // The body can inherit editability from html. Split its paragraphs,
    // never the body itself.
    let host = if dom.is_html_element_named(host, "html")
        && let Some(body) = dom.document_body_handle_for_document(document)
        && bounds
            .iter()
            .all(|point| dom.dom().contains(body, point.container))
    {
        body
    } else {
        host
    };
    let mut at_grid_boundary = false;
    if bounds[0] == bounds[1] {
        if let Some(point) = outside_replaced_element(dom, host, bounds[0]) {
            if !is_editable(runtime, point.container) {
                return None;
            }
            bounds = [point, point];
        } else if let Some(point) =
            super::line_break::table::paragraph_cell_start(runtime, bounds[0], &is_editable)
        {
            // Rows and columns cannot contain paragraphs. Leave the grid
            // intact and insert a break inside the next editable cell.
            bounds = [point, point];
            at_grid_boundary = true;
        }
    }
    let following_block = block_after_selected_blocks(dom, bounds);
    let ends_with_line = dom
        .last_child(host)
        .and_then(|child| dom.node(child))
        .is_some_and(|node| {
            node.is_html_element_named("div")
                || (!is_prohibited_paragraph_child(node)
                    && !node.as_element().is_some_and(is_replaced_element))
        });
    let PreparedBreak::Insert(edit) = prepare_break(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        InsertionKind::Paragraph,
        &is_editable,
    )?
    else {
        return Some(true);
    };
    if edit.deleted_selection {
        prune_empty_editor(scope, runtime_ptr, host, edit.range, &is_editable)?;
    }
    let start = range::native_range_boundary_handles(scope, edit.range)?.start;
    let point = SelectionBoundarySnapshot {
        container: start.container,
        offset: start.offset,
    };
    let runtime = unsafe { &*runtime_ptr };
    if !is_editable(runtime, point.container) {
        return None;
    }
    let container = if at_grid_boundary {
        ParagraphContainer::LineBreak {
            force_element: false,
        }
    } else if let Some(container) = paragraph_container(runtime, host, point.container) {
        container
    } else {
        return Some(edit.deleted_selection);
    };
    let mut insertion = ParagraphInsertion {
        document,
        host,
        separator: runtime
            .dom_host()
            .node(document)?
            .as_document()?
            .paragraph_separator()
            .tag_name(),
        edit,
    };
    // When deletion leaves the editor with just its placeholder, that
    // break holds the first line. Only the continuation needs a paragraph.
    if matches!(container, ParagraphContainer::InlineRun(parent) if parent == host)
        && point.container == host
        && match runtime.dom_host().first_child(host) {
            None => insertion.edit.deleted_selection && ends_with_line,
            Some(child) => {
                runtime.dom_host().next_sibling(child).is_none()
                    && runtime.dom_host().is_html_element_named(child, "br")
                    && is_editable(runtime, child)
            }
        }
    {
        if runtime.dom_host().first_child(host).is_none() {
            let placeholder = create_break(unsafe { &mut *runtime_ptr }, document);
            insert_node(scope, insertion.edit.range, host, 0, placeholder)?;
        }
        let block = create_paragraph(
            unsafe { &mut *runtime_ptr },
            &insertion,
            insertion.separator,
        );
        insert_node(scope, insertion.edit.range, host, 1, block)?;
        pad_empty_paragraph(scope, runtime_ptr, &insertion, block, &is_editable)?;
        return finish_paragraph(
            scope,
            runtime_ptr,
            insertion,
            SelectionBoundarySnapshot {
                container: block,
                offset: 0,
            },
        );
    }
    let (block, point) = match container {
        ParagraphContainer::Block(block) => (block, point),
        ParagraphContainer::InlineRun(parent) => {
            let (block, point) =
                wrap_inline_run(scope, runtime_ptr, &insertion, parent, point, &is_editable)?;
            // An empty run replacing whole blocks already supplies the new
            // paragraph. The following block supplies the continuation.
            let dom = unsafe { &*runtime_ptr }.dom_host();
            if let Some(next) = following_block
                && dom.next_sibling(block) == Some(next)
                && dom.first_child(block).is_none()
            {
                pad_empty_paragraph(scope, runtime_ptr, &insertion, block, &is_editable)?;
                return finish_paragraph(scope, runtime_ptr, insertion, point);
            }
            (block, point)
        }
        ParagraphContainer::LineBreak { force_element } => {
            return insert_line_break_at_range(
                scope,
                runtime_ptr,
                document,
                host,
                insertion.edit,
                &is_editable,
                force_element,
            );
        }
    };
    let runtime = unsafe { &*runtime_ptr };
    let caret = if let Some(list) = empty_list_item_parent(runtime, block, &is_editable) {
        if runtime
            .dom_host()
            .node(list)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                matches!(
                    element.content_editable_state(),
                    ContentEditableState::True | ContentEditableState::PlaintextOnly
                )
            })
        {
            // An explicitly editable list owns its list items.
            return Some(insertion.edit.deleted_selection);
        }
        let paragraph =
            exit_empty_list_item(scope, runtime_ptr, &insertion, list, block, &is_editable)?;
        SelectionBoundarySnapshot {
            container: paragraph,
            offset: 0,
        }
    } else {
        split_paragraph(
            scope,
            runtime_ptr,
            &mut insertion,
            block,
            point,
            &is_editable,
        )?
    };
    finish_paragraph(scope, runtime_ptr, insertion, caret)
}

fn block_after_selected_blocks(
    dom: &DomHost,
    [start, end]: [SelectionBoundarySnapshot; 2],
) -> Option<DomHandle> {
    if start.container != end.container || start.offset >= end.offset {
        return None;
    }
    dom.child_handles(start.container)
        .skip(start.offset as usize)
        .take_while(|&child| dom.node(child).is_some_and(is_prohibited_paragraph_child))
        .nth((end.offset - start.offset) as usize)
}

fn finish_paragraph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: ParagraphInsertion<'s>,
    caret: SelectionBoundarySnapshot,
) -> Option<bool> {
    collapse_editing_selection(
        scope,
        insertion.edit.selection,
        caret.container,
        caret.offset,
    )?;
    if let Some(styles) = insertion.edit.typing_styles {
        styles.restore_at_caret(unsafe { &mut *runtime_ptr }, insertion.document, caret);
    }
    Some(true)
}

// A DOM range can point inside a control (for example into an option),
// but the control occupies one position in the editable inline run.
fn outside_replaced_element(
    dom: &DomHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
) -> Option<SelectionBoundarySnapshot> {
    let control = std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
        .take_while(|&node| node != host)
        .filter(|&node| dom.element(node).is_some_and(is_replaced_element))
        .last()?;
    let edge = super::lift_editing_boundary(dom, control, point, true);
    let after = edge.container == control
        && edge.offset != 0
        && edge.offset as usize == dom.child_handles(control).count();
    super::boundary_of_node(dom, control, after)
}

fn paragraph_container(
    runtime: &PageScriptHost,
    host: DomHandle,
    node: DomHandle,
) -> Option<ParagraphContainer> {
    let dom = runtime.dom_host();
    let mut candidate = None;
    for handle in std::iter::successors(Some(node), |&handle| dom.parent_node(handle)) {
        let node = dom.node(handle)?;
        let Some(element) = node.as_element() else {
            continue;
        };
        let style = ComputedStyleRead::new(runtime, handle).rendered_style_facts()?;
        if style.display == ComputedDisplayKind::None || style.hides_contents {
            return None;
        }
        if requires_text_break(element) {
            return Some(ParagraphContainer::LineBreak {
                force_element: false,
            });
        }
        let html = element.namespace() == XHTML_NS;
        let tag = element.local_name();
        if handle == host {
            return candidate.or_else(|| {
                // An unsplittable host needs a line break even when styled as
                // a block. The insertion point decides whether LF is visible.
                if is_inline_container(style.display)
                    || requires_phrasing_content(node)
                    || html && matches!(tag, "dt" | "address")
                {
                    Some(ParagraphContainer::LineBreak {
                        force_element: false,
                    })
                } else if allows_inline_editing_content(element) {
                    Some(ParagraphContainer::InlineRun(host))
                } else {
                    None
                }
            });
        }
        // A button cannot contain another paragraph, and splitting a
        // legend or caption would give its parent a second title. Keep an
        // existing inner paragraph as the split target.
        if html && matches!(tag, "button" | "legend" | "caption") {
            return Some(candidate.unwrap_or(ParagraphContainer::LineBreak {
                force_element: false,
            }));
        }
        if html && matches!(tag, "li" | "dt" | "dd") {
            return Some(ParagraphContainer::Block(handle));
        }
        match style.display {
            ComputedDisplayKind::TableCell => {
                return candidate.or(Some(ParagraphContainer::InlineRun(handle)));
            }
            ComputedDisplayKind::Table
            | ComputedDisplayKind::InlineTable
            | ComputedDisplayKind::TableInternal
            | ComputedDisplayKind::TableRow => return candidate,
            _ => {}
        }
        if candidate.is_none() && !is_inline_container(style.display) {
            if html && matches!(tag, "address" | "listing" | "pre") {
                return Some(ParagraphContainer::LineBreak {
                    force_element: true,
                });
            }
            // A quote can contain several paragraphs. Wrap its inline run
            // in the document separator, but let an enclosing list item
            // take precedence as it does for an existing paragraph.
            candidate = Some(if html && tag == "blockquote" {
                ParagraphContainer::InlineRun(handle)
            } else {
                ParagraphContainer::Block(handle)
            });
        }
    }
    None
}

fn wrap_inline_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: &ParagraphInsertion<'s>,
    parent: DomHandle,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<(DomHandle, SelectionBoundarySnapshot)> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let lifted = lift_split_point(dom, point, parent);
    let children = dom.child_handles(parent).collect::<Vec<_>>();
    let (before, after) = if lifted.container == parent {
        (lifted.offset as usize, lifted.offset as usize)
    } else {
        let child = std::iter::successors(Some(lifted.container), |&node| dom.parent_node(node))
            .find(|&node| dom.parent_node(node) == Some(parent))?;
        let index = dom.child_index(parent, child)?;
        (index, index + 1)
    };
    let ends_run = |child, stop_at_break| {
        dom.node(child).is_none_or(|node| {
            if stop_at_break && node.is_html_element_named("br") {
                return true;
            }
            if !node.is_element() {
                return false;
            }
            match ComputedStyleRead::new(runtime, child).rendered_style_facts() {
                Some(style) if style.display != ComputedDisplayKind::None => {
                    !is_inline_container(style.display)
                }
                _ => is_prohibited_paragraph_child(node),
            }
        })
    };
    let mut first = before
        - children
            .get(..before)?
            .iter()
            .rev()
            .take_while(|&&child| !ends_run(child, true))
            .count();
    let mut end = after
        + children
            .get(after..)?
            .iter()
            .take_while(|&&child| !ends_run(child, false))
            .count();
    if before != after && ends_run(children[before], false) {
        return None;
    }
    // Whitespace-only siblings that collapse at the line edges stay in
    // the parent. Never trim past the insertion point.
    while first < before && is_collapsed_whitespace(runtime, parent, dom.node(children[first])?) {
        first += 1;
    }
    while end > after && is_collapsed_whitespace(runtime, parent, dom.node(children[end - 1])?) {
        end -= 1;
    }
    // Display determines which nodes share the line, but a p still cannot
    // contain an inline-styled div or another p.
    let separator = if insertion.separator == "p"
        && children[first..end]
            .iter()
            .any(|&child| dom.node(child).is_some_and(is_prohibited_paragraph_child))
    {
        "div"
    } else {
        insertion.separator
    };
    let start = SelectionBoundarySnapshot {
        container: parent,
        offset: first as u32,
    };
    let end = SelectionBoundarySnapshot {
        container: parent,
        offset: end as u32,
    };
    let run = new_editing_range(scope, insertion.document, start, end)?;
    let content = range_extract_contents(scope, run)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let start = range::native_range_boundary_handles(scope, run)?.start;
    if start.container != parent || !is_editable(runtime, parent) {
        let offset = (first as u32).min(runtime.dom_host().child_handles(parent).count() as u32);
        let parent_node = node_wrapper_from_handle(scope, parent)?;
        range_insert_node_at_boundary(scope, run, parent_node, offset, content)?;
        return None;
    }
    let block = create_paragraph(runtime, insertion, separator);
    let block_node = node_wrapper_from_handle(scope, block)?;
    range_insert_node_at_boundary(scope, run, block_node, 0, content)?;
    insert_node(scope, insertion.edit.range, parent, start.offset, block)?;
    // Keep the caret inside its original formatting when its node moved into
    // the wrapped run. The lifted point only locates the run's boundaries.
    let point = if unsafe { &*runtime_ptr }
        .dom_host()
        .dom()
        .is_ancestor(block, point.container)
    {
        point
    } else if lifted.container == parent {
        SelectionBoundarySnapshot {
            container: block,
            offset: lifted.offset - first as u32,
        }
    } else {
        lifted
    };
    Some((block, point))
}

fn split_paragraph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: &mut ParagraphInsertion<'s>,
    block: DomHandle,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<SelectionBoundarySnapshot> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(block)?;
    if !is_editable(runtime, block)
        || !is_editable(runtime, parent)
        || !is_editable(runtime, point.container)
        || !std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
            .any(|node| node == block)
    {
        return None;
    }
    let mut start = lift_split_point(dom, point, block);
    let end = SelectionBoundarySnapshot {
        container: block,
        offset: dom.child_handles(block).count() as u32,
    };
    // A plaintext selection can leave the caret inside the retained
    // formatting at the start of the paragraph. Copy it onto the empty side.
    let at_start = start.container == block
        && start.offset == 0
        && (!insertion.edit.deleted_selection
            || (point.container != block
                && !crate::native_bridge::document::node_has_rich_editing_host(
                    runtime,
                    insertion.document,
                    insertion.host,
                    point.container,
                )));
    let tail = paragraph_tail(dom, start, block, |child| is_editable(runtime, child))?;
    let at_end = !matches!(tail, ParagraphTail::Content);
    let element = dom.node(block)?.as_element()?;
    let new_tag =
        if at_end && is_paragraph_or_heading(dom.node(block)?) && !element.is_html_element("p") {
            Some(insertion.separator)
        } else if at_end && element.is_html_element("dt") {
            Some("dd")
        } else if at_end && element.is_html_element("dd") {
            Some("dt")
        } else {
            None
        };
    let attributes = new_tag.map(|_| element.attributes().to_vec());
    let mut formatting = Vec::new();
    if at_end
        && !at_start
        && !insertion.edit.deleted_selection
        && let Some(link) = super::link::enclosing_link(dom, block, point.container)
        && (matches!(tail, ParagraphTail::Placeholder(br) if dom.dom().contains(link, br))
            || ends_with_space(dom, point))
    {
        // Leave a padding break inside the original link. Splitting before
        // it would clone the link into the empty paragraph.
        let outside = super::boundary_of_node(dom, link, true)?;
        start = lift_split_point(dom, outside, block);
        // At a space or padding break, defer outer formatting until typing.
        // An ordinary text edge still carries its wrappers across the split.
        insertion.edit.typing_styles = EditingInlineStyleOverrides::for_inline_context(
            runtime,
            insertion.host,
            outside.container,
            block,
        );
    } else if at_start || at_end {
        // Extraction already clones ancestors that straddle the split. Only
        // formatting crossed while lifting the boundary needs to be recreated.
        for handle in std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
            .take_while(|&node| node != start.container)
        {
            let node = dom.node(handle)?;
            let Some(element) = node.as_element() else {
                continue;
            };
            if element.is_html_element("a") && element.has_attribute("href") {
                // The empty paragraph stays outside this link and its formatting.
                formatting.clear();
            } else if is_inline_formatting(node)
                && (!element.is_html_element("span") || !element.attributes().is_empty())
            {
                formatting.push(handle);
            }
        }
    }
    let cloned_wrappers =
        std::iter::successors(Some(start.container), |&node| dom.parent_node(node))
            .take_while(|&node| node != block)
            .filter(|&node| dom.node(node).is_some_and(Node::is_element))
            .map(|node| (node, dom.next_sibling(node)))
            .collect::<Vec<_>>();
    let trailing = new_editing_range(scope, insertion.document, start, end)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let continuation = if let Some((tag, attributes)) = new_tag.zip(attributes) {
        let new_block = create_paragraph(runtime, insertion, tag);
        runtime
            .dom_host_mut()
            .add_attrs_if_missing_for_parser(new_block, attributes);
        new_block
    } else {
        runtime.clone_node(scope, runtime_ptr, block, false)?
    };
    runtime.dom_host_mut().remove_attribute(continuation, "id");
    let fragment = range_extract_contents(scope, trailing)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let dom = runtime.dom_host();
    if dom.parent_node(block) != Some(parent) || !is_editable(runtime, parent) {
        let offset = dom.child_handles(block).count() as u32;
        let block_node = node_wrapper_from_handle(scope, block)?;
        range_insert_node_at_boundary(scope, trailing, block_node, offset, fragment)?;
        return None;
    }
    let continuation_node = node_wrapper_from_handle(scope, continuation)?;
    range_insert_node_at_boundary(scope, trailing, continuation_node, 0, fragment)?;
    // Partially selected wrappers were cloned. Keep IDs on nodes that moved
    // with their original identities and remove IDs from just those clones.
    let mut node = continuation;
    for (original, following) in cloned_wrappers.into_iter().rev() {
        let runtime = unsafe { &mut *runtime_ptr };
        let child = match runtime.dom_host().first_child(node) {
            Some(child) if child != original && Some(child) != following => {
                runtime.dom_host_mut().remove_attribute(child, "id");
                child
            }
            None if at_end => {
                clone_wrapper(scope, runtime_ptr, insertion.edit.range, node, original)?
            }
            _ => break,
        };
        node = child;
    }
    if !formatting.is_empty() {
        let mut target = if at_start { block } else { node };
        for original in formatting.into_iter().rev() {
            target = clone_wrapper(scope, runtime_ptr, insertion.edit.range, target, original)?;
        }
        if let ParagraphTail::Placeholder(br) = tail {
            insert_node(scope, insertion.edit.range, target, 0, br)?;
        }
    }
    let runtime = unsafe { &*runtime_ptr };
    let offset = runtime.dom_host().child_index(parent, block)? as u32 + 1;
    insert_node(scope, insertion.edit.range, parent, offset, continuation)?;
    let left_empty = pad_empty_paragraph(scope, runtime_ptr, insertion, block, is_editable)?;
    let right_empty =
        pad_empty_paragraph(scope, runtime_ptr, insertion, continuation, is_editable)?;
    if !left_empty && !right_empty {
        preserve_trailing_space(scope, runtime_ptr, block, is_editable)?;
    }
    let runtime = unsafe { &*runtime_ptr };
    let mut caret = SelectionBoundarySnapshot {
        container: continuation,
        offset: 0,
    };
    while let Some((index, child)) = runtime
        .dom_host()
        .child_handles(caret.container)
        .enumerate()
        .find(|&(_, child)| !is_empty_node(runtime.dom_host(), child))
    {
        caret.offset = index as u32;
        let node = runtime.dom_host().node(child)?;
        if super::is_text(runtime, child) && is_editable(runtime, child) {
            if !left_empty {
                super::whitespace::preserve_line_start(
                    scope,
                    runtime_ptr,
                    child,
                    InsertionKind::Paragraph,
                )?;
            }
            return Some(SelectionBoundarySnapshot {
                container: child,
                offset: 0,
            });
        }
        if !node.as_element().is_some_and(allows_inline_editing_content)
            || !is_editable(runtime, child)
        {
            break;
        }
        caret = SelectionBoundarySnapshot {
            container: child,
            offset: 0,
        };
    }
    Some(caret)
}

fn ends_with_space(dom: &DomHost, point: SelectionBoundarySnapshot) -> bool {
    // At paragraph end the preceding text, if any, ends at the caret.
    super::text_boundary(
        dom,
        point.container,
        point.offset,
        super::RangeBoundarySide::End,
    )
    .and_then(|(node, _)| dom.node(node)?.as_text())
    .is_some_and(|text| text.data().ends_with(char::is_whitespace))
}

enum ParagraphTail {
    Content,
    Empty,
    Placeholder(DomHandle),
}

// A word break opportunity and an embed with no resource or type
// provide no content to keep a line open. Preserve the nodes on split.
fn is_empty_inline_marker(node: &Node) -> bool {
    node.is_html_element_named("wbr")
        || node.as_element().is_some_and(|element| {
            element.is_html_element("embed")
                && element.attribute("src").is_none()
                && element.attribute("type").is_none()
        })
}

fn paragraph_tail(
    dom: &DomHost,
    mut point: SelectionBoundarySnapshot,
    block: DomHandle,
    is_editable: impl Fn(DomHandle) -> bool,
) -> Option<ParagraphTail> {
    // A single trailing break is an end-of-line placeholder, including when
    // it is inside an inline wrapper that straddles the split. Deleting the
    // selection can also leave empty text nodes at the split.
    let mut tail = ParagraphTail::Empty;
    loop {
        let node = dom.node(point.container)?;
        if node.character_data_value().is_some()
            && point.offset as usize != editing_boundary_length(dom, node, point.container)
        {
            return Some(ParagraphTail::Content);
        }
        for child in dom
            .child_handles(point.container)
            .skip(point.offset as usize)
            .filter(|&child| !is_empty_node(dom, child))
        {
            if is_empty_inline_marker(dom.node(child)?) && is_editable(child) {
                continue;
            }
            if !matches!(tail, ParagraphTail::Empty)
                || !dom.is_html_element_named(child, "br")
                || !is_editable(child)
            {
                return Some(ParagraphTail::Content);
            }
            tail = ParagraphTail::Placeholder(child);
        }
        if point.container == block {
            return Some(tail);
        }
        let parent = node.parent_node_id()?;
        point = SelectionBoundarySnapshot {
            container: parent,
            offset: dom.child_index(parent, point.container)? as u32 + 1,
        };
    }
}

fn clone_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    range: v8::Local<'s, v8::Object>,
    parent: DomHandle,
    original: DomHandle,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let clone = runtime.clone_node(scope, runtime_ptr, original, false)?;
    unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .remove_attribute(clone, "id");
    insert_node(scope, range, parent, 0, clone)?;
    Some(clone)
}

fn preserve_trailing_space(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    mut block: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    while let Some(child) = dom
        .child_handles_reversed(block)
        .find(|&child| !is_empty_node(dom, child))
    {
        let node = dom.node(child)?;
        if !is_editable(runtime, child) {
            break;
        }
        if matches!(node.node_type(), NodeType::Text | NodeType::CDataSection)
            && let Some(text) = node.character_data_value()
        {
            let units = text.utf16_units();
            let count = collapsed_suffix(runtime, block, &units);
            if count != 0 {
                replace_text_span(
                    scope,
                    runtime_ptr,
                    child,
                    (units.len() - count) as u32..units.len() as u32,
                    &[0xa0],
                )?;
            }
            break;
        }
        if !node.as_element().is_some_and(allows_inline_editing_content) {
            break;
        }
        block = child;
    }
    Some(())
}

fn is_empty_node(dom: &DomHost, child: DomHandle) -> bool {
    dom.node(child).is_some_and(|node| {
        node.node_type() == NodeType::Comment
            || node.as_text().is_some_and(|text| text.data().is_empty())
    })
}

fn lift_split_point(
    dom: &DomHost,
    mut point: SelectionBoundarySnapshot,
    ancestor: DomHandle,
) -> SelectionBoundarySnapshot {
    while point.container != ancestor {
        let Some(node) = dom.node(point.container) else {
            break;
        };
        if is_prohibited_paragraph_child(node) {
            break;
        }
        let after = point.offset != 0;
        if after && point.offset as usize != editing_boundary_length(dom, node, point.container) {
            break;
        }
        let Some(parent) = dom.parent_node(point.container) else {
            break;
        };
        let Some(index) = dom.child_index(parent, point.container) else {
            break;
        };
        point = SelectionBoundarySnapshot {
            container: parent,
            offset: index as u32 + u32::from(after),
        };
    }
    point
}

fn pad_empty_paragraph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: &ParagraphInsertion<'s>,
    mut block: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    while let Some(child) = dom
        .child_handles_reversed(block)
        .find(|&child| !is_empty_node(dom, child))
        .filter(|&child| {
            is_editable(runtime, child)
                && dom.node(child).is_some_and(|node| {
                    node.is_html_element_named("p")
                        || node.is_html_element_named("div")
                        || is_inline_formatting(node)
                            && dom
                                .child_handles(block)
                                .all(|sibling| sibling == child || is_empty_node(dom, sibling))
                })
        })
    {
        block = child;
    }
    if !is_editable(runtime, block) {
        return None;
    }
    let mut blank_text = Vec::new();
    let mut has_break = false;
    for child in dom.child_handles(block) {
        let node = dom.node(child)?;
        if is_collapsed_whitespace(runtime, block, node) {
            blank_text.push(child);
            continue;
        }
        if node.node_type() == NodeType::Comment
            || is_empty_inline_marker(node) && is_editable(runtime, child)
        {
            continue;
        }
        if node.is_html_element_named("br") && !has_break {
            has_break = true;
            continue;
        }
        return Some(false);
    }
    for text in blank_text {
        unsafe { &mut *runtime_ptr }
            .remove_child(scope, runtime_ptr, block, text)
            .then_some(())?;
    }
    if !has_break {
        let runtime = unsafe { &mut *runtime_ptr };
        let offset = runtime.dom_host().child_handles(block).count() as u32;
        let padding = create_break(runtime, insertion.document);
        insert_node(scope, insertion.edit.range, block, offset, padding)?;
    }
    Some(true)
}

fn empty_list_item_parent(
    runtime: &PageScriptHost,
    item: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let parent = dom.parent_node(item)?;
    (allows_list_item(dom, parent, item)
        && is_editable(runtime, parent)
        && (dom
            .child_handles(item)
            .all(|child| is_empty_node(dom, child))
            || lone_editor_break(dom, item).is_some()))
    .then_some(parent)
}

fn exit_empty_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: &ParagraphInsertion<'s>,
    list: DomHandle,
    item: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let parent = runtime.dom_host().parent_node(list)?;
    let offset = runtime.dom_host().child_index(list, item)? as u32;
    if !is_editable(runtime, parent) {
        return None;
    }
    runtime
        .remove_child(scope, runtime_ptr, list, item)
        .then_some(())?;
    let runtime = unsafe { &mut *runtime_ptr };
    let dom = runtime.dom_host();
    if dom.parent_node(list) != Some(parent)
        || dom.parent_node(item).is_some()
        || !is_editable(runtime, parent)
    {
        return None;
    }
    // A sublist may sit directly in the outer list or inside one of its
    // items. Promote the empty item after the branch containing the sublist.
    let branch = if allows_list_item(dom, parent, item) {
        list
    } else {
        parent
    };
    if let Some(outer) = dom.parent_node(branch)
        && (branch == list || allows_list_item(dom, outer, branch))
        && allows_list_item(dom, outer, item)
        && is_editable(runtime, outer)
    {
        return outdent_empty_list_item(
            scope,
            runtime_ptr,
            insertion,
            item,
            (list, offset),
            branch,
            is_editable,
        );
    }
    let (parent, offset) = if dom.first_child(list).is_none() {
        let offset = runtime.dom_host().child_index(parent, list)? as u32;
        runtime
            .remove_child(scope, runtime_ptr, parent, list)
            .then_some(())?;
        (parent, offset)
    } else {
        split_editing_ancestor(
            scope,
            runtime_ptr,
            insertion.document,
            insertion.edit.range,
            SelectionBoundarySnapshot {
                container: list,
                offset,
            },
            list,
            is_editable,
        )?
    };
    let runtime = unsafe { &mut *runtime_ptr };
    if !is_editable(runtime, parent) {
        return None;
    }
    let next = create_paragraph(runtime, insertion, insertion.separator);
    let padding = create_break(runtime, insertion.document);
    insert_node(scope, insertion.edit.range, next, 0, padding)?;
    insert_node(scope, insertion.edit.range, parent, offset, next)?;
    is_editable(unsafe { &*runtime_ptr }, next).then_some(next)
}

fn outdent_empty_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    insertion: &ParagraphInsertion<'s>,
    item: DomHandle,
    (list, offset): (DomHandle, u32),
    branch: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(list)?;
    let outer = dom.parent_node(branch)?;
    let count = dom.child_handles(list).count() as u32;
    let tail = if offset == 0 && count != 0 {
        // The promoted item takes the entire remaining list.
        Some(list)
    } else if offset < count {
        let (parent, continuation_offset) = split_editing_ancestor(
            scope,
            runtime_ptr,
            insertion.document,
            insertion.edit.range,
            SelectionBoundarySnapshot {
                container: list,
                offset,
            },
            list,
            is_editable,
        )?;
        unsafe { &*runtime_ptr }
            .dom_host()
            .child_handles(parent)
            .nth(continuation_offset as usize)
    } else {
        None
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let dom = runtime.dom_host();
    if dom.parent_node(branch) != Some(outer)
        || dom.parent_node(list) != Some(parent)
        || dom.parent_node(item).is_some()
        || !is_editable(runtime, outer)
    {
        return None;
    }
    let after_branch = dom.child_index(outer, branch)? as u32 + 1;
    if lone_editor_break(dom, item).is_none() {
        let padding = create_break(runtime, insertion.document);
        insert_node(scope, insertion.edit.range, item, 0, padding)?;
    }
    insert_node(scope, insertion.edit.range, outer, after_branch, item)?;
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.dom_host().parent_node(item) != Some(outer) || !is_editable(runtime, item) {
        return None;
    }
    if let Some(tail) = tail.filter(|&tail| runtime.dom_host().parent_node(tail) == Some(parent)) {
        // A definition following a promoted term belongs in its own dd.
        let owner = if runtime.dom_host().is_html_element_named(item, "dt") {
            let description = create_paragraph(runtime, insertion, "dd");
            let offset = runtime.dom_host().child_index(outer, item)? as u32 + 1;
            insert_node(scope, insertion.edit.range, outer, offset, description)?;
            description
        } else {
            item
        };
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime.dom_host().parent_node(tail) != Some(parent) || !is_editable(runtime, owner) {
            return None;
        }
        runtime
            .append_child(scope, runtime_ptr, owner, tail)
            .then_some(())?;
    } else if runtime.dom_host().parent_node(list) == Some(parent)
        && runtime.dom_host().first_child(list).is_none()
    {
        runtime
            .remove_child(scope, runtime_ptr, parent, list)
            .then_some(())?;
    }
    Some(item)
}

fn create_paragraph(
    runtime: &mut PageScriptHost,
    insertion: &ParagraphInsertion<'_>,
    tag: &str,
) -> DomHandle {
    runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            insertion.document,
            tag.to_owned(),
            XHTML_NS.to_owned(),
            None,
        )
}

fn insert_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    parent: DomHandle,
    offset: u32,
    node: DomHandle,
) -> Option<()> {
    let parent = node_wrapper_from_handle(scope, parent)?;
    let node = node_wrapper_from_handle(scope, node)?;
    range_insert_node_at_boundary(scope, range, parent, offset, node)
}
