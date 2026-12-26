use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::ComputedStyleRead},
    style_engine::{ComputedTextWrapModeKind, ComputedWhiteSpaceCollapseKind},
};
const SPACE: u16 = 0x20;
const NBSP: u16 = 0xa0;
fn is_collapsible_space(unit: u16) -> bool {
    matches!(unit, 0x20 | 9 | 10 | 13 | 12)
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
// Rebalance the runs containing inserted spaces inside this Text node. At either
// edge an ordinary space could disappear if a sibling is moved or removed.
// Leave neighboring nodes alone, even when they share the same inline run.
pub(super) fn preserve_edited_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    node: DomHandle,
    offset: u32,
    inserted: &[u16],
    host: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    let end = offset as usize;
    let Some(start) = end.checked_sub(inserted.len()) else {
        return;
    };
    let Some(mut text) = runtime.character_data_utf16_units(node) else {
        return;
    };
    if text.get(start..end) != Some(inserted)
        || runtime.dom_host().dom().contenteditable_editing_host(node) != Some(host)
    {
        return;
    }
    let is_space = |unit: &u16| matches!(*unit, SPACE | NBSP);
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
    // Existing indentation can be collapsed by CSS. Preserve it unless
    // this input actually adds a space to that run.
    let mut index = start;
    while index < end {
        if text[index] != SPACE {
            index += 1;
            continue;
        }
        index -= text[..index]
            .iter()
            .rev()
            .take_while(|u| is_space(u))
            .count();
        let limit = index + text[index..].iter().take_while(|u| is_space(u)).count();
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
