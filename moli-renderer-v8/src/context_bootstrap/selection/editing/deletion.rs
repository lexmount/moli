use super::block_join::{
    BlockJoin, BlockStylePolicy, LineEnd, blocks_to_join, child_within, first_line_end, is_inline,
    join_blocks,
};
use super::block_selection::{is_table_row_container, node_edges};
use super::indentation::{
    BackspaceEdit, allows_list_item, apply_backspace_edit, backspace_at_block_start,
    ignorable_list_spacing,
};
use super::inline_style::EditingInlineStyleOverrides;
use super::line_break::{
    collapses_white_space, create_break, enclosing_sibling_blocks, is_inline_container,
    merge_sibling_blocks, preserves_newlines, table, white_space,
};
use super::list::{EditingListKind, matching_following_list, merge_adjacent_lists};
use super::{
    RangeBoundarySide, XHTML_NS, adjacent_child, boundary_of_node, boundary_order,
    collapse_editing_selection, create_editing_element, editing_boundary_length,
    expand_rich_replacement_boundary, is_inline_formatting, is_text, link, lone_editor_break_with,
    new_editing_range, node_wrapper_from_handle, range, text_boundary, whitespace,
};
use crate::context_bootstrap::range_algorithms::range_delete_contents;
use crate::context_bootstrap::selection::editing_caret::{
    adjacent_inline_content, is_replaced_element,
};
use crate::context_bootstrap::selection::{selection_dispatch_change, selection_store};
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::dom::native::{ContentEditableState, DomHost, NodeType};
use crate::native_bridge::document::DeletionSource;
use crate::native_bridge::element::{ComputedStyleRead, TextEditInputType};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot};
use crate::range_boundary::point_order_in_dom;
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use crate::util::utf16_previous_scalar_boundary;
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{GeneralCategory, GeneralCategoryGroup, HangulSyllableType, VariationSelector},
};
use icu_segmenter::{GraphemeClusterSegmenter, WordSegmenter, options::WordBreakInvariantOptions};

type Boundary = SelectionBoundarySnapshot;

#[derive(Clone, Copy)]
pub(crate) struct DeletionScope {
    pub(crate) root: DomHandle,
    body: Option<DomHandle>,
}

impl DeletionScope {
    pub(crate) fn contains(self, host: DomHandle) -> bool {
        host == self.root || Some(host) == self.body
    }

    pub(crate) fn for_input(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        input_type: TextEditInputType,
        source: DeletionSource,
    ) -> Self {
        let local = Self {
            root: host,
            body: None,
        };
        let Some(forward) = input_type.deletion_direction() else {
            return local;
        };
        if input_type.deletes_word() || !runtime.document_design_mode_enabled(document) {
            return local;
        }
        Self::body_join(runtime, document, host, forward, source).unwrap_or(local)
    }

    // designMode normally edits the body and the rest of the document
    // separately. Share their scope only for a caret joining two lines
    // across the body boundary. This also scopes undo to both paragraphs.
    fn body_join(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        forward: bool,
        source: DeletionSource,
    ) -> Option<Self> {
        let dom = runtime.dom_host();
        let body = dom.document_body_handle_for_document(document)?;
        let root = dom.parent_node(body)?;
        let scope = Self {
            root,
            body: Some(body),
        };
        if !scope.contains(host) || !dom.is_html_element_named(body, "body") {
            return None;
        }
        let selection = runtime.document_editing_selection(document)?;
        let caret = selection.start;
        if caret != selection.end
            || dom.dom().contenteditable_editing_host(caret.container) != Some(host)
        {
            return None;
        }
        let neighbor = if forward == (host == body) {
            dom.next_sibling(body)?
        } else {
            dom.previous_sibling(body)?
        };
        let editable = |runtime: &PageScriptHost, node| {
            runtime
                .dom_host()
                .dom()
                .contenteditable_editing_host(node)
                .is_some_and(|host| scope.contains(host))
        };
        if !editable(runtime, neighbor) || dom.is_html_element_named(neighbor, "head") {
            return None;
        }
        let AdjacentDeletion::Contents(bounds) =
            adjacent_deletion(runtime, root, caret, forward, source, &editable)?
        else {
            return None;
        };
        let [left, right] = blocks_to_join(runtime, root, bounds)?;
        let (inside, outside) = if dom.dom().contains(body, left) {
            (left, right)
        } else {
            (right, left)
        };
        (dom.dom().contains(body, inside) && dom.dom().contains(neighbor, outside)).then_some(scope)
    }
}

enum AdjacentDeletion {
    Contents([Boundary; 2]),
    BreakAfterList([Boundary; 2]),
    TableEdge {
        remove_break: Option<DomHandle>,
        select_table: Option<DomHandle>,
    },
    List(ListDeletion),
    Backspace(BackspaceEdit),
}

// A paragraph join can cross an invisible HEAD, or its metadata when
// the HEAD itself is displayed. Keep these nodes connected while
// deleting the content on either side.
fn skipped_head_range(
    dom: &DomHost,
    document: DomHandle,
    host: DomHandle,
    [from, to]: [Boundary; 2],
) -> Option<(Boundary, Boundary)> {
    if from.container == to.container
        || !(dom.is_html_element_named(host, "html") || dom.is_html_element_named(host, "head"))
    {
        return None;
    }
    let head = dom.document_head_handle_for_document(document)?;
    if let (Some(left), Some(right)) = (
        child_within(dom, head, from.container),
        child_within(dom, head, to.container),
    ) {
        if left == right {
            return None;
        }
        let mut metadata = std::iter::successors(dom.next_sibling(left), |&n| dom.next_sibling(n))
            .take_while(|&n| n != right)
            .filter(|&n| {
                dom.element(n).is_some_and(|element| {
                    element.namespace() == XHTML_NS
                        && matches!(
                            element.local_name(),
                            "base"
                                | "link"
                                | "meta"
                                | "noscript"
                                | "script"
                                | "style"
                                | "template"
                                | "title"
                        )
                })
            });
        let first = metadata.next()?;
        let last = metadata.last().unwrap_or(first);
        return Some((
            boundary_of_node(dom, first, false)?,
            boundary_of_node(dom, last, true)?,
        ));
    }
    let (before, after) = node_edges(dom, head)?;
    (boundary_order(dom, from, before)?.is_le() && boundary_order(dom, after, to)?.is_le())
        .then_some((before, after))
}

