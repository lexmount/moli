use std::collections::HashSet;
use style::logical_geometry::PhysicalSide;

use super::super::styles::StyleObservation;
use super::{
    ComputedStyleRead, DomHandle, Element, FocusTarget, InputType, PageScriptHost,
    can_focus_target, contenteditable_editing_host, element_scrollable_axes, navigation,
    reading_flow_child_order_key, reading_flow_mode, reading_flow_reverses_tree_order,
    resolve_sequential_focus_candidate, sequential_tab_index,
};
use crate::dom::native::DomHost;
use crate::dom_presentation::flat_children;

enum Definition {
    OptOut,
    Grid,
    Linear {
        inline: bool,
        block: bool,
        wrap: bool,
        nomemory: bool,
    },
}

// The first recognized behavior supplies the defaults. Modifiers can occur
// on either side of it, and an explicit opt-out takes precedence everywhere.
fn definition(element: &Element) -> Option<Definition> {
    let value = element.attribute("focusgroup")?.to_ascii_lowercase();
    let tokens = value.split_ascii_whitespace();
    let has = |needle: &str| tokens.clone().any(|token| token == needle);
    if has("none") {
        return Some(Definition::OptOut);
    }
    let mut inline = has("inline");
    let mut block = has("block");
    for token in tokens.clone() {
        let (default_inline, default_block, default_wrap) = match token {
            "toolbar" => (true, false, false),
            "tablist" | "menubar" => (true, false, true),
            "radiogroup" => (true, true, true),
            "listbox" | "feed" => (false, true, false),
            "menu" => (false, true, true),
            "grid" => return Some(Definition::Grid),
            _ => continue,
        };
        if !inline && !block {
            inline = default_inline;
            block = default_block;
        }
        let wrap = !has("nowrap") && (has("wrap") || default_wrap);
        return Some(Definition::Linear {
            inline,
            block,
            wrap,
            nomemory: has("nomemory"),
        });
    }
    None
}

fn owner(dom: &DomHost, target: FocusTarget) -> Option<(DomHandle, Definition)> {
    // A nested group owner can itself be an item in an outer group. An
    // opt-out excludes the element itself as well as its descendants.
    for node in dom.focus_within_ancestors(Some(target.anchor())) {
        let Some(group) = definition(dom.element(node)?) else {
            continue;
        };
        if matches!(group, Definition::OptOut) {
            return None;
        }
        if target != FocusTarget::Element(node) {
            return Some((node, group));
        }
    }
    None
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn focusgroup_memory_owner(
        dom: &DomHost,
        target: FocusTarget,
    ) -> Option<DomHandle> {
        let (
            owner,
            Definition::Linear {
                nomemory: false, ..
            },
        ) = owner(dom, target)?
        else {
            return None;
        };
        Some(owner)
    }
}

pub(super) fn linear_owner(runtime: &PageScriptHost, target: FocusTarget) -> Option<DomHandle> {
    let (owner, Definition::Linear { .. }) = owner(runtime.dom_host(), target)? else {
        return None;
    };
    Some(owner)
}

pub(super) enum Key {
    Arrow(PhysicalSide),
    Home,
    End,
}

impl Key {
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "ArrowLeft" => Self::Arrow(PhysicalSide::Left),
            "ArrowRight" => Self::Arrow(PhysicalSide::Right),
            "ArrowUp" => Self::Arrow(PhysicalSide::Top),
            "ArrowDown" => Self::Arrow(PhysicalSide::Bottom),
            "Home" => Self::Home,
            "End" => Self::End,
            _ => return None,
        })
    }
}

fn navigation_axes(runtime: &PageScriptHost, handle: DomHandle) -> (bool, bool) {
    let Some(element) = runtime.dom_host().element(handle) else {
        return (false, false);
    };
    let input = element.input_type();
    if element.is_html_textarea()
        || element.is_html_select()
        || (element.is_html_input()
            && (input.supports_readonly() || matches!(input, InputType::Range | InputType::Radio)))
        || ((element.is_html_element("audio") || element.is_html_element("video"))
            && element.has_attribute("controls"))
        || contenteditable_editing_host(runtime, handle).is_some()
    {
        return (true, true);
    }
    // A scroll container only consumes arrows on its scrollable axes.
    element_scrollable_axes(runtime, handle)
}

fn owns_navigation_key(runtime: &PageScriptHost, handle: DomHandle, key: &Key) -> bool {
    let (horizontal, vertical) = navigation_axes(runtime, handle);
    match key {
        Key::Arrow(PhysicalSide::Left | PhysicalSide::Right) => horizontal,
        Key::Arrow(PhysicalSide::Top | PhysicalSide::Bottom) => vertical,
        Key::Home | Key::End => horizontal || vertical,
    }
}

