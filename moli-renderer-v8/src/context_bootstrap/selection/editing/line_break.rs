use super::block_join::{
    BlockJoin, BlockStylePolicy, blocks_to_join, first_line_end, join_blocks,
    preserve_joined_white_space, preserve_sibling_block_formatting,
};
use super::block_selection::ordered_selection;
use super::deletion::{exclude_line_placeholder, is_editing_block_display};
use super::inline_style::EditingInlineStyleOverrides;
use super::{
    DomHandle, NodeType, PageScriptHost, RangeBoundarySide, XHTML_NS, collapse_editing_selection,
    expand_rich_replacement_boundary, fragment_insertion_point, is_inline_formatting,
    is_paragraph_or_heading, is_replacement_wrapper, is_text, link, new_editing_range,
    node_wrapper_from_handle, range, range_insert_node_at_boundary, replace_text_span,
    selection_value_for_window,
};
use crate::context_bootstrap::selection::editing_caret::{
    is_collapsible_space, is_replaced_element,
};
use crate::dom::native::{ContentEditableState, Element};
use crate::native_bridge::{SelectionBoundarySnapshot, element::ComputedStyleRead};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use style::Zero;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::values::computed::Float;

pub(super) mod table;

pub(crate) fn replace_editable_selection_line_break(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    insertion_point_is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let PreparedBreak::Insert(insertion) = prepare_break(
        scope,
        runtime_ptr,
        document,
        host,
        ordered_selection(unsafe { &*runtime_ptr }, document)?,
        InsertionKind::LineBreak,
        &insertion_point_is_editable,
    )?
    else {
        return Some(true);
    };
    insert_line_break_at_range(
        scope,
        runtime_ptr,
        document,
        host,
        insertion,
        &insertion_point_is_editable,
        false,
    )
}

pub(super) enum PreparedBreak<'s> {
    Insert(BreakInsertion<'s>),
    ClearedCells,
}

pub(super) struct BreakInsertion<'s> {
    pub(super) range: v8::Local<'s, v8::Object>,
    pub(super) selection: v8::Local<'s, v8::Object>,
    pub(super) deleted_selection: bool,
    pub(super) typing_styles: Option<EditingInlineStyleOverrides>,
}

#[derive(PartialEq, Eq)]
pub(super) enum InsertionKind {
    LineBreak,
    Paragraph,
    Text,
}

pub(super) fn prepare_break<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [start, end]: [SelectionBoundarySnapshot; 2],
    kind: InsertionKind,
    insertion_point_is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<PreparedBreak<'s>> {
    let runtime = unsafe { &*runtime_ptr };
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let mut typing_styles = None;
    let range = if start == end {
        let point = super::outside_void_element(runtime, host, start, insertion_point_is_editable)?;
        new_editing_range(scope, document, point, point)?
    } else {
        let bounds = [start, end];
        let mut bounds = table::selection_boundaries(runtime, bounds, insertion_point_is_editable)
            .or_else(|| {
                table::spans_partial_table_edges(runtime.dom_host(), bounds).then_some(bounds)
            })?;
        // Grid boundaries move into cells for deletion only. A break cannot
        // be inserted between rows or cells, so keep the original caret.
        if bounds[0].container != start.container && bounds[1].container != end.container {
            let caret = new_editing_range(scope, document, start, start)?;
            table::clear_selected_cells(
                scope,
                runtime_ptr,
                document,
                bounds,
                insertion_point_is_editable,
            )?;
            let point = range::native_range_boundary_handles(scope, caret)?.start;
            if !insertion_point_is_editable(unsafe { &*runtime_ptr }, point.container) {
                return None;
            }
            collapse_editing_selection(scope, selection, point.container, point.offset)?;
            return Some(PreparedBreak::ClearedCells);
        }
        if kind == InsertionKind::Paragraph {
            bounds[1] =
                exclude_line_placeholder(runtime, host, bounds, insertion_point_is_editable);
        }
        typing_styles =
            EditingInlineStyleOverrides::for_replacement(runtime, document, host, bounds, None);
        if kind == InsertionKind::Paragraph
            && super::deletion::plaintext_line_wrapper(runtime, document, host, bounds).is_none()
        {
            // Delete selected wrappers with their contents. Preserve the typing
            // style separately so the new paragraph needs no empty wrappers.
            bounds[0] = expand_rich_replacement_boundary(
                runtime.dom_host(),
                bounds[0],
                host,
                RangeBoundarySide::Start,
                is_replacement_wrapper,
            );
        } else if typing_styles.is_some() {
            // A soft break belongs to the first selected run. Use the same
            // equivalent text boundary as typing to retain its formatting.
            bounds[0] = super::typing_selection_start(
                runtime,
                host,
                bounds[0],
                bounds[1],
                insertion_point_is_editable,
            );
        }
        if kind == InsertionKind::LineBreak
            && let Some(anchor) =
                link::enclosing_link(runtime.dom_host(), host, bounds[0].container)
        {
            // A break at the start of a selected anchor belongs before it.
            // Leave formatting outside the anchor and interior selections alone.
            let dom = runtime.dom_host();
            let parent = dom.parent_node(anchor)?;
            let point = expand_rich_replacement_boundary(
                dom,
                bounds[0],
                parent,
                RangeBoundarySide::Start,
                is_replacement_wrapper,
            );
            if point.container == parent {
                bounds[0] = point;
            }
        }
        delete_before_insertion(
            scope,
            runtime_ptr,
            document,
            host,
            bounds,
            kind,
            insertion_point_is_editable,
        )?
    };
    Some(PreparedBreak::Insert(BreakInsertion {
        range,
        selection,
        deleted_selection: start != end,
        typing_styles,
    }))
}

