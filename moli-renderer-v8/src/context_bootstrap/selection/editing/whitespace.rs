use super::super::editing_caret::{is_collapsible_space, is_replaced_element};
use super::deletion::{is_editing_block_display, is_rendered_block};
use super::line_break::{InsertionKind, collapses_white_space, white_space};
use super::{
    adjacent_child, boundary_of_node, editing_boundary_length, is_text,
    live_ranges_character_data_edit, new_editing_range, range,
};
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::dom::native::{Node, NodeType};
use crate::native_bridge::element::{ComputedStyleRead, TextEditInputType};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::{
    ComputedDisplayKind, ComputedTextWrapModeKind, ComputedWhiteSpaceCollapseKind,
};

const SPACE: u16 = 0x20;
const NBSP: u16 = 0xa0;

pub(super) fn is_collapsed_whitespace(
    runtime: &PageScriptHost,
    parent: DomHandle,
    node: &Node,
) -> bool {
    if !matches!(node.node_type(), NodeType::Text | NodeType::CDataSection) {
        return false;
    }
    let Some(text) = node.character_data_value().and_then(|text| text.as_str()) else {
        return false;
    };
    let collapse = white_space(runtime, parent);
    text.encode_utf16()
        .all(|unit| collapses_white_space(collapse, unit))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preparation {
    // Insertion and deletion rebalance only the affected text after the
    // edit. Beforehand, remove just the spaces that already collapse.
    Trim,
    ForwardDelete,
    // Normalize collapsed tabs and segment breaks at a void element.
    BeforeVoid { trailing_marker: bool },
    // At a visible BR the preceding word separator can stay on the
    // joined line. The leading indentation on the next line still collapses.
    JoinAtBreak,
    Normalize,
}

// Preview the same removals as prepare_boundaries without touching the
// DOM or the live selection. A canceled beforeinput must leave both intact.
pub(super) fn range_including_trimmed_spaces(
    runtime: &PageScriptHost,
    host: DomHandle,
    [mut start, mut end]: [Boundary; 2],
    caret_input: Option<TextEditInputType>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> [Boundary; 2] {
    let dom = runtime.dom_host();
    let preparation = if caret_input.is_some()
        && super::deletion::joins_at_inline_break(runtime, [start, end], is_editable)
    {
        Preparation::JoinAtBreak
    } else if matches!(caret_input, Some(TextEditInputType::DeleteContentForward)) {
        Preparation::ForwardDelete
    } else {
        Preparation::Trim
    };
    if let Some(input) = caret_input
        && preparation != Preparation::JoinAtBreak
    {
        // Across paragraphs a padding break can face text that loses
        // invisible spaces. Keep other object boundaries unchanged.
        let text_or_padding = |node| {
            is_text(runtime, node)
                || (start.container != end.container
                    && super::lone_editor_break_with(dom, node, super::is_inline_formatting)
                        .is_some())
        };
        // Backspace over a block rule also removes the collapsed spaces
        // on its two line edges. Forward Delete reports just the rule.
        let backspace_rule = matches!(input, TextEditInputType::DeleteContentBackward)
            && start.container == end.container
            && start.offset.checked_add(1) == Some(end.offset)
            && !is_text(runtime, start.container)
            && adjacent_child(dom, start, true).is_some_and(|node| {
                dom.is_html_element_named(node, "hr") && is_rendered_block(runtime, node)
            });
        if !backspace_rule && (!text_or_padding(start.container) || !text_or_padding(end.container))
        {
            return [start, end];
        }
        // Keep the boundary before the preserved spaces of preformatted text.
        if start.container != end.container
            && is_text(runtime, end.container)
            && dom
                .parent_node(end.container)
                .is_some_and(|parent| !collapses_white_space(white_space(runtime, parent), SPACE))
        {
            return [start, end];
        }
    }
    for edits in [
        edits_at(runtime, host, start, preparation, is_editable),
        edits_at_end(runtime, host, [start, end], preparation, is_editable),
    ] {
        for edit in edits {
            let removed = |offset: usize| Boundary {
                container: edit.original.node,
                offset: (edit.original.start + offset) as u32,
            };
            if let Some(first) = edit.replacement.iter().position(Option::is_none) {
                let from = removed(first);
                if super::boundary_order(dom, from, start).is_some_and(|order| order.is_lt()) {
                    start = from;
                }
            }
            if let Some(last) = edit.replacement.iter().rposition(Option::is_none) {
                let to = removed(last + 1);
                if super::boundary_order(dom, end, to).is_some_and(|order| order.is_lt()) {
                    end = to;
                }
            }
        }
    }
    [start, end]
}

pub(super) fn prepare_boundaries(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    preparation: Preparation,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<([Boundary; 2], bool)> {
    let runtime = unsafe { &*runtime_ptr };
    let start_edits = edits_at(runtime, host, start, preparation, is_editable);
    let mut end_edits = edits_at_end(runtime, host, [start, end], preparation, is_editable);
    if start_edits.is_empty() && end_edits.is_empty() {
        return Some(([start, end], false));
    }

    let tracked = new_editing_range(scope, document, start, end)?;
    let boundaries = |points: range::RangeBoundaryHandles| {
        [points.start, points.end].map(|point| Boundary {
            container: point.container,
            offset: point.offset,
        })
    };
    let mut changed = apply_edits(scope, runtime_ptr, start_edits, is_editable);
    if changed && start != end {
        let bounds = boundaries(range::native_range_boundary_handles(scope, tracked)?);
        end_edits = edits_at_end(
            unsafe { &*runtime_ptr },
            host,
            bounds,
            preparation,
            is_editable,
        );
    }
    changed |= apply_edits(scope, runtime_ptr, end_edits, is_editable);
    let points = range::native_range_boundary_handles(scope, tracked)?;
    Some((boundaries(points), changed))
}

pub(super) fn preserve_at_caret(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    joined_blocks: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    if joined_blocks {
        let edits = joined_space_edits(runtime, host, caret, is_editable);
        apply_edits(scope, runtime_ptr, edits, is_editable);
    } else if let Some(point) = deletion_space_boundary(runtime, host, caret, is_editable) {
        preserve_edited_text(scope, runtime_ptr, point, &[], is_editable);
    }
}

// A block join brings the spaces from both paragraphs onto the same line.
// Rebalance adjacent Text siblings as a single run without coalescing them.
// An inline wrapper still separates the runs on either side of the join.
fn joined_space_edits(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Vec<SpaceEdit> {
    let Some(SpaceRun {
        spans,
        at_start,
        at_end,
        ..
    }) = spaces_around(runtime, host, caret, is_editable, is_editing_space)
    else {
        return Vec::new();
    };
    let dom = runtime.dom_host();
    let mut spaces = Vec::new();
    for run in spans.chunk_by(|a, b| a.node == b.node || dom.next_sibling(a.node) == Some(b.node)) {
        let first = &run[0];
        let last = &run[run.len() - 1];
        let start = at_start
            || (first.start == 0
                && !dom
                    .previous_sibling(first.node)
                    .is_some_and(|node| is_text(runtime, node)));
        let end = at_end
            || (!dom
                .next_sibling(last.node)
                .is_some_and(|node| is_text(runtime, node))
                && dom.node(last.node).is_some_and(|node| {
                    last.start + last.units.len() == editing_boundary_length(dom, node, last.node)
                }));
        let offset = spaces.len();
        spaces.extend(run.iter().flat_map(|span| span.units.iter().copied()));
        rebalance_spaces(&mut spaces[offset..], start, end);
    }
    space_edits(spans, spaces.into_iter().map(Some))
}

// Rebalance the text that follows the deletion, including any preceding
// spaces in that same node. At the end of the line the trailing spaces in
// the preceding text need protection instead.
fn deletion_space_boundary(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let in_text = is_text(runtime, caret.container);
    if in_text
        && caret.offset > 0
        && (caret.offset as usize)
            < editing_boundary_length(dom, dom.node(caret.container)?, caret.container)
    {
        return Some(caret);
    }
    let mut spans = Vec::new();
    let at_end = scan_spaces(
        runtime,
        host,
        caret,
        true,
        is_editable,
        is_editing_space,
        &mut spans,
    )?;
    if let Some(next) = spans.first() {
        return Some(Boundary {
            container: next.node,
            offset: 0,
        });
    }
    if !at_end && (!in_text || caret.offset > 0) {
        return None;
    }
    if in_text && caret.offset > 0 {
        return Some(caret);
    }
    scan_spaces(
        runtime,
        host,
        caret,
        false,
        is_editable,
        is_editing_space,
        &mut spans,
    )?;
    let previous = spans.first()?;
    if !at_end {
        // Removing the first space outside a formatting run can expose its
        // trailing space. Protect it if the following text is later removed,
        // without rewriting an unstyled sibling's spaces.
        if previous.units.last() != Some(&SPACE) {
            return None;
        }
        super::inline_style::EditingInlineStyleOverrides::for_inline_context(
            runtime,
            host,
            previous.node,
            dom.parent_node(caret.container)?,
        )?;
    }
    Some(Boundary {
        container: previous.node,
        offset: (previous.start + previous.units.len()) as u32,
    })
}

// Rebalance the runs touching the edit inside this Text node. At either
// edge an ordinary space could disappear if a sibling is moved or removed.
// Leave neighboring nodes alone, even when they share the same inline run.
pub(super) fn preserve_edited_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    caret: Boundary,
    inserted: &[u16],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    let node = caret.container;
    let end = caret.offset as usize;
    let Some(start) = end.checked_sub(inserted.len()) else {
        return;
    };
    let Some(mut text) = runtime.character_data_utf16_units(node) else {
        return;
    };
    if text.get(start..end) != Some(inserted) || !is_editable(runtime, node) {
        return;
    }
    let is_space = |unit: &u16| matches!(*unit, SPACE | NBSP);
    let from = start
        - text[..start]
            .iter()
            .rev()
            .take_while(|u| is_space(u))
            .count();
    let to = end + text[end..].iter().take_while(|u| is_space(u)).count();
    if from == start && to == end && !inserted.iter().any(is_space) {
        return;
    }
    let Some(parent) = runtime.dom_host().parent_node(node) else {
        return;
    };
    let style = ComputedStyleRead::new(runtime, parent).rendered_style_facts();
    let collapse = style.map_or(ComputedWhiteSpaceCollapseKind::Collapse, |s| {
        s.white_space_collapse
    });
    if !collapses_white_space(collapse, SPACE) {
        return;
    }
    let wraps = style.is_none_or(|s| s.text_wrap_mode != ComputedTextWrapModeKind::NoWrap);
    let is_break = |unit| matches!(unit, 0x0a | 0x0d) && !collapses_white_space(collapse, unit);
    let mut changed = false;
    let mut index = from;
    while index < to {
        if !is_space(&text[index]) {
            index += 1;
            continue;
        }
        let limit = index + text[index..to].iter().take_while(|u| is_space(u)).count();
        let at_start = index == 0 || is_break(text[index - 1]);
        let at_end = limit == text.len() || is_break(text[limit]);
        let run = &mut text[index..limit];
        if !wraps || (index > start && limit < end) {
            // Keep the usual space pattern within the input and where
            // wrapping is disabled. Only rebalance at a soft-wrap boundary.
            let spaces = canonical_spaces(run.len(), at_start, at_end);
            if run != spaces {
                run.copy_from_slice(&spaces);
                changed = true;
            }
        } else {
            changed |= rebalance_spaces(run, at_start, at_end);
        }
        index = limit;
    }
    if changed {
        // Only same-length substitutions, so live Range offsets stay put.
        unsafe { &mut *runtime_ptr }.set_character_data_utf16_units_for_edit(
            scope,
            runtime_ptr,
            node,
            &text,
        );
    }
}

fn rebalance_spaces(run: &mut [u16], at_start: bool, at_end: bool) -> bool {
    let count = run.len();
    let mut changed = false;
    for (index, unit) in run.iter_mut().enumerate() {
        let non_breaking =
            (index.is_multiple_of(2) && (count > 1 || at_start)) || (at_end && index + 1 == count);
        let space = if non_breaking { NBSP } else { SPACE };
        changed |= *unit != space;
        *unit = space;
    }
    changed
}

struct SpaceSpan {
    node: DomHandle,
    start: usize,
    units: Vec<u16>,
}

struct SpaceEdit {
    original: SpaceSpan,
    replacement: Vec<Option<u16>>,
}

// Only the text following the new break starts a new line. Preserve a
// collapsed prefix as one space and let the rest of the run wrap again.
pub(super) fn preserve_line_start(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    node: DomHandle,
    kind: InsertionKind,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let mut text = runtime.character_data_utf16_units(node)?;
    if !text
        .first()
        .is_some_and(|&unit| unit == NBSP || is_collapsible_space(unit))
    {
        return Some(());
    }
    let collapse = white_space(runtime, runtime.dom_host().parent_node(node)?);
    if !collapses_white_space(collapse, SPACE) {
        return Some(());
    }
    let prefix = text
        .iter()
        .take_while(|&&unit| collapses_white_space(collapse, unit))
        .count();
    // Splitting a paragraph leaves an existing NBSP run intact. Only
    // preserve a word separator that would collapse against the new edge.
    if kind == InsertionKind::Paragraph && (prefix == 0 || prefix == text.len()) {
        return Some(());
    }
    if prefix != 0 {
        text[0] = NBSP;
        text.drain(1..prefix);
    }
    // At a paragraph split, stop at the next collapsible space. Changing
    // the NBSP before it into another space would collapse the pair.
    let end = text
        .iter()
        .take_while(|&&unit| unit == NBSP || (kind == InsertionKind::LineBreak && unit == SPACE))
        .count();
    let terminal = text.get(end).is_none_or(|&unit| {
        if kind == InsertionKind::Paragraph {
            is_collapsible_space(unit)
        } else {
            matches!(unit, 0x0a | 0x0d) && !collapses_white_space(collapse, unit)
        }
    });
    if rebalance_spaces(&mut text[..end], true, terminal) || prefix != 0 {
        unsafe { &mut *runtime_ptr }.set_character_data_utf16_units_for_edit(
            scope,
            runtime_ptr,
            node,
            &text,
        );
        // Substitutions preserve live offsets. Only the excess collapsed
        // spaces after the first character were removed.
        if prefix > 1 {
            live_ranges_character_data_edit(scope, node, 1, (prefix - 1) as u32, 0);
        }
    }
    Some(())
}

// Trim spaces that were already invisible before inserting a break.
// Stop at NBSP and preserve spaces between words.
pub(super) fn trim_for_line_break(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let Some(SpaceRun {
        spans,
        at_start,
        at_end,
        ..
    }) = spaces_around(
        unsafe { &*runtime_ptr },
        host,
        point,
        is_editable,
        collapses_white_space,
    )
    else {
        return false;
    };
    if !at_start && !at_end {
        return false;
    }
    // The scans can meet in the same text node. Remove that run in one
    // character-data edit so observers never see an intermediate value.
    let mut changed = false;
    for run in spans.chunk_by(|a, b| a.node == b.node) {
        let first = &run[0];
        if !is_editable(unsafe { &*runtime_ptr }, first.node) {
            continue;
        }
        let length = run.iter().map(|span| span.units.len()).sum::<usize>();
        let offsets = first.start as u32..(first.start + length) as u32;
        changed |= super::replace_text_span(scope, runtime_ptr, first.node, offsets, &[]).is_some();
    }
    changed
}

struct SpaceRun {
    spans: Vec<SpaceSpan>,
    // Index of the first span following the insertion point.
    split: usize,
    at_start: bool,
    at_end: bool,
}

fn spaces_around(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    is_space: impl Fn(ComputedWhiteSpaceCollapseKind, u16) -> bool + Copy,
) -> Option<SpaceRun> {
    if !is_editable(runtime, point.container) {
        return None;
    }
    let mut spans = Vec::new();
    let scan = |forward, spans: &mut Vec<_>| {
        scan_spaces(runtime, host, point, forward, is_editable, is_space, spans)
    };
    let at_start = scan(false, &mut spans)?;
    let split = spans.len();
    spans.reverse();
    let at_end = scan(true, &mut spans)?;
    Some(SpaceRun {
        spans,
        split,
        at_start,
        at_end,
    })
}

fn is_editing_space(collapse: ComputedWhiteSpaceCollapseKind, unit: u16) -> bool {
    matches!(unit, SPACE | NBSP) && collapses_white_space(collapse, SPACE)
}

// Image and HTML insertion both split the surrounding run. Drop spaces
// that were already invisible before the image made them visible. The live
// insertion range tracks any removals, including ones across inline nodes.
pub(super) fn prepare_for_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    range: v8::Local<'s, v8::Object>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let start = range::native_range_boundary_handles(scope, range)?.start;
    let point = Boundary {
        container: start.container,
        offset: start.offset,
    };
    let Some(SpaceRun {
        spans,
        split,
        at_start,
        at_end,
    }) = spaces_around(runtime, host, point, is_editable, is_editing_space)
    else {
        return Some(());
    };
    if spans.is_empty() {
        return Some(());
    }
    let mut units = visible_spaces(&spans, at_start, at_end);
    let offset = spans[..split]
        .iter()
        .map(|span| span.units.len())
        .sum::<usize>();
    let (left, right) = units.split_at_mut(offset);
    // Protect the space next to the image on each side. Only the text
    // ending at the image needs its wrap opportunities restored.
    if let Some(previous) = spans[..split].last() {
        let run = &mut left[offset - previous.units.len()..];
        let mut spaces = run.iter().flatten().copied().collect::<Vec<_>>();
        rebalance_spaces(&mut spaces, previous.start == 0, true);
        for (unit, space) in run.iter_mut().flatten().zip(spaces) {
            *unit = space;
        }
    }
    if let Some(first) = right.iter_mut().flatten().next() {
        *first = NBSP;
    }
    let edits = space_edits(spans, units.into_iter());
    apply_edits(scope, runtime_ptr, edits, is_editable);
    Some(())
}

fn visible_spaces(spans: &[SpaceSpan], at_start: bool, at_end: bool) -> Vec<Option<u16>> {
    let mut units = spans
        .iter()
        .flat_map(|span| &span.units)
        .map(|&unit| Some(if unit == NBSP { NBSP } else { SPACE }))
        .collect::<Vec<_>>();

    let mut collapse_next = at_start;
    for unit in &mut units {
        if *unit == Some(SPACE) {
            if collapse_next {
                *unit = None;
            }
            collapse_next = true;
        } else {
            collapse_next = false;
        }
    }
    if at_end
        && let Some(last) = units.iter_mut().rev().find(|unit| unit.is_some())
        && *last == Some(SPACE)
    {
        *last = None;
    }

    units
}

fn edits_at_end(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    preparation: Preparation,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Vec<SpaceEdit> {
    if start == end {
        return Vec::new();
    }
    // Deleting the first character can expose a collapsed segment break.
    // Trim its entire run, including spaces in adjacent inline nodes, without
    // deleting the wrappers between them. Plain spaces still get rebalanced.
    if preparation == Preparation::ForwardDelete
        && start.container == end.container
        && is_text(runtime, start.container)
        && is_editable(runtime, start.container)
    {
        let scan = |point, forward, spans: &mut Vec<_>| {
            scan_spaces(
                runtime,
                host,
                point,
                forward,
                is_editable,
                collapses_white_space,
                spans,
            )
        };
        let mut spans = Vec::new();
        if scan(end, true, &mut spans).is_some()
            && spans
                .iter()
                .flat_map(|span| &span.units)
                .any(|unit| matches!(unit, 0x0a | 0x0d))
            && scan(start, false, &mut Vec::new()) == Some(true)
        {
            return space_edits(spans, std::iter::repeat(None));
        }
    }
    edits_at(runtime, host, end, preparation, is_editable)
}

fn edits_at(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    preparation: Preparation,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Vec<SpaceEdit> {
    let accepts = |collapse, unit| {
        is_editing_space(collapse, unit)
            || (matches!(preparation, Preparation::BeforeVoid { .. })
                && collapses_white_space(collapse, unit))
    };
    let Some(SpaceRun {
        mut spans,
        split,
        at_start,
        mut at_end,
    }) = spaces_around(runtime, host, point, is_editable, accepts)
    else {
        return Vec::new();
    };
    if let Preparation::BeforeVoid {
        trailing_marker: true,
    } = preparation
    {
        // A trailing marker does not keep spaces visible. The caret can
        // precede other empty wrappers. Leave their whitespace untouched.
        spans.truncate(split);
        at_end = true;
    }
    let mut units = visible_spaces(
        &spans,
        at_start,
        at_end && preparation != Preparation::JoinAtBreak,
    );
    if preparation == Preparation::Normalize {
        let spaces = canonical_spaces(units.iter().flatten().count(), at_start, at_end);
        let crosses_nodes = spans
            .first()
            .zip(spans.last())
            .is_some_and(|(first, last)| first.node != last.node);
        // An NBSP in another text node can belong to a distinct inline
        // style or to the beginning of a block that just moved.
        for (unit, space) in units.iter_mut().flatten().zip(spaces) {
            if !crosses_nodes || *unit != NBSP {
                *unit = space;
            }
        }
    }
    space_edits(spans, units.into_iter())
}

fn space_edits(
    spans: Vec<SpaceSpan>,
    mut units: impl Iterator<Item = Option<u16>>,
) -> Vec<SpaceEdit> {
    let mut edits = Vec::new();
    for original in spans {
        let replacement = units
            .by_ref()
            .take(original.units.len())
            .collect::<Vec<_>>();
        if !replacement
            .iter()
            .copied()
            .eq(original.units.iter().copied().map(Some))
        {
            edits.push(SpaceEdit {
                original,
                replacement,
            });
        }
    }
    edits
}

// Follow one inline run in tree order. The return value identifies a line
// boundary, where an ordinary space would disappear after collapsing.
fn scan_spaces(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut point: Boundary,
    forward: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    accepts: impl Fn(ComputedWhiteSpaceCollapseKind, u16) -> bool,
    spans: &mut Vec<SpaceSpan>,
) -> Option<bool> {
    let dom = runtime.dom_host();
    loop {
        let node = dom.node(point.container)?;
        if is_text(runtime, point.container) {
            let units = node.character_data_value()?.utf16_units();
            let offset = point.offset as usize;
            let nearest = if forward {
                units.get(offset)
            } else {
                offset.checked_sub(1).and_then(|index| units.get(index))
            };
            if nearest.is_some_and(|&unit| unit != NBSP && !is_collapsible_space(unit)) {
                return Some(false);
            }
            let collapse = white_space(runtime, node.parent_node_id()?);
            let is_space = |unit| accepts(collapse, unit);
            let (start, end) = if forward {
                let count = units
                    .get(offset..)?
                    .iter()
                    .take_while(|&&unit| is_space(unit))
                    .count();
                (offset, offset + count)
            } else {
                let count = units
                    .get(..offset)?
                    .iter()
                    .rev()
                    .take_while(|&&unit| is_space(unit))
                    .count();
                (offset - count, offset)
            };
            if start < end {
                spans.push(SpaceSpan {
                    node: point.container,
                    start,
                    units: units[start..end].to_vec(),
                });
            }
            let next = if forward {
                units.get(end)
            } else {
                start.checked_sub(1).and_then(|index| units.get(index))
            };
            if let Some(&unit) = next {
                return Some(matches!(unit, 0x0a | 0x0d) && !collapses_white_space(collapse, unit));
            }
        } else if let Some(child) = adjacent_child(dom, point, forward) {
            let candidate = dom.node(child)?;
            if let Some(element) = candidate.as_element() {
                let style = ComputedStyleRead::new(runtime, child).rendered_style_facts()?;
                if style.display == ComputedDisplayKind::None
                    || style.hides_contents
                    || (element.is_html_input() && element.input_type() == InputType::Hidden)
                {
                    point = boundary_of_node(dom, child, forward)?;
                    continue;
                }
                if element.is_html_element("br") || is_editing_block_display(style.display) {
                    return Some(true);
                }
                if !matches!(
                    style.display,
                    ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
                ) || is_replaced_element(element)
                    || element.has_attribute("inert")
                    || !is_editable(runtime, child)
                {
                    return Some(false);
                }
            } else if !is_text(runtime, child) {
                point = boundary_of_node(dom, child, forward)?;
                continue;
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
        } else if node.is_element()
            && !ComputedStyleRead::new(runtime, point.container)
                .rendered_style_facts()
                .is_some_and(|style| {
                    matches!(
                        style.display,
                        ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
                    )
                })
        {
            return Some(true);
        }
        if point.container == host {
            return Some(true);
        }
        point = boundary_of_node(dom, point.container, forward)?;
    }
}

fn canonical_spaces(count: usize, at_start: bool, at_end: bool) -> Vec<u16> {
    if count < 2 {
        return vec![if at_start || at_end { NBSP } else { SPACE }; count];
    }
    let tail = match (count % 2, at_start, at_end) {
        (0, _, false) => &[NBSP, SPACE][..],
        (0, false, true) => &[SPACE, NBSP],
        (0, true, true) => &[NBSP, NBSP],
        (_, false, false) => &[SPACE, NBSP, SPACE],
        (_, true, false) => &[NBSP, NBSP, SPACE],
        (_, false, true) => &[SPACE, NBSP, NBSP],
        (_, true, true) => &[NBSP, SPACE, NBSP],
    };
    let pair = if at_start || (count.is_multiple_of(2) && !at_end) {
        [NBSP, SPACE]
    } else {
        [SPACE, NBSP]
    };
    let mut units = pair.repeat((count - tail.len()) / 2);
    units.extend_from_slice(tail);
    units
}

fn apply_edits(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    edits: Vec<SpaceEdit>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let mut changed = false;
    for edit in edits.into_iter().rev() {
        let SpaceSpan {
            node,
            start,
            units: original,
        } = edit.original;
        let runtime = unsafe { &mut *runtime_ptr };
        let end = start + original.len();
        let Some(mut units) = runtime.character_data_utf16_units(node) else {
            continue;
        };
        if units.get(start..end) != Some(original.as_slice()) || !is_editable(runtime, node) {
            continue;
        }
        units.splice(start..end, edit.replacement.iter().flatten().copied());
        if !runtime.set_character_data_utf16_units_for_edit(scope, runtime_ptr, node, &units) {
            continue;
        }
        changed = true;
        // Space-to-NBSP substitutions keep their offsets. Only removed runs
        // change live Range and selection records.
        let mut end = edit.replacement.len();
        while end > 0 {
            if edit.replacement[end - 1].is_some() {
                end -= 1;
                continue;
            }
            let from = edit.replacement[..end]
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |index| index + 1);
            live_ranges_character_data_edit(
                scope,
                node,
                (start + from) as u32,
                (end - from) as u32,
                0,
            );
            end = from;
        }
    }
    changed
}