fn sort_reading_flow_children(
    runtime: &PageScriptHost,
    container: DomHandle,
    mode: super::ReadingFlowMode,
    children: &mut Vec<DomHandle>,
) {
    // Surface the children of boxless wrappers in the parent's reading
    // order, but preserve explicit scope boundaries and focusable wrappers.
    let dom = runtime.dom_host();
    let mut pending = std::mem::take(children);
    pending.reverse();
    while let Some(node) = pending.pop() {
        let Some(element) = dom.element(node) else {
            continue;
        };
        if ComputedStyleRead::new(runtime, node)
            .display()
            .is_contents()
            && !dom.is_in_top_layer(node)
            && definition(element).is_none()
            && !super::is_focusable(runtime, node)
        {
            pending.extend(flat_children(dom, container, node).into_iter().rev());
        } else {
            children.push(node);
        }
    }
    if reading_flow_reverses_tree_order(runtime, container, mode) {
        children.reverse();
    }
    // A stable sort preserves the (possibly reversed) tree order on ties.
    children.sort_by_cached_key(|&child| {
        reading_flow_child_order_key(&ComputedStyleRead::new(runtime, child), mode)
    });
}

enum Visit {
    Item(FocusTarget),
    ExcludedSubtree(DomHandle),
    NestedContents(DomHandle),
}

// Entry priority and directional navigation both follow the flat tree
// and reading-flow, before tabindex sorting or popover insertion.
fn visit_items(runtime: &PageScriptHost, owner: DomHandle, mut visit: impl FnMut(Visit)) {
    let dom = runtime.dom_host();
    let mut stack = vec![owner];
    while let Some(node) = stack.pop() {
        let Some(element) = dom.element(node) else {
            continue;
        };
        if node != owner {
            let group = definition(element);
            if dom.is_in_top_layer(node) || matches!(group, Some(Definition::OptOut)) {
                visit(Visit::ExcludedSubtree(node));
                continue;
            }
            visit(Visit::Item(FocusTarget::Element(node)));
            // A focusable nested owner is itself an outer item. Only its
            // descendants belong to the nested group.
            if group.is_some() {
                visit(Visit::NestedContents(node));
                continue;
            }
        }
        let mut children = flat_children(dom, owner, node);
        children.retain(|&child| dom.element(child).is_some());
        if element.is_html_element("details") {
            if let Some(summary) = dom.dom().main_summary_child(node) {
                children.sort_by_key(|&child| child != summary);
            } else {
                visit(Visit::Item(FocusTarget::DetailsSummary(node)));
            }
        } else if !children.is_empty()
            && let Some(mode) = reading_flow_mode(runtime, node)
        {
            sort_reading_flow_children(runtime, node, mode, &mut children);
        }
        stack.extend(children.into_iter().rev());
    }
}

pub(super) fn target(
    runtime: &PageScriptHost,
    dispatched: DomHandle,
    key: Key,
) -> Option<FocusTarget> {
    let dom = runtime.dom_host();
    let current = dom.active_focus_target()?;
    if current.anchor() != dispatched {
        return None;
    }
    // The nearest definition owns the key even when its axis doesn't
    // match. A top-layer element may own a group but never joins an outer one.
    let (owner, group) = owner(dom, current)?;
    let Definition::Linear {
        inline,
        block,
        wrap,
        ..
    } = group
    else {
        return None;
    };
    if owns_navigation_key(runtime, dispatched, &key) || !can_focus_target(runtime, current) {
        return None;
    }
    let reverse = match key {
        Key::Arrow(side) => {
            // An item's inherited direction may differ from its group's.
            let mode = StyleObservation::new(runtime)
                .read(dispatched)
                .computed_values()?
                .writing_mode;
            let inline_start = mode.inline_start_physical_side();
            if side.parallel_to(inline_start) {
                inline.then_some(side == inline_start)?
            } else {
                block.then_some(side == mode.block_start_physical_side())?
            }
        }
        Key::Home => false,
        Key::End => true,
    };
    let mut order = Vec::new();
    visit_items(runtime, owner, |entry| {
        if let Visit::Item(item) = entry {
            order.push(item);
        }
    });
    let index = order.iter().position(|&item| item == current)?;
    // A negative tabindex is a valid starting point, never a destination.
    let resolve = |candidate| {
        match candidate {
            FocusTarget::Element(node) => {
                sequential_tab_index(runtime, node, Some(dispatched))?;
            }
            FocusTarget::DetailsSummary(_) if !can_focus_target(runtime, candidate) => return None,
            FocusTarget::DetailsSummary(_) => (),
        }
        resolve_sequential_focus_candidate(runtime, candidate, reverse)
    };
    let mut candidates = &order[..];
    if let Key::Arrow(_) = key {
        let (before, after) = (&order[..index], &order[index + 1..]);
        let (next, wrapped) = if reverse {
            (before, after)
        } else {
            (after, before)
        };
        if let Some(target) = navigation::find_in_direction(next, reverse, resolve) {
            return Some(target);
        }
        if !wrap {
            return None;
        }
        candidates = wrapped;
    }
    navigation::find_in_direction(candidates, reverse, resolve).filter(|&target| target != current)
}