pub(super) fn delete_before_insertion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [start, end]: [SelectionBoundarySnapshot; 2],
    kind: InsertionKind,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    let blocks = enclosing_sibling_blocks(runtime, host, start.container, end.container);
    // A selection may cross from an inline run into a child paragraph
    // or back out of it. Capture both blocks before the DOM range collapses.
    let nested =
        if kind == InsertionKind::Text && blocks.is_none() && start.container != end.container {
            let dom = runtime.dom_host().dom();
            blocks_to_join(runtime, host, [start, end])
                .filter(|&[left, right]| dom.contains(left, right) || dom.contains(right, left))
        } else {
            None
        };
    let end = expand_rich_replacement_boundary(
        runtime.dom_host(),
        end,
        host,
        RangeBoundarySide::End,
        is_replacement_wrapper,
    );
    let range = new_editing_range(scope, document, start, end)?;
    // The deletion range can collapse outside the starting element when the
    // selection spans siblings. A live start point stays in the retained prefix.
    let point = if kind == InsertionKind::LineBreak {
        link::replacement_caret(runtime.dom_host(), host, start, end)?
    } else {
        start
    };
    let insertion_range = new_editing_range(scope, document, point, point)?;
    table::delete_contents(
        scope,
        runtime_ptr,
        document,
        range,
        [start, end],
        kind == InsertionKind::Text,
        is_editable,
    )?;
    if let Some(blocks) = blocks {
        merge_sibling_blocks(
            scope,
            runtime_ptr,
            document,
            blocks,
            BlockStylePolicy::MoveToContent,
            is_editable,
        )?;
    } else if let Some(blocks) = nested {
        let join = first_line_end(unsafe { &*runtime_ptr }, blocks, is_editable).map_or(
            BlockJoin::All(BlockStylePolicy::KeepOnBlock),
            BlockJoin::FirstLine,
        );
        join_blocks(
            scope,
            runtime_ptr,
            document,
            host,
            blocks,
            join,
            is_editable,
        )?;
    }
    Some(insertion_range)
}