pub(crate) fn delete_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    input_type: TextEditInputType,
    source: DeletionSource,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let selection = runtime.document_editing_selection(document)?;
    let (start, end) = (selection.start, selection.end);
    // Cut deletes only the live range. If beforeinput collapsed it, do
    // not fall through to deleting a character next to the new caret.
    let forward = match input_type {
        #[cfg(feature = "devtools")]
        TextEditInputType::DeleteByCut if start != end => false,
        _ => input_type.deletion_direction()?,
    };
    if !is_editable(runtime, start.container) || !is_editable(runtime, end.container) {
        return None;
    }
    // Recompute after beforeinput. The listener may have moved the
    // caret or selected a different range.
    let [start, end] = if input_type.deletes_word() && start == end {
        word_deletion_range(runtime, host, start, forward, &is_editable).unwrap_or([start, end])
    } else {
        [start, end]
    };
    let order = point_order_in_dom(
        dom,
        start.container,
        start.offset,
        end.container,
        end.offset,
    )?;
    let [start, end] = if order.is_gt() {
        [end, start]
    } else {
        [start, end]
    };
    let backward = runtime.document_selection_is_backward(document);
    let [anchor, focus] = if backward { [end, start] } else { [start, end] };
    if inert_ancestor(dom, anchor.container).is_some() {
        return Some(false);
    }

    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let focus_inert = inert_ancestor(dom, focus.container);
    if !input_type.deletes_word()
        && focus_inert.is_none()
        && let Some(lines) =
            super::PrecedingLines::for_deletion(runtime, host, [start, end], forward, &is_editable)
    {
        let range = lines.delete(scope, runtime_ptr, document, host, &is_editable)?;
        let point = range::native_range_boundary_handles(scope, range)?.start;
        let caret = Boundary {
            container: point.container,
            offset: point.offset,
        };
        if is_editable(unsafe { &*runtime_ptr }, caret.container) {
            whitespace::preserve_at_caret(scope, runtime_ptr, host, caret, false, &is_editable);
            let _ = collapse_editing_selection(scope, selection, caret.container, caret.offset);
        }
        return Some(true);
    }
    // Preserve the line of a text caret or a selected final line break.
    // Removing text from a child boundary or selecting just the text does
    // not require creating a new line in an otherwise empty inline host.
    let preserve_inline_line = if order.is_eq() {
        is_text(runtime, start.container)
    } else {
        dom.dom().last_child(host).is_some_and(|last| {
            (end.container == host || end.container == last)
                && (dom.is_html_element_named(last, "br")
                    || super::line_break::ends_in_preserved_newline(runtime, last))
        })
    };
    let mut whitespace_changed = false;
    let mut preparation = whitespace::Preparation::Trim;
    let mut start = start;
    let action = if order.is_eq() {
        let Some(mut action) =
            adjacent_deletion(runtime, host, start, forward, source, &is_editable)
        else {
            return Some(false);
        };
        if source == DeletionSource::Keyboard
            && let AdjacentDeletion::Contents(bounds) = &action
            && joins_at_inline_break(runtime, *bounds, &is_editable)
        {
            preparation = whitespace::Preparation::JoinAtBreak;
        } else if matches!(input_type, TextEditInputType::DeleteContentForward) {
            preparation = whitespace::Preparation::ForwardDelete;
        }
        let ([normalized_start, _], changed) = whitespace::prepare_boundaries(
            scope,
            runtime_ptr,
            document,
            host,
            [start, start],
            preparation,
            &is_editable,
        )?;
        start = normalized_start;
        whitespace_changed = changed;
        if changed {
            let runtime = unsafe { &*runtime_ptr };
            let Some(normalized) =
                adjacent_deletion(runtime, host, start, forward, source, &is_editable)
            else {
                return Some(true);
            };
            action = normalized;
        }
        Some(action)
    } else if focus_inert.is_none() {
        selected_list_deletion(runtime, host, [start, end], source, &is_editable)
            .map(AdjacentDeletion::List)
    } else {
        None
    };
    let break_after_list = matches!(action, Some(AdjacentDeletion::BreakAfterList(_)));
    let bounds = if let Some(action) = action {
        match action {
            AdjacentDeletion::Contents(bounds) | AdjacentDeletion::BreakAfterList(bounds) => bounds,
            AdjacentDeletion::List(list) => {
                let placeholder = apply_list_deletion(scope, runtime_ptr, document, list)?;
                let runtime = unsafe { &*runtime_ptr };
                if let Some(point) = boundary_of_node(runtime.dom_host(), placeholder, false)
                    && is_editable(runtime, point.container)
                {
                    let _ =
                        collapse_editing_selection(scope, selection, point.container, point.offset);
                }
                return Some(true);
            }
            AdjacentDeletion::Backspace(action) => {
                return apply_backspace_edit(
                    scope,
                    runtime_ptr,
                    document,
                    host,
                    action,
                    &is_editable,
                )
                .map(|changed| changed || whitespace_changed);
            }
            AdjacentDeletion::TableEdge {
                remove_break,
                select_table,
            } => {
                let changed = remove_break.is_some_and(|br| {
                    remove_joining_break(scope, runtime_ptr, host, br, &is_editable)
                }) || whitespace_changed;
                let Some(table) = select_table else {
                    return Some(changed);
                };
                // Removing the break can shift the table's index in its parent.
                let runtime = unsafe { &*runtime_ptr };
                let Some((before, to)) = node_edges(runtime.dom_host(), table) else {
                    return Some(changed);
                };
                if !is_editable(runtime, before.container) {
                    return Some(changed);
                }
                let from = if remove_break.is_some() {
                    before
                } else {
                    start
                };
                let range = new_editing_range(scope, document, from, to)?;
                let anchor = node_wrapper_from_handle(scope, from.container)?;
                let focus = node_wrapper_from_handle(scope, to.container)?;
                selection_store(
                    scope,
                    selection,
                    range,
                    anchor,
                    from.offset,
                    focus,
                    to.offset,
                    "forward",
                );
                selection_dispatch_change(scope);
                return Some(changed);
            }
        }
    } else if let Some(inert) = focus_inert {
        let edge = boundary_of_node(dom, inert, backward)?;
        if backward { [edge, end] } else { [start, edge] }
    } else if source == DeletionSource::Keyboard {
        selected_final_item_contents(runtime, [start, end], &is_editable).unwrap_or([start, end])
    } else {
        [start, end]
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let [from, to] = match table::selection_boundaries(runtime, bounds, &is_editable) {
        Some(bounds) => bounds,
        None if table::spans_partial_table_edges(dom, bounds) => bounds,
        None => return Some(whitespace_changed),
    };
    if from == to {
        return Some(whitespace_changed);
    }

    let caret = if order.is_eq() && forward && is_text(runtime, start.container) {
        start
    } else {
        from
    };
    let caret_range = new_editing_range(scope, document, caret, caret)?;
    let ([from, to], changed) = whitespace::prepare_boundaries(
        scope,
        runtime_ptr,
        document,
        host,
        [from, to],
        preparation,
        &is_editable,
    )?;
    whitespace_changed |= changed;
    if from == to {
        return Some(whitespace_changed);
    }
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let skipped_head = if order.is_eq() {
        skipped_head_range(dom, document, host, [from, to])
    } else {
        None
    };
    // Use the general block join if the two paragraphs will remain
    // separated by metadata after deleting the edges.
    let siblings = enclosing_sibling_blocks(runtime, host, from.container, to.container)
        .filter(|_| skipped_head.is_none());
    // A standalone BR after a list belongs to the deletion range. Joining
    // the item to its parent would also pull in the line after the BR.
    let other_blocks = if siblings.is_none() && !break_after_list {
        blocks_to_join(runtime, host, [from, to])
    } else {
        None
    };
    // Backspace can merge matching lists across their separator. Forward
    // Delete leaves the following list separate.
    let removed_list_separator = (break_after_list && !forward)
        || (EditingListKind::at(dom, from.container).is_some()
            && from.offset as usize == dom.child_handles(from.container).count()
            && boundary_of_node(dom, from.container, true)
                .is_some_and(|edge| edge.container == to.container && edge.offset < to.offset));
    let to = if !order.is_eq() && to.offset > 1 {
        exclude_line_placeholder(runtime, host, [from, to], &is_editable)
    } else {
        to
    };
    let starts_in_text = is_text(runtime, from.container);
    let within_text = from.container == to.container && starts_in_text;
    // The caret stays in the first cell, even when the last cell has a suffix.
    let leaves_cell = !order.is_eq()
        && from.container != to.container
        && table::enclosing_cell(dom, from.container)
            .is_some_and(|cell| !dom.dom().contains(cell, to.container));
    // A range starting at text offset zero consumes the entire run if its
    // end is at the end of that text or anywhere beyond it.
    let cleared_run = if !order.is_eq()
        && from.offset == 0
        && starts_in_text
        && (!within_text
            || to.offset as usize
                == editing_boundary_length(dom, dom.node(from.container)?, from.container))
    {
        cleared_inline_run(runtime, host, from.container)
    } else {
        None
    };
    let keep_wrapper = plaintext_line_wrapper(runtime, document, host, [from, to]);
    let keep_text_caret =
        !order.is_eq() && within_text && cleared_run.is_none() && keep_wrapper.is_none();
    let mut typing_styles = if !order.is_eq() && !keep_text_caret {
        let preserve_run = cleared_run.filter(|&run| {
            run != from.container
                && (leaves_cell
                    || dom.previous_sibling(run).is_some()
                    || dom.next_sibling(run).is_some())
        });
        EditingInlineStyleOverrides::for_replacement(
            runtime,
            document,
            host,
            [from, to],
            preserve_run,
        )
    } else {
        None
    };
    let mut removed_line_content = leaves_cell
        || siblings.is_some()
        || (editing_block(runtime, host, from.container)
            == editing_block(runtime, host, to.container)
            && ([from, to]
                .into_iter()
                .any(|point| is_text(runtime, point.container))
                || (from.container == to.container
                    && adjacent_child(dom, from, true).is_some_and(|child| {
                        is_text(runtime, child)
                            || dom.node(child).is_some_and(is_inline_formatting)
                            || is_visible_replaced_element(runtime, child)
                            || (dom.is_html_element_named(child, "table")
                                && dom.child_handles(from.container).eq([child]))
                    }))));
    // A selection entering a link from outside can consume it completely.
    // Include the end wrapper so it doesn't leave a second, empty link.
    let to = if !order.is_eq() && !within_text {
        expand_rich_replacement_boundary(dom, to, host, RangeBoundarySide::End, |node| {
            is_inline_formatting(node) || link::is_editing_link(node)
        })
    } else {
        to
    };
    if let Some((before, after)) = skipped_head {
        let prefix = new_editing_range(scope, document, from, before)?;
        let suffix = new_editing_range(scope, document, after, to)?;
        with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            range_delete_contents(scope, prefix)?;
            range_delete_contents(scope, suffix)
        })?;
    } else {
        let deletion_range = new_editing_range(scope, document, from, to)?;
        table::delete_contents(
            scope,
            runtime_ptr,
            document,
            deletion_range,
            [from, to],
            // The caret's cell is padded after its empty wrappers are pruned.
            // Leave an editable line in every other cleared cell now.
            true,
            &is_editable,
        )?;
    }

    // The caret's live range follows removals. Each cleanup rechecks native
    // ownership because removing a selected element can run author code.
    if within_text {
        prune_intervening_empty_text(scope, runtime_ptr, host, from, &is_editable);
    }
    if !keep_text_caret {
        let prune_limit = keep_wrapper.unwrap_or(host);
        for point in [from, to] {
            prune_empty_boundary(
                scope,
                runtime_ptr,
                prune_limit,
                point.container,
                &is_editable,
            );
        }
        if !order.is_eq() && removed_line_content {
            prune_empty_editor(scope, runtime_ptr, host, caret_range, &is_editable)?;
        }
    }
    let runtime = unsafe { &*runtime_ptr };
    let other_blocks = other_blocks.filter(|&[left, right]| {
        // Keep a surviving child block when the range consumed the entire
        // inline line before it. An empty source still needs pruning.
        order.is_eq()
            || left != host
            || runtime.dom_host().first_child(right).is_none()
            || has_inline_before_child_block(runtime, host, right)
    });
    // Deleting the only line of an item container leaves the following
    // content in place. Anchor the caret there before removing the container.
    let (other_blocks, caret_range) = if forward
        && order.is_eq()
        && let Some([left, _]) = other_blocks
        && let Some((parent, container)) = empty_item_container_before(runtime, host, left, to)
        && [parent, container, left, to.container]
            .into_iter()
            .all(|node| is_editable(runtime, node))
    {
        let retained = new_editing_range(scope, document, to, to)?;
        unsafe { &mut *runtime_ptr }
            .remove_child(scope, runtime_ptr, parent, container)
            .then_some(())?;
        (None, retained)
    } else if !order.is_eq()
        && let Some([left, right]) = other_blocks
        && keep_list_line(runtime.dom_host(), host, [left, right], source, forward)
        && is_editable(runtime, left)
        && is_editable(runtime, right)
    {
        // Reverse the join to prune only the empty branch before a list line.
        removed_line_content |= runtime.dom_host().first_child(right).is_none();
        let point = Boundary {
            container: right,
            offset: 0,
        };
        let retained = new_editing_range(scope, document, point, point)?;
        let _ = join_blocks(
            scope,
            runtime_ptr,
            document,
            host,
            [right, left],
            BlockJoin::All(BlockStylePolicy::KeepOnBlock),
            &is_editable,
        );
        (None, retained)
    } else {
        (other_blocks, caret_range)
    };
    let runtime = unsafe { &*runtime_ptr };
    let keyboard_blocks = siblings
        .map(|(left, right, _)| [left, right])
        .or(other_blocks)
        .filter(|_| source == DeletionSource::Keyboard);
    // Joining two selected items must leave unselected items in their
    // own list. Deleting a separator between lists can still combine them.
    let joined_selected_items = !order.is_eq()
        && keyboard_blocks.is_some_and(|blocks| {
            blocks
                .into_iter()
                .all(|block| runtime.dom_host().is_html_element_named(block, "li"))
        });
    // Keep subsequent lines in their original block. List joins also
    // have to preserve the nesting of the remaining items.
    let first_line = keyboard_blocks.and_then(|blocks| {
        let end = if blocks
            .into_iter()
            .any(|block| runtime.dom_host().is_html_element_named(block, "li"))
        {
            list_line_separator(runtime, blocks, &is_editable).map(LineEnd::Break)
        } else {
            first_line_end(runtime, blocks, &is_editable)
        }?;
        Some((blocks, end))
    });
    let policy = match source {
        DeletionSource::Keyboard => BlockStylePolicy::KeepOnBlock,
        DeletionSource::ExecCommand => BlockStylePolicy::MoveToContent,
    };
    if let Some((blocks, end)) = first_line {
        let _ = join_blocks(
            scope,
            runtime_ptr,
            document,
            host,
            blocks,
            BlockJoin::FirstLine(end),
            &is_editable,
        );
    } else if let Some(blocks) = siblings {
        join_sibling_blocks(scope, runtime_ptr, document, blocks, policy, &is_editable);
    } else if let Some([left, right]) = other_blocks {
        let runtime = unsafe { &*runtime_ptr };
        if let Some(line_break) =
            lone_editor_break_with(runtime.dom_host(), right, is_inline_formatting)
        {
            remove_joining_break(scope, runtime_ptr, right, line_break, &is_editable);
        }
        let _ = join_blocks(
            scope,
            runtime_ptr,
            document,
            host,
            [left, right],
            BlockJoin::All(policy),
            &is_editable,
        );
    }

    let caret_range = if !joined_selected_items
        && first_line.is_none()
        && (siblings.is_some() || other_blocks.is_some() || removed_list_separator)
    {
        merge_lists_after_deletion(
            scope,
            runtime_ptr,
            document,
            host,
            caret_range,
            &is_editable,
        )
    } else {
        caret_range
    };
    let caret = range::native_range_boundary_handles(scope, caret_range)?.start;
    let caret = Boundary {
        container: caret.container,
        offset: caret.offset,
    };
    let runtime = unsafe { &*runtime_ptr };
    if is_editable(runtime, caret.container) {
        whitespace::preserve_at_caret(
            scope,
            runtime_ptr,
            host,
            caret,
            siblings.is_some() || other_blocks.is_some(),
            &is_editable,
        );
        if removed_line_content || other_blocks.is_some() {
            pad_empty_line(
                scope,
                runtime_ptr,
                document,
                host,
                caret,
                preserve_inline_line,
            );
        }
        let runtime = unsafe { &*runtime_ptr };
        if is_editable(runtime, caret.container) {
            let joined = order.is_eq() && keyboard_blocks.is_some();
            let mut caret = canonical_caret(runtime, host, caret, joined);
            // After joining lines, type beyond the link without extending it
            // or moving its formatting around the incoming content.
            let dom = runtime.dom_host();
            if joined
                && let Some(anchor) = link::enclosing_link(dom, host, caret.container)
                && super::boundary_at_ancestor_edge(dom, caret, anchor) == Some(true)
                && ComputedStyleRead::new(runtime, anchor)
                    .rendered_style_facts()
                    .is_some_and(|style| style.display == ComputedDisplayKind::Inline)
                && let Some(outside) = boundary_of_node(dom, anchor, true)
                && is_editable(runtime, outside.container)
            {
                typing_styles = EditingInlineStyleOverrides::for_inline_context(
                    runtime,
                    host,
                    caret.container,
                    anchor,
                );
                caret = outside;
            }
            let _ = collapse_editing_selection(scope, selection, caret.container, caret.offset);
            if let Some(styles) = typing_styles {
                styles.restore_at_caret(unsafe { &mut *runtime_ptr }, document, caret);
            }
        }
    }
    Some(true)
}

