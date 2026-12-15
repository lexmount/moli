use super::super::editing_caret::{is_collapsible_space, is_replaced_element};
use super::deletion::is_editing_block_display;
use super::line_break::{collapses_white_space, white_space};
use super::{
    adjacent_child, boundary_of_node, editing_boundary_length, is_text,
    live_ranges_character_data_edit, new_editing_range, range,
};
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::dom::native::{Node, NodeType};
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};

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

pub(super) fn prepare_boundaries(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<([Boundary; 2], bool)> {
    let runtime = unsafe { &*runtime_ptr };
    let start_edits = edits_at(runtime, host, start, true, is_editable);
    let mut end_edits = if start != end {
        edits_at(runtime, host, end, true, is_editable)
    } else {
        Vec::new()
    };
    if start_edits.is_empty() && end_edits.is_empty() {
        return Some(([start, end], false));
    }

    let tracked = new_editing_range(scope, document, start, end)?;
    let mut changed = apply_edits(scope, runtime_ptr, start_edits, is_editable);
    if changed && start != end {
        let end = range::native_range_boundary_handles(scope, tracked)?.end;
        let end = Boundary {
            container: end.container,
            offset: end.offset,
        };
        end_edits = edits_at(unsafe { &*runtime_ptr }, host, end, true, is_editable);
    }
    changed |= apply_edits(scope, runtime_ptr, end_edits, is_editable);
    let points = range::native_range_boundary_handles(scope, tracked)?;
    let boundaries = [points.start, points.end].map(|point| Boundary {
        container: point.container,
        offset: point.offset,
    });
    Some((boundaries, changed))
}

pub(super) fn preserve_at_caret(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    let edits = edits_at(unsafe { &*runtime_ptr }, host, caret, false, is_editable);
    apply_edits(scope, runtime_ptr, edits, is_editable);
}

pub(super) fn preserve_inserted_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    caret: Boundary,
    inserted: &[u16],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) {
    let Some(offset) = caret.offset.checked_sub(inserted.len() as u32) else {
        return;
    };
    let start = Boundary {
        container: caret.container,
        offset,
    };
    let runtime = unsafe { &*runtime_ptr };
    let mut edits = edits_at(runtime, host, start, false, is_editable);
    // When the whole insertion is whitespace, its two endpoints belong to
    // the same run. The start scan has already covered the complete run.
    if inserted.iter().any(|&unit| !matches!(unit, SPACE | NBSP)) {
        if let Some(edit) = internal_inserted_spaces(runtime, start, inserted) {
            edits.push(edit);
        }
        edits.extend(edits_at(runtime, host, caret, false, is_editable));
    }
    apply_edits(scope, runtime_ptr, edits, is_editable);
}

fn internal_inserted_spaces(
    runtime: &PageScriptHost,
    start: Boundary,
    inserted: &[u16],
) -> Option<SpaceEdit> {
    let is_space = |unit| matches!(unit, SPACE | NBSP);
    let first = inserted.iter().position(|&unit| !is_space(unit))?;
    let last = inserted.iter().rposition(|&unit| !is_space(unit))?;
    let interior = inserted.get(first + 1..last)?;
    if !interior.iter().any(|&unit| is_space(unit)) {
        return None;
    }
    let parent = runtime.dom_host().parent_node(start.container)?;
    let collapse = white_space(runtime, parent);
    if !collapses_white_space(collapse, SPACE) {
        return None;
    }
    let is_line_break =
        |unit| matches!(unit, 0x0a | 0x0d) && !collapses_white_space(collapse, unit);
    let mut replacement = interior.to_vec();
    let mut index = 0;
    while index < interior.len() {
        if !is_space(interior[index]) {
            index += 1;
            continue;
        }
        let end = index
            + interior[index..]
                .iter()
                .take_while(|&&unit| is_space(unit))
                .count();
        replacement[index..end].copy_from_slice(&canonical_spaces(
            end - index,
            is_line_break(inserted[first + index]),
            is_line_break(inserted[first + 1 + end]),
        ));
        index = end;
    }
    (replacement != interior).then(|| SpaceEdit {
        original: SpaceSpan {
            node: start.container,
            start: start.offset as usize + first + 1,
            units: interior.to_vec(),
        },
        replacement: replacement.into_iter().map(Some).collect(),
    })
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

// Trim spaces that were already invisible before inserting a break.
// Stop at NBSP and preserve spaces between words.
pub(super) fn trim_for_line_break(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let Some((spans, at_start, at_end)) = spaces_around(
        unsafe { &*runtime_ptr },
        host,
        point,
        is_editable,
        collapses_white_space,
    ) else {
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

fn spaces_around(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    is_space: impl Fn(ComputedWhiteSpaceCollapseKind, u16) -> bool + Copy,
) -> Option<(Vec<SpaceSpan>, bool, bool)> {
    if !is_editable(runtime, point.container) {
        return None;
    }
    let mut spans = Vec::new();
    let scan = |forward, spans: &mut Vec<_>| {
        scan_spaces(runtime, host, point, forward, is_editable, is_space, spans)
    };
    let at_start = scan(false, &mut spans)?;
    spans.reverse();
    let at_end = scan(true, &mut spans)?;
    Some((spans, at_start, at_end))
}

fn edits_at(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    trim_collapsed: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Vec<SpaceEdit> {
    let Some((spans, at_start, at_end)) =
        spaces_around(runtime, host, point, is_editable, |collapse, unit| {
            matches!(unit, SPACE | NBSP) && collapses_white_space(collapse, SPACE)
        })
    else {
        return Vec::new();
    };
    let mut units = spans
        .iter()
        .flat_map(|span| span.units.iter().copied().map(Some))
        .collect::<Vec<_>>();

    if trim_collapsed {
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
    }

    let count = units.iter().flatten().count();
    let mut canonical = canonical_spaces(count, at_start, at_end).into_iter();
    let crosses_nodes = spans
        .first()
        .zip(spans.last())
        .is_some_and(|(first, last)| first.node != last.node);
    let mut offset = 0;
    let mut edits = Vec::new();
    for original in spans {
        let end = offset + original.units.len();
        // An NBSP in another text node can belong to a distinct inline
        // style or to the beginning of a block that just moved.
        let keep_nbsp = crosses_nodes || (!trim_collapsed && original.node != point.container);
        let replacement = units[offset..end]
            .iter()
            .map(|unit| {
                unit.and_then(|unit| {
                    canonical.next().map(|space| {
                        if keep_nbsp && unit == NBSP {
                            NBSP
                        } else {
                            space
                        }
                    })
                })
            })
            .collect::<Vec<_>>();
        offset = end;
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