pub(super) fn insert_line_break_at_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    insertion: BreakInsertion<'s>,
    insertion_point_is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    force_element_break: bool,
) -> Option<bool> {
    let BreakInsertion {
        range: insertion_range,
        selection,
        deleted_selection,
        typing_styles,
    } = insertion;
    let start = range::native_range_boundary_handles(scope, insertion_range)?.start;

    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let (container, offset) = fragment_insertion_point(runtime, start.container, start.offset);
    if !insertion_point_is_editable(runtime, container) {
        return None;
    }
    let parent = if is_text(runtime, container) {
        dom.parent_node(container)?
    } else {
        container
    };
    let element = dom.node(parent)?.as_element()?;
    if requires_text_break(element) {
        let style = ComputedStyleRead::new(runtime, parent).rendered_style_facts()?;
        if style.display == ComputedDisplayKind::None || style.hides_contents {
            return Some(deleted_selection);
        }
        // These elements can only contain text. Keep the final blank line
        // reachable with another LF when whitespace preserves newlines.
        let terminal =
            container == parent && dom.child_handles(parent).nth(offset as usize).is_none();
        let pad = terminal && preserves_newlines(runtime, parent);
        let (text, start) = if let Some((text, start)) =
            super::adjacent_text_insertion_point(runtime, container, offset)
        {
            replace_text_span(
                scope,
                runtime_ptr,
                text,
                start..start,
                if pad { &[0x0a, 0x0a] } else { &[0x0a] },
            )?;
            (text, start)
        } else {
            let text = unsafe { &mut *runtime_ptr }
                .create_text_node_for_document(document, if pad { "\n\n" } else { "\n" });
            let parent = node_wrapper_from_handle(scope, parent)?;
            let child = node_wrapper_from_handle(scope, text)?;
            range_insert_node_at_boundary(scope, insertion_range, parent, offset, child)?;
            (text, 0)
        };
        if !insertion_point_is_editable(unsafe { &*runtime_ptr }, text) {
            return None;
        }
        collapse_editing_selection(scope, selection, text, start + 1)?;
        return Some(true);
    }
    if !allows_inline_editing_content(element) {
        return Some(deleted_selection);
    }
    let (container, mut offset) = if !force_element_break
        && super::whitespace::trim_for_line_break(
            scope,
            runtime_ptr,
            host,
            SelectionBoundarySnapshot {
                container: start.container,
                offset: start.offset,
            },
            insertion_point_is_editable,
        ) {
        // Trimming can move the live insertion point to a text node's edge.
        let point = range::native_range_boundary_handles(scope, insertion_range)?.start;
        fragment_insertion_point(unsafe { &*runtime_ptr }, point.container, point.offset)
    } else {
        (container, offset)
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if parent == container
        && let Some(previous) = offset
            .checked_sub(1)
            .and_then(|i| dom.child_handles(parent).nth(i as usize))
        && dom
            .node(previous)
            .is_some_and(|node| node.is_html_element_named("br"))
        && adjacent_line_content(runtime, host, parent, offset, true).is_none()
    {
        // Reuse the existing final break as the caret placeholder.
        offset -= 1;
    }
    let follows_terminal_newline = parent == container
        && adjacent_line_content(runtime, host, parent, offset, false)
            .is_some_and(|text| ends_in_preserved_newline(runtime, text))
        && adjacent_line_content(runtime, host, parent, offset, true).is_none();
    let insert_text_break =
        !force_element_break && !follows_terminal_newline && preserves_newlines(runtime, parent);
    let runtime = unsafe { &mut *runtime_ptr };
    let inserted = if insert_text_break {
        runtime.create_text_node_for_document(document, "\n")
    } else {
        create_break(runtime, document)
    };
    let container = node_wrapper_from_handle(scope, container)?;
    let line_break = node_wrapper_from_handle(scope, inserted)?;
    range_insert_node_at_boundary(scope, insertion_range, container, offset, line_break)?;

    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(inserted)?;
    if !insertion_point_is_editable(runtime, parent) {
        return None;
    }
    let index = dom.child_index(parent, inserted)? as u32;
    if follows_terminal_newline {
        // The existing newline already starts the last line. The new BR
        // holds that line open with the caret immediately before it.
        collapse_editing_selection(scope, selection, parent, index)?;
        return Some(true);
    }
    let offset = index + 1;
    let (caret, offset) = match adjacent_line_content(runtime, host, parent, offset, true) {
        Some(next) if is_text(runtime, next) && insertion_point_is_editable(runtime, next) => {
            super::whitespace::preserve_line_start(
                scope,
                runtime_ptr,
                next,
                InsertionKind::LineBreak,
            )?;
            // Do not move the caret into the unselected remainder of a link.
            let dom = unsafe { &*runtime_ptr }.dom_host();
            if deleted_selection
                && link::enclosing_link(dom, host, next)
                    .is_some_and(|anchor| !dom.dom().contains(anchor, parent))
            {
                (parent, offset)
            } else {
                (next, 0)
            }
        }
        Some(_) => (parent, offset),
        None => {
            // A terminal break needs a following placeholder to make the
            // blank line reachable without adding a second textual newline.
            let padding = create_break(unsafe { &mut *runtime_ptr }, document);
            let container = node_wrapper_from_handle(scope, parent)?;
            let node = node_wrapper_from_handle(scope, padding)?;
            range_insert_node_at_boundary(scope, insertion_range, container, offset, node)?;
            (parent, offset)
        }
    };
    collapse_editing_selection(scope, selection, caret, offset)?;
    // The following text can be outside the run that contains the break.
    // Keep its formatting for typing without changing the unselected suffix.
    if !force_element_break && let Some(styles) = typing_styles {
        styles.restore_at_caret(
            unsafe { &mut *runtime_ptr },
            document,
            SelectionBoundarySnapshot {
                container: caret,
                offset,
            },
        );
    }
    Some(true)
}

pub(super) fn enclosing_sibling_blocks(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: DomHandle,
    end: DomHandle,
) -> Option<(DomHandle, DomHandle, DomHandle)> {
    let dom = runtime.dom_host();
    let block = |node| {
        std::iter::successors(Some(node), |&node| dom.parent_node(node))
            .take_while(|&node| node != host)
            .filter(|&node| dom.node(node).is_some_and(|node| node.is_element()))
            .find(|&node| {
                ComputedStyleRead::new(runtime, node)
                    .rendered_style_facts()
                    .is_some_and(|style| !is_inline_container(style.display))
            })
            .filter(|&node| {
                dom.node(node).is_some_and(|node| {
                    is_paragraph_or_heading(node)
                        || node.as_element().is_some_and(|element| {
                            element.namespace() == XHTML_NS
                                && matches!(element.local_name(), "div" | "li" | "dt" | "dd")
                        })
                })
            })
    };
    let left = block(start)?;
    let right = block(end)?;
    let parent = dom.parent_node(left)?;
    (left != right && dom.parent_node(right) == Some(parent)).then_some((left, right, parent))
}

pub(super) fn merge_sibling_blocks(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    (left, right, parent): (DomHandle, DomHandle, DomHandle),
    policy: BlockStylePolicy,
    insertion_point_is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let adjacent = |runtime: &PageScriptHost| {
        let dom = runtime.dom_host();
        dom.parent_node(left) == Some(parent)
            && dom.next_sibling(left) == Some(right)
            && insertion_point_is_editable(runtime, left)
            && insertion_point_is_editable(runtime, right)
    };
    let runtime = unsafe { &*runtime_ptr };
    if !adjacent(runtime) {
        return Some(());
    }
    preserve_sibling_block_formatting(
        scope,
        runtime_ptr,
        document,
        left,
        right,
        policy,
        insertion_point_is_editable,
    )?;
    let runtime = unsafe { &*runtime_ptr };
    if !adjacent(runtime) {
        return None;
    }
    let mut tail = runtime.dom_host().child_handles(right).collect::<Vec<_>>();
    if policy == BlockStylePolicy::KeepOnBlock {
        crate::custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            preserve_joined_white_space(
                scope,
                runtime_ptr,
                document,
                [left, right],
                &mut tail,
                insertion_point_is_editable,
            )
        })?;
    }
    for child in tail {
        let runtime = unsafe { &mut *runtime_ptr };
        // A callback can move either block or an as-yet unmoved child.
        if !adjacent(runtime) || runtime.dom_host().parent_node(child) != Some(right) {
            return None;
        }
        runtime
            .append_child(scope, runtime_ptr, left, child)
            .then_some(())?;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if adjacent(runtime) && runtime.dom_host().first_child(right).is_none() {
        runtime
            .remove_child(scope, runtime_ptr, parent, right)
            .then_some(())?;
    }
    Some(())
}