fn merge_lists_after_deletion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    caret_range: v8::Local<'s, v8::Object>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> v8::Local<'s, v8::Object> {
    let Some(bounds) = range::native_range_boundary_handles(scope, caret_range) else {
        return caret_range;
    };
    let caret = Boundary {
        container: bounds.start.container,
        offset: bounds.start.offset,
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let can_join = |runtime: &PageScriptHost, node| {
        is_editable(runtime, node) && inert_ancestor(runtime.dom_host(), node).is_none()
    };
    if !can_join(runtime, caret.container) {
        return caret_range;
    }
    let gap = adjacent_child(dom, caret, false)
        .zip(adjacent_child(dom, caret, true))
        .filter(|&(left, right)| matching_following_list(runtime, left, &can_join) == Some(right))
        .map(|(left, _)| left);
    // Start at the affected boundary and include any enclosing lists.
    let lists = gap
        .into_iter()
        .chain(
            std::iter::successors(Some(caret.container), |&node| dom.parent_node(node))
                .take_while(|&node| node != host && can_join(runtime, node))
                .filter(|&node| matching_following_list(runtime, node, &can_join).is_some()),
        )
        .collect::<Vec<_>>();
    if lists.is_empty() {
        return caret_range;
    }
    let retained_list = gap.or_else(|| {
        (lists.contains(&caret.container)
            && caret.offset as usize == dom.child_handles(caret.container).count())
        .then_some(caret.container)
    });
    let caret_range = retained_list
        .and_then(|left| block_edge_boundary(runtime, left, false, &can_join))
        .and_then(|point| new_editing_range(scope, document, point, point))
        .unwrap_or(caret_range);
    let _ = merge_adjacent_lists(scope, runtime_ptr, &lists, &can_join);
    caret_range
}

/// Collect text adjacent to the caret in deletion order. Reuse character
/// deletion to find the next editable text across inline elements and stop
/// at block joins, replaced elements and structural editing operations.
fn word_deletion_range(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let mut point = caret;
    let mut spans = Vec::new();
    let mut text = Vec::new();
    let mut in_word = false;
    let is_space = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace);
    while let Some(AdjacentDeletion::Contents([from, to])) = adjacent_deletion(
        runtime,
        host,
        point,
        forward,
        DeletionSource::Keyboard,
        is_editable,
    ) {
        let node = from.container;
        if node != to.container
            || from.offset >= to.offset
            || !is_text(runtime, node)
            || !is_editable(runtime, node)
            || inert_ancestor(dom, node).is_some()
        {
            break;
        }
        let units = dom.node(node)?.character_data_value()?.utf16_units();
        let start = if forward { from } else { to };
        let mut offset = start.offset as usize;
        let before = text.len();
        let mut at_break = false;
        while let Some(unit) = if forward {
            units.get(offset)
        } else {
            offset.checked_sub(1).and_then(|i| units.get(i))
        } {
            if (in_word && is_space(*unit))
                || (*unit == 0x0a && preserves_newlines(runtime, dom.parent_node(node)?))
            {
                at_break = true;
                break;
            }
            in_word |= !is_space(*unit);
            text.push(*unit);
            offset = if forward { offset + 1 } else { offset - 1 };
        }
        if text.len() == before {
            break;
        }
        spans.push((start, text.len() - before));
        if at_break {
            break;
        }
        point = Boundary {
            container: node,
            offset: offset as u32,
        };
    }
    let origin = spans.first()?.0;
    if !forward {
        text.reverse();
    }
    // Segment in document order so surrogate pairs and punctuation are
    // interpreted identically on either side of the caret.
    let breaks = WordSegmenter::new_auto(WordBreakInvariantOptions::default())
        .segment_utf16(&text)
        .collect::<Vec<_>>();
    let non_space = |pair: &&[usize]| !text[pair[0]..pair[1]].iter().copied().all(is_space);
    let mut remaining = if forward {
        breaks
            .windows(2)
            .find(non_space)
            .map_or(text.len(), |pair| pair[1])
    } else {
        breaks
            .windows(2)
            .rfind(non_space)
            .map_or(text.len(), |pair| text.len() - pair[0])
    };
    for (mut boundary, count) in spans {
        if remaining <= count {
            let node = boundary.container;
            let units = dom.node(node)?.character_data_value()?.utf16_units();
            let at = boundary.offset as usize;
            let mut end = if forward {
                at + remaining
            } else {
                at - remaining
            };
            let rest = if forward {
                &units[end..]
            } else {
                &units[..end]
            };
            // Deleting up to a line edge also removes invisible spaces.
            // Include them in the reported range, but keep preserved spaces.
            if !rest.is_empty() {
                let collapse = white_space(runtime, dom.parent_node(node)?);
                if rest
                    .iter()
                    .all(|&unit| collapses_white_space(collapse, unit))
                    && !adjacent_inline_content(runtime, node, forward)
                {
                    end = if forward { units.len() } else { 0 };
                }
            }
            boundary.offset = end as u32;
            return Some(if forward {
                [origin, boundary]
            } else {
                [boundary, origin]
            });
        }
        remaining -= count;
    }
    None
}

// A selected final item keeps its line for the caret. With a following
// sibling the whole item can be removed instead. Resolve the same boundaries
// for beforeinput and the actual edit in case a listener changed the selection.
fn selected_final_item_contents(
    runtime: &PageScriptHost,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let parent = start.container;
    if parent != end.container || end.offset != start.offset.checked_add(1)? {
        return None;
    }
    let selected = adjacent_child(dom, start, true)?;
    let in_list = EditingListKind::at(dom, parent).is_some();
    let item = in_list && dom.is_html_element_named(selected, "li");
    let sublist = (in_list || dom.is_html_element_named(parent, "li"))
        && EditingListKind::at(dom, selected).is_some();
    if !(item || sublist)
        || dom
            .child_handles(parent)
            .skip(end.offset as usize)
            .any(|node| !ignorable_list_spacing(runtime, parent, node))
    {
        return None;
    }

    // A sublist may itself be selected. Only descend if both edges land
    // in the same item. A lone placeholder belongs to an empty list.
    let first = block_edge_boundary(runtime, selected, true, is_editable)?;
    let last = block_edge_boundary(runtime, selected, false, is_editable)?;
    (first.container == last.container
        && first.offset < last.offset
        && dom.is_html_element_named(first.container, "li")
        && lone_editor_break_with(dom, first.container, is_inline_formatting).is_none())
    .then_some([first, last])
}

// A join ending just inside an empty paragraph consumes its padding
// break, including the anonymous wrapper removed with it.
pub(super) fn joined_padding_end(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    if end.offset != 0 || dom.first_child(end.container).is_none() {
        return None;
    }
    let (left, right, _) = enclosing_sibling_blocks(runtime, host, start.container, end.container)?;
    if right != end.container || !is_editable(runtime, left) {
        return None;
    }
    let padding = lone_editor_break_with(dom, right, is_inline_formatting)?;
    boundary_of_node(dom, child_within(dom, right, padding)?, true)
}

pub(super) fn deletion_target_range(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    forward: bool,
    by_word: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    if start != end {
        let dom = runtime.dom_host();
        if let Some(to) = joined_padding_end(runtime, host, [start, end], is_editable) {
            return Some([start, to]);
        }
        if end.offset != 0 || !dom.is_html_element_named(end.container, "li") {
            return selected_final_item_contents(runtime, [start, end], is_editable);
        }
        // Joining a nested item to a separate, shallower list pulls in
        // the first line of the incoming item. Describe its text edge in
        // beforeinput while keeping the actual selection on the item.
        let [left, right] = blocks_to_join(runtime, host, [start, end])?;
        let list = dom.parent_node(right)?;
        if right != end.container
            || dom.dom().contains(list, left)
            || !is_deeper_list_item(dom, host, left, right)
        {
            return None;
        }
        let (container, offset) = text_boundary(dom, right, 0, RangeBoundarySide::Start)?;
        return (is_editable(runtime, container) && inert_ancestor(dom, container).is_none())
            .then_some([start, Boundary { container, offset }]);
    }
    let caret = start;
    if by_word && let Some(bounds) = word_deletion_range(runtime, host, caret, forward, is_editable)
    {
        return Some(bounds);
    }
    match adjacent_deletion(
        runtime,
        host,
        caret,
        forward,
        DeletionSource::Keyboard,
        is_editable,
    )? {
        AdjacentDeletion::Contents(bounds) | AdjacentDeletion::BreakAfterList(bounds) => {
            Some(bounds)
        }
        AdjacentDeletion::List(list) => Some(list.bounds),
        AdjacentDeletion::TableEdge { .. } | AdjacentDeletion::Backspace(_) => None,
    }
}

pub(super) struct ListDeletion {
    pub(super) bounds: [Boundary; 2],
    node: DomHandle,
    spacing: Vec<DomHandle>,
    action: ListAction,
}

enum ListAction {
    Remove,
    Clear { retain: Option<DomHandle> },
}