fn needs_tab_escape(runtime: &PageScriptHost, node: DomHandle, inline: bool, block: bool) -> bool {
    let (horizontal, vertical) = navigation_axes(runtime, node);
    if horizontal == vertical {
        return horizontal;
    }
    let vertical_text = StyleObservation::new(runtime)
        .read(node)
        .computed_values()
        .is_some_and(|style| style.writing_mode.is_vertical());
    let (inline_scroll, block_scroll) = if vertical_text {
        (vertical, horizontal)
    } else {
        (horizontal, vertical)
    };
    (inline && inline_scroll) || (block && block_scroll)
}

// Select the entry from the same side in both directions. While inside
// the segment, Tab leaves it from *any* item, including a negative
// tabindex start. Native directional controls need their adjacent stops.
fn select_entry(
    runtime: &PageScriptHost,
    segment: &[FocusTarget],
    active: Option<FocusTarget>,
    memory: Option<FocusTarget>,
    escape: bool,
    keep: &mut HashSet<FocusTarget>,
) {
    let Some(&first) = segment.first() else {
        return;
    };
    let current = active.filter(|item| segment.contains(item));
    if escape && current.is_some() {
        return;
    }
    let entry = current
        .or_else(|| memory.filter(|item| segment.contains(item)))
        .or_else(|| {
            segment.iter().copied().find(|&item| {
                let FocusTarget::Element(node) = item else {
                    return false;
                };
                runtime
                    .dom_host()
                    .element(node)
                    .is_some_and(|e| e.has_attribute("focusgroupstart"))
            })
        })
        .unwrap_or(first);
    for &item in segment {
        if item != entry {
            keep.remove(&item);
        }
    }
}

pub(super) fn retain_tab_stops(
    runtime: &PageScriptHost,
    groups: &[DomHandle],
    active: Option<DomHandle>,
    candidates: &mut Vec<FocusTarget>,
) {
    if groups.is_empty() || candidates.is_empty() {
        return;
    }
    let dom = runtime.dom_host();
    let active = active.map(|node| {
        dom.active_focus_target()
            .filter(|target| target.anchor() == node)
            .unwrap_or(FocusTarget::Element(node))
    });
    let mut keep: HashSet<_> = candidates.iter().copied().collect();
    // Only excluded content with a Tab stop or the current focus splits
    // the group. Mark shared ancestor paths once, including top-layer roots.
    let mut ancestors = HashSet::new();
    for target in candidates.iter().copied().chain(active) {
        let mut node = target.anchor();
        while let Some(parent) = dom.flat_tree_parent(node) {
            if !ancestors.insert(parent) {
                break;
            }
            node = parent;
        }
    }
    let active_owner = active.and_then(|item| linear_owner(runtime, item));
    let mut segment = Vec::new();
    for &root in groups {
        let Some(Definition::Linear {
            inline,
            block,
            nomemory,
            ..
        }) = dom.element(root).and_then(definition)
        else {
            continue;
        };
        let memory = if nomemory {
            None
        } else {
            runtime.focusgroup_memory(root)
        };
        let escape = active_owner == Some(root)
            && active.is_some_and(|item| needs_tab_escape(runtime, item.anchor(), inline, block));
        visit_items(runtime, root, |step| {
            let eligible = |item| keep.contains(&item) || active == Some(item);
            let boundary = match step {
                Visit::Item(item) => {
                    if eligible(item) {
                        segment.push(item);
                    }
                    return;
                }
                Visit::ExcludedSubtree(node) => {
                    eligible(FocusTarget::Element(node)) || ancestors.contains(&node)
                }
                Visit::NestedContents(node) => ancestors.contains(&node),
            };
            if boundary {
                select_entry(runtime, &segment, active, memory, escape, &mut keep);
                segment.clear();
            }
        });
        select_entry(runtime, &segment, active, memory, escape, &mut keep);
        segment.clear();
    }
    candidates.retain(|candidate| keep.contains(candidate));
}