pub(super) fn white_space(
    runtime: &PageScriptHost,
    element: DomHandle,
) -> ComputedWhiteSpaceCollapseKind {
    ComputedStyleRead::new(runtime, element)
        .rendered_style_facts()
        .map_or(ComputedWhiteSpaceCollapseKind::Collapse, |style| {
            style.white_space_collapse
        })
}

pub(super) fn preserves_newlines(runtime: &PageScriptHost, parent: DomHandle) -> bool {
    matches!(
        white_space(runtime, parent),
        ComputedWhiteSpaceCollapseKind::Preserve
            | ComputedWhiteSpaceCollapseKind::PreserveBreaks
            | ComputedWhiteSpaceCollapseKind::BreakSpaces
    )
}

pub(super) fn ends_in_preserved_newline(runtime: &PageScriptHost, node: DomHandle) -> bool {
    let dom = runtime.dom_host();
    if !is_text(runtime, node) {
        return false;
    }
    dom.node(node)
        .and_then(|node| node.character_data_value())
        .zip(dom.parent_node(node))
        .is_some_and(|(data, parent)| {
            let collapse = white_space(runtime, parent);
            data.utf16_units()
                .iter()
                .rev()
                .find(|&&unit| !collapses_white_space(collapse, unit))
                .is_some_and(|&unit| matches!(unit, 0x0a | 0x0d))
        })
}