// Selecting a list from its parent also selects any surrounding
// collapsible whitespace. Keep the line in the parent for an empty list,
// or inside the list when its items include noneditable units.
pub(super) fn selected_list_deletion(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    source: DeletionSource,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<ListDeletion> {
    let dom = runtime.dom_host();
    let parent = start.container;
    if parent != end.container || start.offset >= end.offset || is_text(runtime, parent) {
        return None;
    }
    let mut list = None;
    let mut spacing = Vec::new();
    for child in dom
        .child_handles(parent)
        .skip(start.offset as usize)
        .take((end.offset - start.offset) as usize)
    {
        if ignorable_list_spacing(runtime, parent, child) {
            spacing.push(child);
        } else if list.is_none() && EditingListKind::at(dom, child).is_some() {
            list = Some(child);
        } else {
            return None;
        }
    }
    let list = list?;
    if EditingListKind::at(dom, parent).is_none()
        && (start.offset != 0 || end.offset as usize != dom.child_handles(parent).count())
    {
        return None;
    }
    if !is_editable(runtime, list) || inert_ancestor(dom, list).is_some() {
        return None;
    }
    let mut items = dom
        .child_handles(list)
        .filter(|&node| !ignorable_list_spacing(runtime, list, node));
    let first = items.next()?;
    let mut last = first;
    let mut has_noneditable = false;
    for item in std::iter::once(first).chain(items) {
        if !allows_list_item(dom, list, item) {
            return None;
        }
        let element = dom.node(item)?.as_element()?;
        if element.content_editable_state() == ContentEditableState::False {
            has_noneditable = true;
        } else if !is_editable(runtime, item) || element.has_attribute("inert") {
            return None;
        }
        last = item;
    }
    if source == DeletionSource::ExecCommand {
        // Selecting all the contents of an editor also selects its list
        // wrapper. Keep the first item as the next line for typing.
        if has_noneditable || empty_list_at_caret(runtime, host, first, is_editable).is_some() {
            return None;
        }
        return Some(ListDeletion {
            bounds: [start, end],
            node: list,
            spacing,
            action: ListAction::Clear {
                retain: Some(first),
            },
        });
    }
    if !has_noneditable {
        let mut empty = empty_list_at_caret(runtime, host, first, is_editable)?;
        empty.spacing = spacing;
        empty.bounds = [start, end];
        return Some(empty);
    }

    // Noneditable items are removed as units. An editable item at either
    // edge can keep its identity and attributes for the surviving line.
    let retain = [first, last]
        .into_iter()
        .find(|&item| is_editable(runtime, item));
    let bounds = if spacing.is_empty() {
        [
            list_item_edge(runtime, first, true, is_editable)?,
            list_item_edge(runtime, last, false, is_editable)?,
        ]
    } else {
        [start, end]
    };
    Some(ListDeletion {
        bounds,
        node: list,
        spacing,
        action: ListAction::Clear { retain },
    })
}

fn list_item_edge(
    runtime: &PageScriptHost,
    item: DomHandle,
    start: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    if !is_editable(runtime, item) {
        return boundary_of_node(dom, item, !start);
    }
    let edge = block_edge_boundary(runtime, item, start, is_editable)?;
    let side = if start {
        RangeBoundarySide::Start
    } else {
        RangeBoundarySide::End
    };
    if let Some((container, offset)) = text_boundary(dom, edge.container, edge.offset, side)
        && is_editable(runtime, container)
    {
        return Some(Boundary { container, offset });
    }
    if start
        && let Some(child) = adjacent_child(dom, edge, true)
        && dom.is_html_element_named(child, "br")
        && is_editable(runtime, child)
    {
        return Some(Boundary {
            container: child,
            offset: 0,
        });
    }
    Some(edge)
}

// Both deletion keys remove only the innermost list when its sole item
// is empty. The editing host itself must remain in the document.
fn empty_list_at_caret(
    runtime: &PageScriptHost,
    host: DomHandle,
    item: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<ListDeletion> {
    let dom = runtime.dom_host();
    let list = dom.parent_node(item)?;
    if list == host
        || !allows_list_item(dom, list, item)
        || !is_editable(runtime, list)
        || !is_editable(runtime, dom.parent_node(list)?)
        || !(dom
            .child_handles(item)
            .all(|node| is_empty_or_comment(dom, node))
            || lone_editor_break_with(dom, item, is_inline_formatting).is_some())
        || dom
            .child_handles(list)
            .any(|node| node != item && !ignorable_list_spacing(runtime, list, node))
    {
        return None;
    }
    let (start, end) = node_edges(dom, list)?;
    Some(ListDeletion {
        bounds: [start, end],
        action: ListAction::Remove,
        node: list,
        spacing: Vec::new(),
    })
}

fn apply_list_deletion(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    ListDeletion {
        action,
        node: list,
        spacing,
        ..
    }: ListDeletion,
) -> Option<DomHandle> {
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let dom = runtime.dom_host();
        let parent = dom.parent_node(list)?;
        for node in spacing {
            runtime
                .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, node)
                .then_some(())?;
        }
        let placeholder = create_break(runtime, document);
        if let ListAction::Clear { retain } = action {
            let item = if let Some(item) = retain {
                let siblings = runtime
                    .dom_host()
                    .child_handles(list)
                    .filter(|&child| child != item)
                    .collect::<Vec<_>>();
                for sibling in siblings {
                    runtime
                        .remove_child_appending_to_current_reaction_queue(
                            scope,
                            runtime_ptr,
                            list,
                            sibling,
                        )
                        .then_some(())?;
                }
                item
            } else {
                let item = create_editing_element(runtime, document, "li");
                runtime
                    .replace_all_children_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        list,
                        Some(item),
                    )
                    .then_some(())?;
                item
            };
            return runtime
                .replace_all_children_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    item,
                    Some(placeholder),
                )
                .then_some(placeholder);
        }

        let dom = runtime.dom_host();
        // A list nested directly in another list needs an item around
        // the placeholder. Otherwise keep the existing containing block.
        let tag = if dom.is_html_element_named(parent, "dl") {
            Some("dd")
        } else {
            EditingListKind::at(dom, parent).map(|_| "li")
        };
        let replacement = if let Some(tag) = tag {
            let item = create_editing_element(runtime, document, tag);
            runtime
                .append_child_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    item,
                    placeholder,
                )
                .then_some(item)?
        } else {
            placeholder
        };
        runtime
            .replace_child_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                replacement,
                list,
            )
            .then_some(placeholder)
    })
}

fn before_first_list_item(
    runtime: &PageScriptHost,
    item: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let list = dom.parent_node(item)?;
    let mut previous = dom.previous_sibling(list)?;
    if is_rendered_block(runtime, previous) {
        let edge = block_edge_boundary(runtime, previous, false, is_editable)?;
        return allows_list_item(dom, previous, edge.container).then_some(edge);
    }

    // Inline text before the list belongs to the surrounding paragraph.
    // Use its text edge so beforeinput and the edit trim the same spaces.
    while is_inline_formatting(dom.node(previous)?) {
        let style = ComputedStyleRead::new(runtime, previous).rendered_style_facts()?;
        if !is_inline_container(style.display) || !style.visibility_visible || style.hides_contents
        {
            return None;
        }
        previous = dom.dom().last_child(previous)?;
    }
    if !is_text(runtime, previous)
        || !is_editable(runtime, previous)
        || inert_ancestor(dom, previous).is_some()
        || ignorable_line_edge(
            dom,
            previous,
            white_space(runtime, dom.parent_node(previous)?),
        )
    {
        return None;
    }
    Some(Boundary {
        container: previous,
        offset: editing_boundary_length(dom, dom.node(previous)?, previous) as u32,
    })
}

