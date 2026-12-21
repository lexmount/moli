use style::logical_geometry::PhysicalSide;

use super::super::styles::StyleObservation;
use super::{
    ComputedStyleRead, DomHandle, Element, FocusTarget, InputType, PageScriptHost,
    can_focus_target, contenteditable_editing_host, element_scrollable_axes, navigation,
    reading_flow_child_order_key, reading_flow_mode, reading_flow_reverses_tree_order,
    resolve_sequential_focus_candidate, sequential_tab_index,
};
use crate::dom_presentation::flat_children;

enum Definition {
    OptOut,
    Grid,
    Linear {
        inline: bool,
        block: bool,
        wrap: bool,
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
        });
    }
    None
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

fn owns_navigation_key(runtime: &PageScriptHost, handle: DomHandle, key: &Key) -> bool {
    let Some(element) = runtime.dom_host().element(handle) else {
        return false;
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
        return true;
    }
    // A scroll container only consumes arrows on its scrollable axes.
    let (horizontal, vertical) = element_scrollable_axes(runtime, handle);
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

// Directional order follows the flat tree and reading-flow, without Tab's
// positive tabindex priority, popover insertion or single radio stop.
fn item_order(runtime: &PageScriptHost, owner: DomHandle) -> Vec<FocusTarget> {
    let dom = runtime.dom_host();
    let mut items = Vec::new();
    let mut stack = vec![owner];
    while let Some(node) = stack.pop() {
        let Some(element) = dom.element(node) else {
            continue;
        };
        if node != owner {
            let group = definition(element);
            if dom.is_in_top_layer(node) || matches!(group, Some(Definition::OptOut)) {
                continue;
            }
            items.push(FocusTarget::Element(node));
            // A focusable nested owner is itself an outer item. Only its
            // descendants belong to the nested group.
            if group.is_some() {
                continue;
            }
        }
        let mut children = flat_children(dom, owner, node);
        children.retain(|&child| dom.element(child).is_some());
        if element.is_html_element("details") {
            if let Some(summary) = dom.dom().main_summary_child(node) {
                children.sort_by_key(|&child| child != summary);
            } else {
                items.push(FocusTarget::DetailsSummary(node));
            }
        } else if !children.is_empty()
            && let Some(mode) = reading_flow_mode(runtime, node)
        {
            sort_reading_flow_children(runtime, node, mode, &mut children);
        }
        stack.extend(children.into_iter().rev());
    }
    items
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
    let (owner, group) = dom
        .focus_within_ancestors(Some(dispatched))
        .filter(|&node| current != FocusTarget::Element(node))
        .find_map(|node| definition(dom.element(node)?).map(|group| (node, group)))?;
    let Definition::Linear {
        inline,
        block,
        wrap,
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
    let order = item_order(runtime, owner);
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