pub(super) fn collapsed_prefix(
    runtime: &PageScriptHost,
    parent: DomHandle,
    units: &[u16],
) -> usize {
    collapsible_space_count(runtime, parent, units.iter().copied())
}

pub(super) fn collapsed_suffix(
    runtime: &PageScriptHost,
    parent: DomHandle,
    units: &[u16],
) -> usize {
    collapsible_space_count(runtime, parent, units.iter().rev().copied())
}

fn collapsible_space_count(
    runtime: &PageScriptHost,
    parent: DomHandle,
    units: impl Iterator<Item = u16>,
) -> usize {
    let collapses = white_space(runtime, parent);
    units
        .take_while(|&unit| collapses_white_space(collapses, unit))
        .count()
}

pub(super) fn collapses_white_space(collapse: ComputedWhiteSpaceCollapseKind, unit: u16) -> bool {
    match collapse {
        ComputedWhiteSpaceCollapseKind::Collapse | ComputedWhiteSpaceCollapseKind::Other => {
            is_collapsible_space(unit)
        }
        ComputedWhiteSpaceCollapseKind::PreserveBreaks => matches!(unit, 0x09 | 0x0c | 0x20),
        ComputedWhiteSpaceCollapseKind::Preserve | ComputedWhiteSpaceCollapseKind::BreakSpaces => {
            false
        }
    }
}

fn adjacent_line_content(
    runtime: &PageScriptHost,
    host: DomHandle,
    container: DomHandle,
    offset: u32,
    forward: bool,
) -> Option<DomHandle> {
    let next = super::adjacent_child(
        runtime.dom_host(),
        SelectionBoundarySnapshot { container, offset },
        forward,
    );
    scan_line(runtime, Some(host), container, next, forward)
}

// An editing operation stops at noneditable content. When checking the
// surrounding line of a host, that same content may keep the line open.
fn scan_line(
    runtime: &PageScriptHost,
    editing_host: Option<DomHandle>,
    mut container: DomHandle,
    mut next: Option<DomHandle>,
    forward: bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let sibling = |node| {
        if forward {
            dom.next_sibling(node)
        } else {
            dom.node(node)?.prev_sibling()
        }
    };
    loop {
        let Some(handle) = next else {
            if Some(container) == editing_host {
                return None;
            }
            let display = ComputedStyleRead::new(runtime, container)
                .rendered_style_facts()?
                .display;
            if !is_inline_container(display)
                || (editing_host.is_none() && display == ComputedDisplayKind::InlineAtomic)
            {
                return None;
            }
            next = sibling(container);
            container = dom.parent_node(container)?;
            continue;
        };
        let node = dom.node(handle)?;
        if let Some(element) = node.as_element() {
            let style = ComputedStyleRead::new(runtime, handle).rendered_style_facts()?;
            if style.display != ComputedDisplayKind::None && !style.hides_contents {
                if editing_host.is_some()
                    && element.content_editable_state() == ContentEditableState::False
                {
                    return None;
                }
                match style.display {
                    ComputedDisplayKind::InlineAtomic | ComputedDisplayKind::InlineTable => {
                        return Some(handle);
                    }
                    ComputedDisplayKind::Inline | ComputedDisplayKind::Contents => {
                        if element.is_html_element("br")
                            || is_replaced_element(element)
                            || element.is_svg_element("svg")
                        {
                            return Some(handle);
                        }
                        container = handle;
                        next = if forward {
                            dom.first_child(handle)
                        } else {
                            dom.child_handles_reversed(handle).next()
                        };
                        continue;
                    }
                    _ => return None,
                }
            }
        } else if matches!(node.node_type(), NodeType::Text | NodeType::CDataSection) {
            let data = node.character_data_value()?;
            let units = data.utf16_units();
            let collapsed = if forward {
                collapsed_prefix(runtime, container, &units)
            } else {
                collapsed_suffix(runtime, container, &units)
            };
            if collapsed < units.len() {
                return Some(handle);
            }
        }
        next = sibling(handle);
    }
}