fn adjacent_deletion(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    forward: bool,
    source: DeletionSource,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<AdjacentDeletion> {
    let dom = runtime.dom_host();
    let block = editing_block(runtime, host, caret.container);
    let join_at = |edge| {
        let bounds = if forward {
            [caret, edge]
        } else {
            [edge, caret]
        };
        block_boundary_deletion(runtime, host, bounds)
    };
    let mut point = caret;
    let mut hidden_edge = None;
    let mut skipped_break = None;
    let extraneous = |br| {
        is_editable(runtime, br)
            && inert_ancestor(dom, br).is_none()
            && is_inline(runtime, br)
            && !super::line_break::starts_line(runtime, host, br)
    };
    loop {
        let at_block_start = point.container == block && point.offset == 0;
        if source == DeletionSource::Keyboard
            && at_block_start
            && let Some(list) = empty_list_at_caret(runtime, host, block, is_editable)
        {
            return Some(AdjacentDeletion::List(list));
        }
        if !forward
            && at_block_start
            && let Some(action) =
                backspace_at_block_start(runtime, host, block, source, is_editable)
        {
            // Join the preceding line before falling back to lifting the item.
            if source == DeletionSource::Keyboard
                && let BackspaceEdit::LiftFirstItem(item) = action
                && let Some(edge) = before_first_list_item(runtime, item, is_editable)
                && let Some(join) = block_boundary_deletion(runtime, host, [edge, caret])
            {
                return Some(join);
            }
            return Some(AdjacentDeletion::Backspace(action));
        }
        // Join the last empty line into its host, including the padding BR
        // in the deletion range. A command can clear a chain of plain divs.
        if at_block_start
            && block != host
            && let Some(padding) = dom.first_child(block)
            && dom.next_sibling(padding).is_none()
            && dom.is_html_element_named(padding, "br")
            && is_editable(runtime, padding)
            && match source {
                DeletionSource::Keyboard => !forward && dom.child_handles(host).eq([block]),
                DeletionSource::ExecCommand => {
                    dom.element(padding)?.attributes().is_empty()
                        && is_only_plain_div_line(dom, host, block)
                }
            }
        {
            let from = Boundary {
                container: host,
                offset: 0,
            };
            let to = boundary_of_node(dom, padding, true)?;
            return block_boundary_deletion(runtime, host, [from, to]);
        }
        let node = dom.node(point.container)?;
        if is_text(runtime, point.container) {
            let parent = node.parent_node_id()?;
            let units = node.character_data_value()?.utf16_units();
            if let Some((from, to)) = adjacent_text_span(
                runtime,
                point.container,
                parent,
                &units,
                point.offset,
                if forward {
                    TextStep::Forward
                } else {
                    TextStep::Backspace
                },
            ) {
                if editing_block(runtime, host, point.container) != block {
                    return join_at(point);
                }
                let from = Boundary {
                    container: point.container,
                    offset: from,
                };
                let to = Boundary {
                    container: point.container,
                    offset: to,
                };
                return Some(AdjacentDeletion::Contents(if forward {
                    [hidden_edge.unwrap_or(from), to]
                } else {
                    [from, hidden_edge.unwrap_or(to)]
                }));
            }
        } else if let Some(child) = adjacent_child(dom, point, forward) {
            let candidate = dom.node(child)?;
            let exit = boundary_of_node(dom, child, forward)?;
            if let Some(element) = candidate.as_element() {
                // Outside a paragraph join the body is a separate editor
                // in designMode. Deleting beside it must not treat it as
                // one non-editable object.
                if element.is_html_element("body")
                    && dom.is_html_element_named(point.container, "html")
                    && !is_editable(runtime, child)
                {
                    return None;
                }
                let computed = ComputedStyleRead::new(runtime, child);
                let style = computed.rendered_style_facts()?;
                let no_box = style.display == ComputedDisplayKind::None
                    || (element.is_html_input() && element.input_type() == InputType::Hidden);
                if no_box || style.hides_contents {
                    // Include hidden nodes crossed on the way to visible content.
                    // A box with hidden contents or an inert element is a boundary.
                    if no_box && !element.has_attribute("inert") {
                        hidden_edge.get_or_insert(point);
                    } else {
                        hidden_edge = None;
                    }
                    point = exit;
                    continue;
                }
                if element.is_html_element("table") {
                    // Forward Delete selects the table before a subsequent
                    // command can remove it. Backspace must leave the grid alone.
                    return forward.then(|| AdjacentDeletion::TableEdge {
                        remove_break: skipped_break.filter(|&br| extraneous(br)),
                        select_table: Some(child),
                    });
                }
                let line_break = element.is_html_element("br");
                let horizontal_rule = element.is_html_element("hr");
                // Forward Delete reaches the padding first. Backspace reaches
                // the rule first, whereas execCommand("delete") removes just
                // the preceding object.
                if ((forward && line_break)
                    || (!forward && horizontal_rule && source == DeletionSource::Keyboard))
                    && let Some(bounds) =
                        padded_rule_bounds(runtime, host, child, forward, is_editable)
                {
                    return Some(AdjacentDeletion::Contents(bounds));
                }
                let follows_block = forward
                    && adjacent_child(dom, point, false)
                        .is_some_and(|node| is_rendered_block(runtime, node));
                if (follows_block || (!forward && is_editing_block_display(style.display)))
                    && let Some(action) =
                        empty_line_after_list(runtime, point, block, forward, is_editable)
                {
                    return Some(action);
                }
                if !forward
                    && line_break
                    && editing_block(runtime, host, point.container) != block
                    && std::iter::successors(dom.previous_sibling(child), |&node| {
                        dom.previous_sibling(node)
                    })
                    .find(|&node| !is_empty_or_comment(dom, node))
                    .is_some_and(|node| {
                        !dom.is_html_element_named(node, "br") && !is_rendered_block(runtime, node)
                    })
                {
                    point = exit;
                    continue;
                }
                if line_break && !follows_block {
                    // With a following list item, skip the visible break
                    // before its padding. The join removes only the padding.
                    let joins_next_item = forward
                        && source == DeletionSource::Keyboard
                        && point.container == block
                        && dom.is_html_element_named(block, "li")
                        && dom.next_sibling(block).is_some_and(|next| {
                            dom.is_html_element_named(next, "li")
                                && is_editable(runtime, next)
                                && inert_ancestor(dom, next).is_none()
                                && is_rendered_block(runtime, next)
                        })
                        && trailing_list_break_start(runtime, block, is_editable) == Some(point);
                    if joins_next_item || terminal_break(runtime, host, child) {
                        if forward && source == DeletionSource::ExecCommand {
                            skipped_break = Some(child);
                        }
                        point = exit;
                        continue;
                    }
                    // A padding break and the paragraph after it form one
                    // separator, even when the break is inside inline markup.
                    if forward && let Some(next) = block_after_break(runtime, host, block, child) {
                        if source == DeletionSource::ExecCommand
                            && dom.is_html_element_named(next, "table")
                            && extraneous(child)
                        {
                            return Some(AdjacentDeletion::TableEdge {
                                remove_break: Some(child),
                                select_table: Some(next),
                            });
                        }
                        if let Some(end) = block_edge_boundary(runtime, next, true, is_editable)
                            && blocks_to_join(runtime, host, [caret, end]).is_some()
                        {
                            return Some(AdjacentDeletion::Contents([caret, end]));
                        }
                    }
                }
                // Across a paragraph break the first deletion joins the lines.
                // Keep the inline object on the far side outside the range.
                let replaced = is_replaced_element(element);
                if replaced
                    && style.visibility_visible
                    && is_inline_container(style.display)
                    && !element.has_attribute("inert")
                    && editing_block(runtime, host, point.container) != block
                {
                    return join_at(point);
                }
                // Entering a previous noneditable block from a different
                // paragraph requires an editable line on its far side.
                // An inline noneditable object is still a deletion unit.
                if !forward
                    && source == DeletionSource::Keyboard
                    && is_editing_block_display(style.display)
                    && (element.has_attribute("inert") || !is_editable(runtime, child))
                    && editing_block(runtime, host, point.container) != block
                {
                    return block_after_noneditable_content(
                        runtime,
                        host,
                        block,
                        false,
                        is_editable,
                    )
                    .and_then(join_at);
                }
                let atom = || {
                    let point = hidden_edge.unwrap_or(point);
                    AdjacentDeletion::Contents(if forward {
                        [point, exit]
                    } else {
                        [exit, point]
                    })
                };
                if line_break
                    || horizontal_rule
                    || replaced
                    || element.has_attribute("inert")
                    || !is_editable(runtime, child)
                    || (style.visibility_visible
                        && dom.first_child(child).is_none()
                        && element.local_name().contains('-'))
                {
                    return style.visibility_visible.then(atom);
                }
                // Backward delete immediately outside an anchor removes the
                // wrapper. A caret inside it still edits the preceding text.
                if !forward
                    && source == DeletionSource::ExecCommand
                    && element.is_html_element("a")
                    && is_inline_container(style.display)
                    && editing_block(runtime, host, point.container) == block
                {
                    return Some(AdjacentDeletion::Backspace(BackspaceEdit::UnwrapAnchor(
                        child,
                    )));
                }
                // Empty inline wrappers do not supply a deletion unit. Include
                // them in the range of the next character or line break.
                if source == DeletionSource::ExecCommand
                    && dom.first_child(child).is_none()
                    && element.content_editable_state() == ContentEditableState::Inherit
                    && super::line_break::allows_inline_editing_content(element)
                    && super::line_break::inline_has_no_box_content(computed, style.display)
                {
                    hidden_edge.get_or_insert(point);
                    point = exit;
                    continue;
                }
                if is_editing_block_display(style.display) {
                    // A plain empty paragraph supplies no line of its own.
                    // Keep walking to the next paragraph so the range also
                    // removes the intervening blocks. A BR stops the walk.
                    if point.container != block
                        && element.attributes().is_empty()
                        && (element.is_html_element("div") || element.is_html_element("p"))
                        && dom
                            .child_handles(child)
                            .all(|node| ignorable_list_spacing(runtime, child, node))
                        && let Some(next) = adjacent_child(dom, exit, forward)
                        && (dom.is_html_element_named(next, "div")
                            || dom.node(next).is_some_and(super::is_paragraph_or_heading))
                        && is_editable(runtime, next)
                        && inert_ancestor(dom, next).is_none()
                        && is_rendered_block(runtime, next)
                    {
                        point = exit;
                        continue;
                    }
                    // Only legacy delete preserves a line break between items.
                    // Keyboard Backspace joins the same block edges as Delete.
                    if !forward
                        && source == DeletionSource::ExecCommand
                        && allows_list_item(dom, point.container, child)
                        && let Some(item) = adjacent_child(dom, point, true)
                        && allows_list_item(dom, point.container, item)
                        && is_editable(runtime, item)
                        && [child, item].into_iter().all(|block| {
                            lone_editor_break_with(dom, block, is_inline_formatting).is_none()
                        })
                    {
                        return Some(AdjacentDeletion::Backspace(BackspaceEdit::MergeItems([
                            child, item,
                        ])));
                    }
                    // A trailing blank line can be represented by a BR directly
                    // after a block, with the caret at their shared boundary.
                    if !forward
                        && point.container == block
                        && let Some(line_break) = adjacent_child(dom, point, true)
                        && dom.is_html_element_named(line_break, "br")
                        && std::iter::successors(dom.next_sibling(line_break), |&node| {
                            dom.next_sibling(node)
                        })
                        .find(|&node| !is_empty_or_comment(dom, node))
                        .is_none_or(|node| is_rendered_block(runtime, node))
                    {
                        return Some(AdjacentDeletion::Contents([
                            Boundary {
                                container: child,
                                offset: dom.child_handles(child).count() as u32,
                            },
                            boundary_of_node(dom, line_break, true)?,
                        ]));
                    }
                    if block == host
                        && (forward || !is_text(runtime, caret.container))
                        && (dom
                            .child_handles(child)
                            .all(|node| is_empty_or_comment(dom, node))
                            || lone_editor_break_with(dom, child, is_inline_formatting).is_some())
                    {
                        return Some(atom());
                    }
                    let edge = block_edge_boundary(runtime, child, forward, is_editable)?;
                    return join_at(edge);
                }
            }
            point = Boundary {
                container: child,
                offset: if forward {
                    0
                } else {
                    editing_boundary_length(dom, candidate, child) as u32
                },
            };
            continue;
        }

        if table::is_cell(dom, point.container) {
            // Forward Delete found no content to delete before reaching the
            // cell edge. Leave any skipped padding break and the caret intact.
            if forward || source != DeletionSource::ExecCommand {
                return None;
            }
            let br = break_before_cell(runtime, host, point.container, is_editable)?;
            return extraneous(br).then_some(AdjacentDeletion::TableEdge {
                remove_break: Some(br),
                select_table: None,
            });
        }
        if point.container == host {
            return None;
        }
        if source == DeletionSource::ExecCommand
            && point.container == block
            && let Some(edge) =
                block_after_noneditable_content(runtime, host, block, forward, is_editable)
        {
            return join_at(edge);
        }
        point = boundary_of_node(dom, point.container, forward)?;
    }
}

fn break_before_cell(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut node: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    while node != host {
        let parent = dom.parent_node(node)?;
        let collapse = white_space(runtime, parent);
        let previous =
            std::iter::successors(dom.previous_sibling(node), |&n| dom.previous_sibling(n))
                .find(|&n| !ignorable_line_edge(dom, n, collapse));
        if dom.is_html_element_named(node, "table") {
            // At the first cell only a break directly before the table is
            // adjacent. Do not descend into a separate preceding paragraph.
            return previous.filter(|&n| dom.is_html_element_named(n, "br"));
        }
        if let Some(previous) = previous {
            if !table::is_cell(dom, previous) && !is_table_row_container(dom.node(previous)?) {
                return None;
            }
            let edge = block_edge_boundary(runtime, previous, false, is_editable)?;
            return trailing_break(dom, edge.container, None);
        }
        if !is_table_row_container(dom.node(parent)?) && !dom.is_html_element_named(parent, "table")
        {
            return None;
        }
        node = parent;
    }
    None
}

pub(super) fn is_only_plain_div_line(dom: &DomHost, host: DomHandle, mut block: DomHandle) -> bool {
    while block != host {
        let Some(parent) = dom.parent_node(block) else {
            return false;
        };
        if !dom.child_handles(parent).eq([block])
            || dom.shadow_root_handle(block).is_some()
            || !dom.element(block).is_some_and(|element| {
                element.is_html_element("div") && element.attributes().is_empty()
            })
        {
            return false;
        }
        block = parent;
    }
    true
}

// Both directions join the blank line to the last item. A final BR after
// text is part of the separator. Keep it when it holds an empty line open.
fn empty_line_after_list(
    runtime: &PageScriptHost,
    point: Boundary,
    block: DomHandle,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<AdjacentDeletion> {
    let dom = runtime.dom_host();
    let list = adjacent_child(dom, point, false)?;
    EditingListKind::at(dom, list)?;
    let next = adjacent_child(dom, point, true)?;
    if !is_editable(runtime, next) || inert_ancestor(dom, next).is_some() {
        return None;
    }
    let direct = dom.is_html_element_named(next, "br");
    let end = if direct {
        boundary_of_node(dom, next, true)?
    } else {
        if !(dom.node(next).is_some_and(super::is_paragraph_or_heading)
            || dom.is_html_element_named(next, "div"))
            || !is_rendered_block(runtime, next)
        {
            return None;
        }
        lone_editor_break_with(dom, next, is_inline_formatting)?;
        Boundary {
            container: next,
            offset: 0,
        }
    };
    let edge = block_edge_boundary(runtime, list, false, is_editable)?;
    let item = edge.container;
    let expected_block = if forward { item } else { end.container };
    if block != expected_block
        || !dom.is_html_element_named(item, "li")
        || dom.parent_node(item) != Some(list)
    {
        return None;
    }
    let start = if let Some(br) = trailing_break(dom, item, None)
        && is_editable(runtime, br)
        && inert_ancestor(dom, br).is_none()
        && !super::line_break::starts_line(runtime, item, br)
    {
        boundary_of_node(dom, br, false)?
    } else {
        edge
    };
    Some(if direct {
        AdjacentDeletion::BreakAfterList([start, end])
    } else {
        AdjacentDeletion::Contents([start, end])
    })
}

// A delete command at a line edge can consume whole noneditable blocks
// before joining the two editable lines. Walk through list wrappers, but
// never leave an editing host or cross a cell to find the opposite edge.
fn block_after_noneditable_content(
    runtime: &PageScriptHost,
    host: DomHandle,
    block: DomHandle,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let sibling = |node| {
        if forward {
            dom.next_sibling(node)
        } else {
            dom.previous_sibling(node)
        }
    };
    let mut parent = dom.parent_node(block)?;
    let mut next = sibling(block);
    let mut crossed = false;
    loop {
        let Some(node) = std::iter::successors(next, |&node| sibling(node))
            .find(|&node| !ignorable_list_spacing(runtime, parent, node))
        else {
            if parent == host || EditingListKind::at(dom, parent).is_none() {
                return None;
            }
            next = sibling(parent);
            parent = dom.parent_node(parent)?;
            continue;
        };
        let element = dom.node(node)?.as_element()?;
        let locked = element.content_editable_state() == ContentEditableState::False;
        let list = EditingListKind::at(dom, node).is_some();
        if !crossed && !locked && !list {
            return None;
        }
        let style = ComputedStyleRead::new(runtime, node).rendered_style_facts()?;
        if !is_editing_block_display(style.display)
            || !style.visibility_visible
            || style.hides_contents
            || element.has_attribute("inert")
            || element.is_html_element("table")
            || element.is_html_element("hr")
            || is_replaced_element(element)
        {
            return None;
        }
        if locked {
            crossed = true;
            next = sibling(node);
        } else if list && is_editable(runtime, node) {
            parent = node;
            next = Some(if forward {
                dom.first_child(node)?
            } else {
                dom.dom().last_child(node)?
            });
        } else {
            return block_edge_boundary(runtime, node, forward, is_editable);
        }
    }
}

pub(super) fn block_edge_boundary(
    runtime: &PageScriptHost,
    mut block: DomHandle,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    loop {
        if !is_editable(runtime, block)
            || inert_ancestor(dom, block).is_some()
            || dom.is_html_element_named(block, "table")
            || dom
                .node(block)
                .and_then(|node| node.as_element())
                .is_some_and(is_replaced_element)
        {
            return None;
        }
        let collapse = white_space(runtime, block);
        let is_content = |child| !ignorable_line_edge(dom, child, collapse);
        let (child, offset) = if forward {
            let mut offset = 0;
            let child = dom.child_handles(block).find(|&child| {
                let skip = !is_content(child);
                offset += usize::from(skip);
                !skip
            });
            (child, offset)
        } else {
            let child = dom
                .child_handles_reversed(block)
                .find(|&child| is_content(child));
            let offset = child
                .and_then(|child| dom.child_index(block, child))
                .map_or(0, |offset| offset + 1);
            (child, offset)
        };
        if let Some(child) = child.filter(|&child| is_rendered_block(runtime, child)) {
            block = child;
        } else {
            return Some(Boundary {
                container: block,
                offset: offset as u32,
            });
        }
    }
}

fn has_inline_before_child_block(
    runtime: &PageScriptHost,
    host: DomHandle,
    block: DomHandle,
) -> bool {
    let dom = runtime.dom_host();
    let Some(branch) = child_within(dom, host, block) else {
        return false;
    };
    let collapse = white_space(runtime, host);
    std::iter::successors(dom.previous_sibling(branch), |&node| {
        dom.previous_sibling(node)
    })
    .find(|&node| !ignorable_line_edge(dom, node, collapse))
    .is_some_and(|node| !is_rendered_block(runtime, node))
}

pub(super) fn ignorable_line_edge(
    dom: &DomHost,
    node: DomHandle,
    collapse: ComputedWhiteSpaceCollapseKind,
) -> bool {
    is_empty_or_comment(dom, node)
        || dom
            .node(node)
            .and_then(|node| node.character_data_value())
            .is_some_and(|data| {
                data.utf16_units()
                    .iter()
                    .all(|&unit| collapses_white_space(collapse, unit))
            })
}

fn empty_item_container_before(
    runtime: &PageScriptHost,
    host: DomHandle,
    item: DomHandle,
    next: Boundary,
) -> Option<(DomHandle, DomHandle)> {
    let dom = runtime.dom_host();
    let container = dom.parent_node(item)?;
    if next.offset != 0
        || item == host
        || container == host
        || dom.first_child(item).is_some()
        || !dom.child_handles(container).eq([item])
        || dom.shadow_root_handle(container).is_some()
        || dom.shadow_root_handle(item).is_some()
        || !dom
            .dom()
            .contains(dom.next_sibling(container)?, next.container)
        || !ComputedStyleRead::new(runtime, container)
            .computed_values()?
            .clone_display()
            .is_item_container()
    {
        return None;
    }
    Some((dom.parent_node(container)?, container))
}

fn keep_list_line(
    dom: &DomHost,
    host: DomHandle,
    [left, right]: [DomHandle; 2],
    source: DeletionSource,
    forward: bool,
) -> bool {
    if dom.first_child(left).is_some() {
        return false;
    }
    // Forward deletion can consume a whole paragraph up to a block inside
    // the following list. Keep that block in its item. Text directly inside
    // an item still joins the preceding paragraph.
    if forward
        && dom.first_child(right).is_some()
        && let Some(list) = dom.next_sibling(left)
        && EditingListKind::at(dom, list).is_some()
        && let Some(item) = dom.parent_node(right)
        && dom.is_html_element_named(item, "li")
        && dom.parent_node(item) == Some(list)
    {
        return true;
    }
    if source != DeletionSource::Keyboard {
        return false;
    }
    // Pulling a definition or list item from another list into an emptied
    // term would turn the surviving line into a term.
    if dom.is_html_element_named(left, "dt")
        && let Some(terms) = dom.parent_node(left)
        && dom.is_html_element_named(terms, "dl")
        && let Some(list) = dom.parent_node(right)
        && list != terms
        && allows_list_item(dom, list, right)
        && !dom.is_html_element_named(right, "dt")
    {
        return dom.first_child(right).is_some();
    }
    if !is_deeper_list_item(dom, host, right, left) {
        return false;
    }
    // A sublist inside a sibling item keeps its own caret line even when
    // the selection emptied it. A separate list needs surviving content.
    dom.first_child(right).is_some()
        || dom
            .parent_node(left)
            .and_then(|list| child_within(dom, list, right))
            .is_some_and(|item| dom.is_html_element_named(item, "li"))
}

fn is_deeper_list_item(dom: &DomHost, host: DomHandle, item: DomHandle, other: DomHandle) -> bool {
    if !dom.is_html_element_named(item, "li") || !dom.is_html_element_named(other, "li") {
        return false;
    }
    // Count list ancestors directly because editing can leave a nested
    // list without an intervening item wrapper.
    let depth = |item| {
        std::iter::successors(dom.parent_node(item), |&node| dom.parent_node(node))
            .take_while(|&node| node != host)
            .filter(|&node| EditingListKind::at(dom, node).is_some())
            .count()
    };
    let other_depth = depth(other);
    other_depth > 0 && depth(item) > other_depth
}

// A terminal BR pads the current line. A second BR immediately before
// it represents the visible break that survives the join.
fn trailing_list_break_start(
    runtime: &PageScriptHost,
    item: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    if !dom.is_html_element_named(item, "li") {
        return None;
    }
    let first = dom
        .child_handles_reversed(item)
        .take(2)
        .take_while(|&child| {
            dom.is_html_element_named(child, "br")
                && is_editable(runtime, child)
                && inert_ancestor(dom, child).is_none()
        })
        .last()?;
    boundary_of_node(dom, first, false).filter(|edge| edge.offset != 0)
}

// A join between a block and its own inline content removes the BR
// immediately before the child block or at the end of that block.
pub(super) fn nested_join_break_start(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    if start.container == end.container || end.offset != 0 {
        return None;
    }
    let dom = runtime.dom_host();
    let [left, right] = blocks_to_join(runtime, host, [start, end])?;
    let reference = child_within(dom, left, right);
    if reference.is_none() && !dom.dom().contains(right, left) {
        return None;
    }
    let br = trailing_break(dom, left, reference)?;
    if !is_editable(runtime, br) || inert_ancestor(dom, br).is_some() {
        return None;
    }
    boundary_of_node(dom, br, false)
}

pub(super) fn join_start(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    if start.container == end.container || end.offset != 0 {
        return None;
    }
    if !dom.is_html_element_named(end.container, "li") {
        if dom.next_sibling(start.container) != Some(end.container)
            || start.offset as usize != dom.child_handles(start.container).count()
        {
            return None;
        }
        let (left, right, _) =
            enclosing_sibling_blocks(runtime, host, start.container, end.container)?;
        let padded = lone_editor_break_with(dom, right, is_inline_formatting).is_some();
        let br = break_removed_on_join(runtime, left, padded)?;
        if !is_editable(runtime, br) || inert_ancestor(dom, br).is_some() {
            return None;
        }
        let first = empty_wrappers_before_padding(runtime, left, br)
            .last()
            .copied()
            .unwrap_or(br);
        return boundary_of_node(dom, first, false);
    }
    if let Some(edge) = trailing_list_break_start(runtime, start.container, is_editable)
        && start.offset as usize == dom.child_handles(start.container).count()
    {
        return Some(edge);
    }
    // Backspace at a multiline item starts at the preceding item boundary.
    (!forward
        && list_line_separator(runtime, [start.container, end.container], is_editable).is_some())
    .then_some(start)
}

fn list_line_separator(
    runtime: &PageScriptHost,
    [left, right]: [DomHandle; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    if left == right
        || !dom.is_html_element_named(left, "li")
        || !dom.is_html_element_named(right, "li")
        || dom.dom().contains(left, right)
        || dom.dom().contains(right, left)
    {
        return None;
    }
    let mut children = dom.child_handles(right);
    let separator = children
        .find(|&child| dom.is_html_element_named(child, "br") || !is_inline(runtime, child))?;
    if !dom.is_html_element_named(separator, "br") || !is_editable(runtime, separator) {
        return None;
    }
    // A trailing padding break does not introduce another line.
    let collapse = white_space(runtime, right);
    children
        .any(|node| !ignorable_line_edge(dom, node, collapse))
        .then_some(separator)
}

// Only a standalone inline BR can join directly to the following text.
// Keep padding breaks, block joins, and noneditable objects on their own paths.
pub(super) fn joins_at_inline_break(
    runtime: &PageScriptHost,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let dom = runtime.dom_host();
    start.container == end.container
        && start.offset.checked_add(1) == Some(end.offset)
        && !is_text(runtime, start.container)
        && adjacent_child(dom, start, true).is_some_and(|node| {
            dom.is_html_element_named(node, "br")
                && is_editable(runtime, node)
                && inert_ancestor(dom, node).is_none()
                && is_inline(runtime, node)
                && adjacent_inline_content(runtime, node, true)
        })
}

// A block rule already ends the preceding line. Its padding BR must not
// become a visible break after the rule disappears. A BR on an empty line
// instead represents that line and needs to survive Backspace.
fn padded_rule_bounds(
    runtime: &PageScriptHost,
    host: DomHandle,
    child: DomHandle,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let (br, rule) = if forward {
        (child, dom.next_sibling(child)?)
    } else {
        (dom.previous_sibling(child)?, child)
    };
    if !dom.is_html_element_named(br, "br") || !dom.is_html_element_named(rule, "hr") {
        return None;
    }
    let editable_display = |node| {
        if !is_editable(runtime, node) || inert_ancestor(dom, node).is_some() {
            return None;
        }
        let style = ComputedStyleRead::new(runtime, node).rendered_style_facts()?;
        (style.visibility_visible && !style.hides_contents).then_some(style.display)
    };
    if !is_inline_container(editable_display(br)?)
        || !is_editing_block_display(editable_display(rule)?)
        || super::line_break::starts_line(runtime, host, br)
    {
        return None;
    }
    Some([
        boundary_of_node(dom, br, false)?,
        boundary_of_node(dom, rule, true)?,
    ])
}

fn block_after_break(
    runtime: &PageScriptHost,
    host: DomHandle,
    block: DomHandle,
    mut tail: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let following = |node| {
        let next = dom.next_sibling(node)?;
        let collapse = white_space(runtime, dom.parent_node(node)?);
        std::iter::successors(Some(next), |&sibling| dom.next_sibling(sibling))
            .find(|&sibling| !ignorable_line_edge(dom, sibling, collapse))
    };
    loop {
        if let Some(next) = following(tail) {
            return is_rendered_block(runtime, next).then_some(next);
        }
        let parent = dom.parent_node(tail)?;
        if parent == host {
            return None;
        }
        if parent == block {
            // Terminal breaks have already been skipped. Reaching this
            // edge means the range must include collapsed text after the
            // break, possibly inside one of the inline wrappers.
            return following(block).filter(|&next| is_rendered_block(runtime, next));
        }
        let style = ComputedStyleRead::new(runtime, parent);
        let display = style.rendered_style_facts()?.display;
        let wrapper = dom.node(parent)?;
        if !(is_inline_formatting(wrapper) || link::is_editing_link(wrapper))
            || !super::line_break::inline_has_no_box_content(style, display)
        {
            return None;
        }
        tail = parent;
    }
}

fn block_boundary_deletion(
    runtime: &PageScriptHost,
    host: DomHandle,
    [from, to]: [Boundary; 2],
) -> Option<AdjacentDeletion> {
    let dom = runtime.dom_host();
    if to.offset == 0
        && let Some((left, right, _)) =
            enclosing_sibling_blocks(runtime, host, from.container, to.container)
        && dom.next_sibling(left) == Some(right)
    {
        return Some(sibling_block_boundary(dom, left, right));
    }
    blocks_to_join(runtime, host, [from, to])?;
    Some(AdjacentDeletion::Contents([from, to]))
}

fn sibling_block_boundary(dom: &DomHost, left: DomHandle, right: DomHandle) -> AdjacentDeletion {
    AdjacentDeletion::Contents([
        Boundary {
            container: left,
            offset: dom.child_handles(left).count() as u32,
        },
        Boundary {
            container: right,
            offset: 0,
        },
    ])
}

fn inert_ancestor(dom: &DomHost, node: DomHandle) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node)).find(|&node| {
        dom.node(node)
            .and_then(|node| node.as_element())
            .is_some_and(|element| element.has_attribute("inert"))
    })
}

