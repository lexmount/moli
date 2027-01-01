use std::collections::{HashMap, HashSet};
use style::logical_geometry::PhysicalSide;

use super::super::styles::StyleObservation;
use super::{
    ComputedStyleRead, DomHandle, Element, FocusTarget, InputType, PageScriptHost,
    can_focus_target, contenteditable_editing_host, element_scrollable_axes, navigation,
    reading_flow_child_order_key, reading_flow_mode, reading_flow_reverses_tree_order,
    resolve_sequential_focus_candidate, sequential_tab_index,
};
use crate::dom::native::{DomHost, FocusGroup};
use crate::dom_presentation::flat_children;

impl PageScriptHost {
    #[cfg(feature = "devtools")]
    pub(crate) fn menu_type_ahead_target(
        &mut self,
        dispatched: DomHandle,
        text: &str,
    ) -> Option<DomHandle> {
        let dom = self.dom_host();
        let owner = dom.dom().menu_item_owner(dispatched)?;
        let current = FocusTarget::Element(dispatched);
        if dom.active_focus_target() != Some(current)
            || dom.directional_focusgroup_owner(current) != Some((owner, FocusGroup::NativeMenu))
            || contenteditable_editing_host(self, dispatched).is_some()
            || !can_focus_target(self, current)
        {
            return None;
        }
        let document = dom.owner_document_handle(dispatched)?;
        let search = self.type_ahead_search(document, owner, text)?;
        let dom = self.dom_host();
        let mut items = Vec::new();
        visit_items(self, owner, |entry| {
            if let Visit::Item(FocusTarget::Element(item)) = entry
                && dom.dom().menu_item_owner(item) == Some(owner)
            {
                items.push(item);
            }
        });
        search.find(&items, Some(dispatched), |item| {
            dom.text_content(item)
                .is_some_and(|label| search.matches(&label))
                && sequential_tab_index(self, item, Some(dispatched)).is_some()
        })
    }

    pub(in crate::native_bridge) fn focusgroup_memory_owner(
        dom: &DomHost,
        target: FocusTarget,
    ) -> Option<DomHandle> {
        let (
            owner,
            FocusGroup::Linear {
                nomemory: false, ..
            },
        ) = dom.focusgroup_owner(target)?
        else {
            return None;
        };
        Some(owner)
    }
}