fn follows_line_boundary(runtime: &PageScriptHost, previous: Option<DomHandle>) -> bool {
    previous.is_none_or(|node| {
        runtime.dom_host().is_html_element_named(node, "br")
            || ends_in_preserved_newline(runtime, node)
    })
}

pub(super) fn starts_line(runtime: &PageScriptHost, block: DomHandle, node: DomHandle) -> bool {
    let Some(before) = super::boundary_of_node(runtime.dom_host(), node, false) else {
        return false;
    };
    let previous = adjacent_line_content(runtime, block, before.container, before.offset, false);
    follows_line_boundary(runtime, previous)
}

pub(super) fn inline_host_needs_break(runtime: &PageScriptHost, host: DomHandle) -> bool {
    let dom = runtime.dom_host();
    let Some(parent) = dom.parent_node(host) else {
        return false;
    };
    if dom.first_child(host).is_some()
        || !dom.element(host).is_some_and(allows_inline_editing_content)
    {
        return false;
    }
    let style = ComputedStyleRead::new(runtime, host);
    if !style
        .rendered_style_facts()
        .is_some_and(|facts| facts.display == ComputedDisplayKind::Inline && !facts.hides_contents)
    {
        return false;
    }
    // Adding a child would also turn off an author's :empty placeholder.
    use style::selector_parser::PseudoElement;
    if [PseudoElement::Before, PseudoElement::After]
        .iter()
        .any(|pseudo| {
            style.pseudo_computed_values(pseudo).is_some_and(|values| {
                !values.clone_display().is_none() && !values.ineffective_content_property()
            })
        })
    {
        return false;
    }

    // A preceding BR starts a line. A following BR already holds it open.
    let previous = scan_line(runtime, None, parent, dom.previous_sibling(host), false);
    follows_line_boundary(runtime, previous)
        && scan_line(runtime, None, parent, dom.next_sibling(host), true).is_none()
}

// A preserved newline can hold open the last empty line of a text node.
// Include only its UTF-16 units in the edit so ranges in the prefix survive.
pub(super) fn padding_newline(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
) -> Option<[SelectionBoundarySnapshot; 2]> {
    let dom = runtime.dom_host();
    let (container, offset) = if is_text(runtime, point.container) {
        (point.container, point.offset)
    } else {
        (super::adjacent_child(dom, point, true)?, 0)
    };
    if !is_text(runtime, container) {
        return None;
    }
    let data = dom.node(container)?.character_data_value()?;
    if !data.as_str_lossy().ends_with(['\n', '\r']) {
        return None;
    }
    let units = data.utf16_units();
    let (before, after) = units.split_at_checked(offset as usize)?;
    if !matches!(after, [0x0a | 0x0d] | [0x0d, 0x0a])
        || !preserves_newlines(runtime, dom.parent_node(container)?)
    {
        return None;
    }
    let block = super::deletion::editing_block(runtime, host, container);
    let empty_line = match before.last() {
        None => starts_line(runtime, block, container),
        Some(0x0d) => after[0] != 0x0a,
        Some(unit) => *unit == 0x0a,
    };
    if !empty_line {
        return None;
    }
    after_typing_break(runtime, block, container)?;
    Some([offset, units.len() as u32].map(|offset| SelectionBoundarySnapshot { container, offset }))
}

pub(super) enum AfterTypingBreak {
    End,
    Block(DomHandle),
}