pub(super) fn editing_block(
    runtime: &PageScriptHost,
    host: DomHandle,
    node: DomHandle,
) -> DomHandle {
    std::iter::successors(Some(node), |&node| runtime.dom_host().parent_node(node))
        .take_while(|&node| node != host)
        .find(|&node| is_rendered_block(runtime, node))
        .unwrap_or(host)
}

pub(super) fn is_rendered_block(runtime: &PageScriptHost, node: DomHandle) -> bool {
    ComputedStyleRead::new(runtime, node)
        .rendered_style_facts()
        .is_some_and(|style| is_editing_block_display(style.display))
}

pub(super) fn is_editing_block_display(display: ComputedDisplayKind) -> bool {
    !matches!(
        display,
        ComputedDisplayKind::None | ComputedDisplayKind::InlineTable
    ) && !is_inline_container(display)
}

fn is_empty_or_comment(dom: &DomHost, node: DomHandle) -> bool {
    dom.node(node).is_some_and(|node| {
        node.node_type() == NodeType::Comment
            || node
                .character_data_value()
                .is_some_and(|data| data.is_empty())
    })
}

pub(super) fn terminal_break(
    runtime: &PageScriptHost,
    host: DomHandle,
    line_break: DomHandle,
) -> bool {
    let dom = runtime.dom_host();
    let Some(parent) = dom.parent_node(line_break) else {
        return false;
    };
    let block = editing_block(runtime, host, parent);
    std::iter::successors(Some(line_break), |&node| dom.parent_node(node))
        .take_while(|&node| node != block)
        .all(|node| {
            std::iter::successors(dom.next_sibling(node), |&node| dom.next_sibling(node))
                .all(|sibling| is_empty_or_comment(dom, sibling))
        })
}