pub(super) fn linear_owner(runtime: &PageScriptHost, target: FocusTarget) -> Option<DomHandle> {
    let (owner, FocusGroup::Linear { .. }) = runtime.dom_host().focusgroup_owner(target)? else {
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
            && element.focusgroup().is_none()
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
            let group = element.focusgroup();
            if dom.is_in_top_layer(node) || matches!(group, Some(FocusGroup::OptOut)) {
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

pub(super) enum Step {
    Focus(FocusTarget),
    Enter {
        list: DomHandle,
        reverse: bool,
    },
    Leave {
        list: DomHandle,
        item: DomHandle,
        owner: DomHandle,
    },
}

pub(super) fn target(runtime: &PageScriptHost, dispatched: DomHandle, key: Key) -> Option<Step> {
    let dom = runtime.dom_host();
    let current = dom.active_focus_target()?;
    if current.anchor() != dispatched {
        return None;
    }
    // The nearest definition owns the key even when its axis doesn't match.
    let (owner, group) = dom.directional_focusgroup_owner(current)?;
    if matches!(group, FocusGroup::Grid | FocusGroup::OptOut)
        || owns_navigation_key(runtime, dispatched, &key)
        || !can_focus_target(runtime, current)
    {
        return None;
    }
    let (start, reverse) = match key {
        Key::Arrow(side) => {
            // An item's inherited direction may differ from its group's.
            let mode = StyleObservation::new(runtime)
                .read(dispatched)
                .computed_values()?
                .writing_mode;
            let inline_start = mode.inline_start_physical_side();
            let along_inline = side.parallel_to(inline_start);
            let reverse = side == inline_start || side == mode.block_start_physical_side();
            if group == FocusGroup::NativeMenu {
                return menu_arrow(runtime, owner, dispatched, along_inline, reverse);
            }
            let FocusGroup::Linear { inline, block, .. } = group else {
                return None;
            };
            (if along_inline { inline } else { block })
                .then_some((Start::After(current), reverse))?
        }
        Key::Home => (Start::Edge(Some(current)), false),
        Key::End => (Start::Edge(Some(current)), true),
    };
    find_item(runtime, owner, group, start, reverse)
        .filter(|&item| item != current)
        .map(Step::Focus)
}

// Home and End still require a current member. Only entering a new
// menu starts at an edge without an existing item in the group.
enum Start {
    After(FocusTarget),
    Edge(Option<FocusTarget>),
}

fn find_item(
    runtime: &PageScriptHost,
    owner: DomHandle,
    group: FocusGroup,
    start: Start,
    reverse: bool,
) -> Option<FocusTarget> {
    let dom = runtime.dom_host();
    let mut order = Vec::new();
    visit_items(runtime, owner, |entry| {
        if let Visit::Item(item) = entry {
            order.push(item);
        }
    });
    let current = match start {
        Start::After(item) => Some(item),
        Start::Edge(item) => item,
    };
    let index = match current {
        Some(item) => Some(order.iter().position(|&target| target == item)?),
        None => None,
    };
    // A negative tabindex is a valid starting point, never a destination.
    let resolve = |candidate: FocusTarget| {
        if group == FocusGroup::NativeMenu
            && dom.dom().menu_item_owner(candidate.anchor()) != Some(owner)
        {
            return None;
        }
        match candidate {
            FocusTarget::Element(node) => {
                sequential_tab_index(runtime, node, current.map(FocusTarget::anchor))?;
            }
            FocusTarget::DetailsSummary(_) if !can_focus_target(runtime, candidate) => return None,
            FocusTarget::DetailsSummary(_) => (),
        }
        resolve_sequential_focus_candidate(runtime, candidate, reverse)
    };
    let mut candidates = &order[..];
    if let Some(index) = index.filter(|_| matches!(start, Start::After(_))) {
        let (before, after) = (&order[..index], &order[index + 1..]);
        let (next, wrapped) = if reverse {
            (before, after)
        } else {
            (after, before)
        };
        if let Some(target) = navigation::find_in_direction(next, reverse, resolve) {
            return Some(target);
        }
        if matches!(group, FocusGroup::Linear { wrap: false, .. }) {
            return None;
        }
        candidates = wrapped;
    }
    navigation::find_in_direction(candidates, reverse, resolve)
}

pub(super) fn menu_entry(
    runtime: &PageScriptHost,
    list: DomHandle,
    reverse: bool,
) -> Option<FocusTarget> {
    find_item(
        runtime,
        list,
        FocusGroup::NativeMenu,
        Start::Edge(None),
        reverse,
    )
}

fn menu_arrow(
    runtime: &PageScriptHost,
    owner: DomHandle,
    item: DomHandle,
    inline: bool,
    reverse: bool,
) -> Option<Step> {
    let dom = runtime.dom_host();
    let is_bar = dom.is_html_element_named(owner, "menubar");
    let child = dom.dom().submenu_for_invoker(item);
    if is_bar && !inline {
        return Some(Step::Enter {
            list: child?,
            reverse,
        });
    }
    if !is_bar
        && inline
        && !reverse
        && let Some(list) = child
    {
        return Some(Step::Enter { list, reverse });
    }
    let neighbor = |menu, anchor| {
        find_item(
            runtime,
            menu,
            FocusGroup::NativeMenu,
            Start::After(FocusTarget::Element(anchor)),
            reverse,
        )
    };
    if !inline {
        return neighbor(owner, item).map(Step::Focus);
    }
    if is_bar {
        let next = neighbor(owner, item)?;
        if let Some(list) = child
            && super::super::popover::menu_invoker(runtime, list) == Some(item)
        {
            return Some(Step::Leave {
                list,
                item: next.anchor(),
                owner,
            });
        }
        return Some(Step::Focus(next));
    }

    // Only a structural submenu links to its parent. An explicit popover
    // command can point anywhere and must never become a navigation edge.
    let mut list = owner;
    loop {
        let invoker = super::super::popover::menu_invoker(runtime, list)?;
        if dom.dom().submenu_for_invoker(invoker) != Some(list) {
            return None;
        }
        let (parent, FocusGroup::NativeMenu) =
            dom.directional_focusgroup_owner(FocusTarget::Element(invoker))?
        else {
            return None;
        };
        if dom.is_html_element_named(parent, "menubar") {
            let next = neighbor(parent, invoker)?;
            return Some(Step::Leave {
                list,
                item: next.anchor(),
                owner: parent,
            });
        }
        if reverse {
            return Some(Step::Leave {
                list,
                item: invoker,
                owner: parent,
            });
        }
        list = parent;
    }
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

fn native_menu_root(dom: &DomHost, item: DomHandle) -> Option<DomHandle> {
    let owner = dom.dom().menu_item_owner(item)?;
    // An explicit focus group or opt-out keeps its own Tab behavior.
    if dom.directional_focusgroup_owner(FocusTarget::Element(item))
        != Some((owner, FocusGroup::NativeMenu))
    {
        return None;
    }
    dom.outermost_menu(owner)
}

pub(super) fn retain_menu_tab_stops(
    runtime: &PageScriptHost,
    active: Option<DomHandle>,
    candidates: &mut Vec<FocusTarget>,
) {
    let dom = runtime.dom_host();
    let active_root = active.and_then(|item| native_menu_root(dom, item));
    let mut stops = HashMap::new();
    // Pick the same first eligible item for Tab and Shift+Tab. Once inside,
    // keep the current item as the starting point and skip all its peers.
    candidates.retain(|target| {
        let item = target.anchor();
        let Some(root) = native_menu_root(dom, item) else {
            return true;
        };
        let stop = stops.entry(root).or_insert_with(|| {
            dom.menu_has_valid_content(root)
                .then(|| active.filter(|_| active_root == Some(root)).unwrap_or(item))
        });
        // Invalid menus expose all of their controls to sequential navigation.
        stop.is_none_or(|entry| entry == item)
    });
}

pub(super) fn menu_to_leave_on_tab(runtime: &PageScriptHost, item: DomHandle) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let root = native_menu_root(dom, item)?;
    // A menubar can still hold focus after pointer activation. From a
    // nested item, close the outer list and let its stack close the rest.
    let list = std::iter::successors(dom.parent_node(item), |&id| dom.parent_node(id))
        .filter(|&id| dom.is_html_element_named(id, "menulist"))
        .last()
        .or_else(|| dom.dom().submenu_for_invoker(item))?;
    (super::super::popover::popover_is_open(runtime, list) && dom.menu_has_valid_content(root))
        .then_some(list)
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
        let Some(FocusGroup::Linear {
            inline,
            block,
            nomemory,
            ..
        }) = dom.element(root).and_then(Element::focusgroup)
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