// Empty inline wrappers can follow a BR without creating a line of their own.
// Find the end of the current block or the next block while that line is empty.
pub(super) fn after_typing_break(
    runtime: &PageScriptHost,
    block: DomHandle,
    line_break: DomHandle,
) -> Option<AfterTypingBreak> {
    let dom = runtime.dom_host();
    if !is_text(runtime, line_break)
        && ComputedStyleRead::new(runtime, line_break)
            .rendered_style_facts()?
            .display
            != ComputedDisplayKind::Inline
    {
        return None;
    }
    let mut container = dom.parent_node(line_break)?;
    let mut next = dom.next_sibling(line_break);
    loop {
        let Some(handle) = next else {
            if container == block {
                return Some(AfterTypingBreak::End);
            }
            let style = ComputedStyleRead::new(runtime, container);
            let display = style.rendered_style_facts()?.display;
            if !is_inline_formatting(dom.node(container)?)
                || !inline_has_no_box_content(style, display)
            {
                return None;
            }
            next = dom.next_sibling(container);
            container = dom.parent_node(container)?;
            continue;
        };
        let node = dom.node(handle)?;
        if let Some(element) = node.as_element() {
            let style = ComputedStyleRead::new(runtime, handle);
            let facts = style.rendered_style_facts()?;
            if facts.display != ComputedDisplayKind::None {
                if is_editing_block_display(facts.display) {
                    let values = style.computed_values()?;
                    return (facts.visibility_visible
                        && !facts.hides_contents
                        && allows_inline_editing_content(element)
                        && values.clone_float() == Float::None
                        && !matches!(
                            values.clone_position(),
                            Position::Absolute | Position::Fixed
                        ))
                    .then_some(AfterTypingBreak::Block(handle));
                }
                if !is_inline_formatting(node) || !inline_has_no_box_content(style, facts.display) {
                    return None;
                }
                container = handle;
                next = dom.first_child(handle);
                continue;
            }
        } else if node.node_type() != NodeType::Comment && !node.character_data_value()?.is_empty()
        {
            return None;
        }
        next = dom.next_sibling(handle);
    }
}

pub(super) fn inline_has_no_box_content(
    style: ComputedStyleRead<'_>,
    display: ComputedDisplayKind,
) -> bool {
    if !matches!(
        display,
        ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
    ) {
        return false;
    }
    let Some((values, before, after)) = style.into_element_computed_values() else {
        return false;
    };
    if [before, after]
        .into_iter()
        .flatten()
        .any(|values| !values.clone_display().is_none() && values.clone_content().is_items())
    {
        return false;
    }
    if display == ComputedDisplayKind::Contents {
        return true;
    }
    let padding = values.get_padding();
    let margin = values.get_margin();
    let border = values.get_border();
    !values.clone_content().is_items()
        && [
            &padding.padding_top,
            &padding.padding_right,
            &padding.padding_bottom,
            &padding.padding_left,
        ]
        .into_iter()
        .all(|padding| padding.0.is_zero())
        && [
            &margin.margin_top,
            &margin.margin_right,
            &margin.margin_bottom,
            &margin.margin_left,
        ]
        .into_iter()
        .all(|margin| margin.is_zero() || margin.is_auto())
        && [
            (&border.border_top_width, border.border_top_style),
            (&border.border_right_width, border.border_right_style),
            (&border.border_bottom_width, border.border_bottom_style),
            (&border.border_left_width, border.border_left_style),
        ]
        .into_iter()
        .all(|(width, style)| width.0 == Default::default() || style.none_or_hidden())
}

pub(super) fn is_inline_container(display: ComputedDisplayKind) -> bool {
    matches!(
        display,
        ComputedDisplayKind::Inline
            | ComputedDisplayKind::InlineAtomic
            | ComputedDisplayKind::Contents
    )
}

pub(super) fn requires_text_break(element: &Element) -> bool {
    element.namespace() == XHTML_NS && matches!(element.local_name(), "title" | "style" | "script")
}

pub(super) fn allows_inline_editing_content(element: &Element) -> bool {
    element.namespace() == XHTML_NS
        && !requires_text_break(element)
        && !matches!(
            element.local_name(),
            "area"
                | "base"
                | "br"
                | "col"
                | "colgroup"
                | "dl"
                | "embed"
                | "head"
                | "hr"
                | "html"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "ol"
                | "optgroup"
                | "option"
                | "param"
                | "select"
                | "source"
                | "table"
                | "tbody"
                | "template"
                | "textarea"
                | "tfoot"
                | "thead"
                | "tr"
                | "track"
                | "ul"
                | "wbr"
        )
}

pub(super) fn create_break(runtime: &mut PageScriptHost, document: DomHandle) -> DomHandle {
    runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            document,
            "br".to_owned(),
            XHTML_NS.to_owned(),
            None,
        )
}