pub(super) fn trailing_break(
    dom: &DomHost,
    block: DomHandle,
    before: Option<DomHandle>,
) -> Option<DomHandle> {
    let last = match before {
        Some(reference) => dom.previous_sibling(reference),
        None => dom.dom().last_child(block),
    };
    trailing_inline_content(dom, last, true).filter(|&node| dom.is_html_element_named(node, "br"))
}

// A separator and the text left at the join can both be inside formatting.
// Comments and empty text nodes do not separate the caret from either one.
fn trailing_inline_content(
    dom: &DomHost,
    mut last: Option<DomHandle>,
    through_links: bool,
) -> Option<DomHandle> {
    loop {
        let node = std::iter::successors(last, |&node| dom.previous_sibling(node))
            .find(|&node| !is_empty_or_comment(dom, node))?;
        if !dom.node(node).is_some_and(|node| {
            is_inline_formatting(node) || (through_links && link::is_editing_link(node))
        }) {
            return Some(node);
        }
        last = dom.dom().last_child(node);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TextStep {
    Forward,
    CaretForward,
    Backward,
    Backspace,
}

pub(super) fn adjacent_text_span(
    runtime: &PageScriptHost,
    node: DomHandle,
    parent: DomHandle,
    units: &[u16],
    offset: u32,
    step: TextStep,
) -> Option<(u32, u32)> {
    let offset = offset as usize;
    let forward = matches!(step, TextStep::Forward | TextStep::CaretForward);
    let at = if forward {
        offset
    } else {
        offset.checked_sub(1)?
    };
    let collapse = white_space(runtime, parent);
    let collapses = |unit| collapses_white_space(collapse, unit);
    let (from, to) = if collapses(*units.get(at)?) {
        let from = at
            - units[..at]
                .iter()
                .rev()
                .take_while(|&&unit| collapses(unit))
                .count();
        let to = at
            + units[at..]
                .iter()
                .take_while(|&&unit| collapses(unit))
                .count();
        let before = from != 0 || adjacent_inline_content(runtime, node, false);
        let after = to != units.len() || adjacent_inline_content(runtime, node, true);
        // A preserved newline makes the adjacent space run invisible. The
        // edit trims that run before stepping to the next deletion unit.
        // Include that unit in the original coordinates for beforeinput.
        let at_line_edge = collapse == ComputedWhiteSpaceCollapseKind::PreserveBreaks
            && (matches!(units[..from].last(), Some(0x0a | 0x0d))
                || matches!(units.get(to), Some(0x0a | 0x0d)));
        match (before, after, forward) {
            (_, _, true) if at_line_edge && step == TextStep::Forward => {
                (from, grapheme_span(units, to, step)?.1)
            }
            (_, _, false) if at_line_edge && step == TextStep::Backspace => {
                (grapheme_span(units, from.checked_sub(1)?, step)?.0, to)
            }
            // The first space owns the visible advance. A second caret step
            // skips the remaining collapsed spaces, even at an inline edge.
            // Forward deletion still consumes the complete run.
            (true, true, true) if step == TextStep::CaretForward => {
                if offset == from {
                    (from, from + 1)
                } else {
                    grapheme_span(units, to, step)?
                }
            }
            (true, true, _) => (from, to),
            (true, false, false) if from > 0 => (grapheme_span(units, from - 1, step)?.0, to),
            (false, true, true) if to < units.len() => (from, grapheme_span(units, to, step)?.1),
            _ => return None,
        }
    } else {
        grapheme_span(units, at, step)?
    };
    Some((from as u32, to as u32))
}

fn grapheme_span(units: &[u16], at: usize, step: TextStep) -> Option<(usize, usize)> {
    let mut from = 0;
    for to in GraphemeClusterSegmenter::new().segment_utf16(units).skip(1) {
        if at < to {
            if step == TextStep::Backspace && to - from > 1 {
                from = backspace_start(units, from, to);
            }
            return Some((from, to));
        }
        from = to;
    }
    None
}

// Backspace removes one conjoining jamo or combining mark at a time.
// Precomposed syllables, variation sequences and emoji keycaps stay intact.
fn backspace_start(units: &[u16], from: usize, to: usize) -> usize {
    let last = utf16_previous_scalar_boundary(units, to);
    if last == from {
        return from;
    }
    let Some(Ok(ch)) = char::decode_utf16(units[last..to].iter().copied()).next() else {
        return from;
    };
    if matches!(
        CodePointMapData::<HangulSyllableType>::new().get(ch),
        HangulSyllableType::LeadingJamo
            | HangulSyllableType::VowelJamo
            | HangulSyllableType::TrailingJamo
    ) {
        return last;
    }
    if !GeneralCategoryGroup::Mark.contains(CodePointMapData::<GeneralCategory>::new().get(ch))
        || CodePointSetData::new::<VariationSelector>().contains(ch)
        || (ch == '\u{20e3}'
            && matches!(
                char::from_u32(u32::from(units[from])),
                Some('#' | '*' | '0'..='9')
            ))
    {
        return from;
    }
    last
}

// Selecting all the children of a line includes its final placeholder in
// the DOM range. Keep it in the block when removing the preceding content.
pub(super) fn exclude_line_placeholder(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, mut end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Boundary {
    let dom = runtime.dom_host();
    if start.container == end.container
        && start.offset == 0
        && (end.container != host || end.offset == 1)
        && dom.is_html_element_named(end.container, "div")
        && let Some(br) = super::adjacent_plain_break(dom, end.container, end, false)
        && dom.next_sibling(br).is_none()
        && is_editable(runtime, br)
    {
        end.offset -= 1;
    }
    end
}

// An ordinary inline container can disappear with its last text run.
// Keep attributed elements, independent boxes and shadow hosts intact.
pub(super) fn is_plain_inline_container(runtime: &PageScriptHost, node: DomHandle) -> bool {
    let dom = runtime.dom_host();
    let Some(element) = dom.element(node) else {
        return false;
    };
    if !element.attributes().is_empty()
        || !super::line_break::allows_inline_editing_content(element)
        || is_replaced_element(element)
        || dom.shadow_root_handle(node).is_some()
    {
        return false;
    }
    let style = ComputedStyleRead::new(runtime, node);
    style.rendered_style_facts().is_some_and(|facts| {
        facts.visibility_visible
            && !facts.hides_contents
            && super::line_break::inline_has_no_box_content(style, facts.display)
    })
}

fn covers_entire_text(runtime: &PageScriptHost, [from, to]: [Boundary; 2]) -> bool {
    let dom = runtime.dom_host();
    from.container == to.container
        && from.offset == 0
        && is_text(runtime, from.container)
        && dom.node(from.container).is_some_and(|node| {
            to.offset as usize == editing_boundary_length(dom, node, from.container)
        })
}

// Plaintext editors cannot recreate a typing style with rich-text overrides.
// When the selection clears the only run in a block, keep its formatting
// around the placeholder. A surviving sibling already supplies a caret.
pub(super) fn plaintext_line_wrapper(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [from, to]: [Boundary; 2],
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    if !covers_entire_text(runtime, [from, to]) {
        return None;
    }
    let parent = dom.parent_node(from.container)?;
    if !is_inline_formatting(dom.node(parent)?)
        || crate::native_bridge::document::node_has_rich_editing_host(
            runtime,
            document,
            host,
            from.container,
        )
    {
        return None;
    }
    let block = editing_block(runtime, host, parent);
    (super::boundary_at_ancestor_edge(dom, from, block) == Some(false)
        && super::boundary_at_ancestor_edge(dom, to, block) == Some(true))
    .then_some(parent)
}

// Keep the typing position inside a wrapper with surviving children or
// attributed formatting. Siblings outside the emptied run can stay in place
// while the editing style overrides preserve the selection's formatting.
fn cleared_inline_run(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut node: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    while let Some(parent) = dom.parent_node(node) {
        if parent == host || is_rendered_block(runtime, parent) {
            return Some(node);
        }
        if dom.first_child(parent) != Some(node) || dom.next_sibling(node).is_some() {
            return None;
        }
        if dom.is_html_element_named(parent, "span") {
            return Some(parent);
        }
        if is_inline_formatting(dom.node(parent)?) {
            if !dom.element(parent)?.attributes().is_empty() {
                return None;
            }
        } else if !is_plain_inline_container(runtime, parent) {
            return None;
        }
        node = parent;
    }
    None
}

// A plain div that held the editor's only line no longer supplies a
// paragraph once its contents have been removed. Keep explicit formatting,
// author attributes and any structure next to the edited line.
pub(super) fn prune_empty_editor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    caret: v8::Local<'s, v8::Object>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let mut node = range::native_range_boundary_handles(scope, caret)?
        .start
        .container;
    if dom.first_child(node).is_some() {
        return Some(());
    }
    let mut path = Vec::new();
    while node != host {
        let data = dom.node(node)?;
        let parent = dom.parent_node(node)?;
        if dom.first_child(parent) != Some(node)
            || dom.next_sibling(node).is_some()
            || !(data.as_text().is_some_and(|text| text.data().is_empty())
                || data
                    .as_element()
                    .is_some_and(|e| e.is_html_element("div") && e.attributes().is_empty()))
        {
            return Some(());
        }
        path.push((parent, node));
        node = parent;
    }
    for (parent, child) in path {
        let runtime = unsafe { &mut *runtime_ptr };
        if !is_editable(runtime, child)
            || !is_editable(runtime, parent)
            || !runtime.remove_child(scope, runtime_ptr, parent, child)
        {
            return None;
        }
    }
    Some(())
}

// Only a deletion reaching the edge of a text node touches the empty
// siblings between it and the next run. Keep both surviving nodes intact
// so live ranges in either one still refer to the same text.
fn prune_intervening_empty_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    for forward in [false, true] {
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        let sibling = |node| {
            if forward {
                dom.next_sibling(node)
            } else {
                dom.previous_sibling(node)
            }
        };
        let empty = |&node: &DomHandle| is_text(runtime, node) && is_empty_or_comment(dom, node);
        let Some(first) = sibling(point.container).filter(empty) else {
            continue;
        };
        let Some(text) = dom.node(point.container) else {
            return;
        };
        let edge = if forward {
            editing_boundary_length(dom, text, point.container)
        } else {
            0
        };
        if point.offset as usize != edge {
            continue;
        }
        let mut gap = vec![first];
        let mut next = sibling(first);
        while let Some(node) = next.filter(empty) {
            gap.push(node);
            next = sibling(node);
        }
        if next.is_some_and(|node| is_text(runtime, node)) {
            for child in gap {
                prune_empty_boundary(scope, runtime_ptr, host, child, is_editable);
            }
        }
    }
}

// A formatting element can be the paragraph that owns the caret, for
// example a span that is a flex or grid item.
fn prunable_inline(runtime: &PageScriptHost, node: DomHandle) -> bool {
    if runtime
        .dom_host()
        .node(node)
        .is_some_and(is_inline_formatting)
    {
        is_inline(runtime, node)
    } else {
        is_plain_inline_container(runtime, node)
    }
}

// Preview the chain of empty wrappers prune_empty_boundary will remove.
// Keep an adjacent text caret on the near side if it survives the edit.
pub(super) fn pruned_inline_target(
    runtime: &PageScriptHost,
    host: DomHandle,
    [from, to]: [Boundary; 2],
    caret: Boundary,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    if !covers_entire_text(runtime, [from, to]) {
        return None;
    }
    let mut node = from.container;
    while let Some(parent) = dom.parent_node(node)
        && parent != host
        && dom.first_child(parent) == Some(node)
        && dom.next_sibling(node).is_none()
        && is_editable(runtime, parent)
        && prunable_inline(runtime, parent)
    {
        node = parent;
    }
    if node == from.container
        || plaintext_line_wrapper(runtime, dom.owner_document_handle(host)?, host, [from, to])
            .is_some()
    {
        return None;
    }
    let (mut start, mut end) = node_edges(dom, node)?;
    let neighbor = if forward {
        dom.previous_sibling(node)
    } else {
        dom.next_sibling(node)
    };
    if let Some(neighbor) = neighbor
        && super::boundary_at_ancestor_edge(dom, caret, neighbor) == Some(forward)
    {
        if forward {
            start = caret;
        } else {
            end = caret;
        }
    }
    Some([start, end])
}

pub(super) fn prune_empty_boundary(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    mut node: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    while node != host {
        let runtime = unsafe { &mut *runtime_ptr };
        let dom = runtime.dom_host();
        let Some(parent) = dom.parent_node(node) else {
            return;
        };
        let empty = dom.node(node).is_some_and(|data| {
            if is_text(runtime, node) {
                data.character_data_value()
                    .is_some_and(|data| data.is_empty())
            } else {
                dom.first_child(node).is_none() && prunable_inline(runtime, node)
            }
        });
        if !empty
            || !is_editable(runtime, node)
            || !is_editable(runtime, parent)
            || !runtime.remove_child(scope, runtime_ptr, parent, node)
        {
            return;
        }
        node = parent;
    }
}

// A join consumes the separator after visible content even when the
// incoming paragraph is empty. Keep the break holding a blank line open.
fn break_removed_on_join(
    runtime: &PageScriptHost,
    left: DomHandle,
    right_has_padding: bool,
) -> Option<DomHandle> {
    let br = trailing_break(runtime.dom_host(), left, None)?;
    (!right_has_padding || !super::line_break::starts_line(runtime, left, br)).then_some(br)
}

fn join_sibling_blocks(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    blocks: (DomHandle, DomHandle, DomHandle),
    policy: BlockStylePolicy,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let (left, right, parent) = blocks;
    if dom.parent_node(left) != Some(parent)
        || dom.next_sibling(left) != Some(right)
        || !is_editable(runtime, left)
        || !is_editable(runtime, right)
    {
        return;
    }
    let right_padding = lone_editor_break_with(dom, right, is_inline_formatting);
    if let Some(line_break) = right_padding {
        remove_joining_break(scope, runtime_ptr, right, line_break, is_editable);
    }
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if dom.parent_node(left) == Some(parent)
        && dom.next_sibling(left) == Some(right)
        && let Some(line_break) = break_removed_on_join(runtime, left, right_padding.is_some())
    {
        remove_joining_break(scope, runtime_ptr, left, line_break, is_editable);
    }
    let _ = merge_sibling_blocks(scope, runtime_ptr, document, blocks, policy, is_editable);
}

// A caret in empty formatting just before a paragraph placeholder is
// still at the start of the blank line. Walk back from the break and
// stop at any wrapper that contributes a box or contains other nodes.
fn empty_wrappers_before_padding(
    runtime: &PageScriptHost,
    block: DomHandle,
    br: DomHandle,
) -> Vec<DomHandle> {
    let dom = runtime.dom_host();
    let previous = dom.previous_sibling(br);
    if !previous
        .and_then(|node| dom.node(node))
        .is_some_and(is_inline_formatting)
        || lone_editor_break_with(dom, block, is_inline_formatting) != Some(br)
    {
        return Vec::new();
    }
    std::iter::successors(previous, |&node| dom.previous_sibling(node))
        .take_while(|&wrapper| {
            dom.dom()
                .light_subtree_handles(wrapper, true)
                .all(|node| is_plain_inline_container(runtime, node))
        })
        .collect()
}

fn remove_joining_break(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    block: DomHandle,
    line_break: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let wrappers = empty_wrappers_before_padding(runtime, block, line_break);
    if let Some(container) = runtime.dom_host().parent_node(line_break)
        && is_editable(runtime, container)
        && runtime.remove_child(scope, runtime_ptr, container, line_break)
    {
        for wrapper in wrappers {
            if runtime.dom_host().parent_node(wrapper) == Some(container)
                && is_editable(runtime, wrapper)
            {
                let _ = runtime.remove_child(scope, runtime_ptr, container, wrapper);
            }
        }
        prune_empty_boundary(scope, runtime_ptr, block, container, is_editable);
        return true;
    }
    false
}

fn canonical_caret(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    joined: bool,
) -> Boundary {
    let dom = runtime.dom_host();
    let previous = if caret.offset == 0 && is_text(runtime, caret.container) {
        dom.previous_sibling(caret.container)
            .filter(|&node| is_text(runtime, node) && !is_empty_or_comment(dom, node))
    } else {
        trailing_inline_content(dom, adjacent_child(dom, caret, false), joined)
    };
    if let Some(container) = previous.filter(|&node| is_text(runtime, node))
        && let Some(text) = dom
            .node(container)
            .and_then(|node| node.character_data_value())
    {
        return Boundary {
            container,
            offset: text.utf16_units().len() as u32,
        };
    }
    let caret = previous
        .filter(|&node| dom.is_html_element_named(node, "br"))
        .filter(|&line_break| terminal_break(runtime, host, line_break))
        .and_then(|line_break| boundary_of_node(dom, line_break, false))
        .unwrap_or(caret);
    let text = if is_text(runtime, caret.container) {
        Some((caret.container, caret.offset))
    } else {
        // Deleting a text node leaves a live boundary in its parent. A
        // neighboring run outside that parent can belong to another line
        // or carry a different typing style.
        let inside = |side| {
            text_boundary(dom, caret.container, caret.offset, side)
                .filter(|&(text, _)| dom.dom().contains(caret.container, text))
        };
        inside(RangeBoundarySide::End).or_else(|| inside(RangeBoundarySide::Start))
    };
    text.map_or(caret, |(container, offset)| Boundary { container, offset })
}

// Pruning an emptied text node can leave the caret just after its
// previous sibling instead of at the end of the surviving text.
fn terminal_line_break_parent(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let text = if !is_text(runtime, caret.container) {
        adjacent_child(dom, caret, false)?
    } else if caret.offset == 0 {
        let previous = dom.previous_sibling(caret.container)?;
        if dom.is_html_element_named(previous, "br") {
            return dom
                .parent_node(previous)
                .filter(|_| terminal_break(runtime, host, previous));
        }
        previous
    } else {
        caret.container
    };
    let data = dom.node(text)?.character_data_value()?;
    if !data.as_str_lossy().ends_with(['\n', '\r'])
        || !is_text(runtime, text)
        || (text == caret.container && caret.offset as usize != data.utf16_units().len())
    {
        return None;
    }
    let parent = dom.parent_node(text)?;
    (super::line_break::allows_inline_editing_content(dom.element(parent)?)
        && preserves_newlines(runtime, parent)
        && terminal_break(runtime, host, text))
    .then_some(parent)
}

fn is_visible_replaced_element(runtime: &PageScriptHost, node: DomHandle) -> bool {
    let Some(element) = runtime.dom_host().element(node) else {
        return false;
    };
    is_replaced_element(element)
        && !(element.is_html_input() && element.input_type() == InputType::Hidden)
        && ComputedStyleRead::new(runtime, node)
            .rendered_style_facts()
            .is_some_and(|style| {
                style.visibility_visible
                    && !style.hides_contents
                    && style.display != ComputedDisplayKind::None
            })
}

fn pad_empty_line(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    caret: Boundary,
    preserve_inline_line: bool,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let dom = runtime.dom_host();
    // A terminal newline or BR starts the empty line. Keep it separate
    // from the placeholder that typing will consume.
    if let Some(parent) = terminal_line_break_parent(runtime, host, caret) {
        let placeholder = create_break(runtime, document);
        let _ = runtime.append_child(scope, runtime_ptr, parent, placeholder);
        return;
    }
    if is_text(runtime, caret.container) {
        return;
    }
    if !is_rendered_block(runtime, editing_block(runtime, host, caret.container))
        && (!preserve_inline_line
            || caret.container != host
            || !super::line_break::inline_host_needs_break(runtime, host))
    {
        return;
    }
    let next = adjacent_child(dom, caret, true);
    let is_block = |node| is_rendered_block(runtime, node);
    if !next.is_none_or(is_block) || !adjacent_child(dom, caret, false).is_none_or(is_block) {
        return;
    }
    let line_break = create_break(runtime, document);
    let _ = runtime.insert_before(scope, runtime_ptr, caret.container, line_break, next);
}
