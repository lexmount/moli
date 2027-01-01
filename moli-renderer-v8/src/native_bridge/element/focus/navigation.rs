use crate::document_runtime::DomHandle;
use crate::dom::native::FocusTarget;
use crate::native_bridge::{PageScriptHost, SequentialFocusStartingPoint};
use std::collections::{HashMap, HashSet, hash_map::Entry};

#[derive(Default)]
struct PopoverScope {
    focusable_trigger: bool,
    entries: Vec<super::SequentialFocusEntry>,
}

pub(super) struct FocusTraversal {
    pub active: Option<DomHandle>,
    pub groups: Vec<DomHandle>,
    pub has_menus: bool,
    triggers: HashMap<DomHandle, DomHandle>,
    scopes: HashMap<DomHandle, PopoverScope>,
}

impl FocusTraversal {
    pub fn new(runtime: &PageScriptHost, child: DomHandle, active: Option<DomHandle>) -> Self {
        let mut traversal = Self {
            active,
            groups: Vec::new(),
            has_menus: false,
            triggers: HashMap::new(),
            scopes: HashMap::new(),
        };
        let dom = runtime.dom_host();
        if let Some(document_id) = dom.owner_document_handle(child)
            && let Some(document) = dom.node(document_id).and_then(|node| node.as_document())
        {
            for (&popover, &trigger) in document.popover_invokers() {
                // A trigger inside its own popover cannot supply a position
                // in the enclosing scope. Keep that popover in tree order.
                if dom.is_connected(trigger)
                    && dom.owner_document_handle(trigger) == Some(document_id)
                    && !super::flat_tree_contains(runtime, popover, trigger)
                {
                    traversal.triggers.insert(popover, trigger);
                    traversal.scopes.entry(trigger).or_default();
                }
            }
        }
        traversal
    }

    pub fn trigger_for(&self, popover: DomHandle) -> Option<DomHandle> {
        self.triggers.get(&popover).copied()
    }

    pub fn append_popover(
        &mut self,
        trigger: DomHandle,
        entries: Vec<super::SequentialFocusEntry>,
    ) {
        self.scopes
            .entry(trigger)
            .or_default()
            .entries
            .extend(entries);
    }

    // Keep a disabled or otherwise unfocusable owner as a position in the
    // parent order. Only its scope will contribute actual Tab stops.
    pub fn include(&mut self, handle: DomHandle, focusable: bool) -> bool {
        if let Some(scope) = self.scopes.get_mut(&handle) {
            scope.focusable_trigger = focusable;
            return true;
        }
        focusable
    }

    pub fn flatten(mut self, mut pending: Vec<FocusTarget>) -> Vec<FocusTarget> {
        if self.scopes.is_empty() {
            return pending;
        }
        // Expand each owner at most once, without following source chains on
        // the call stack. This also handles nested popovers in reverse DOM order.
        let mut order = Vec::with_capacity(pending.len());
        pending.reverse();
        while let Some(target) = pending.pop() {
            if let FocusTarget::Element(handle) = target
                && let Some(scope) = self.scopes.remove(&handle)
            {
                pending.extend(super::sorted_focus_targets(scope.entries).into_iter().rev());
                if !scope.focusable_trigger {
                    continue;
                }
            }
            order.push(target);
        }
        order
    }
}

// Pick a group's stop before searching in either direction. Only consider
// sequential candidates, so a hidden, disabled or negative-tabindex checked
// radio cannot displace the first available member. Keep the chosen radio at
// its own position relative to intervening controls.
pub(super) fn retain_radio_tab_stops(runtime: &PageScriptHost, candidates: &mut Vec<FocusTarget>) {
    let dom = runtime.dom_host();
    let mut stops = HashMap::new();
    let mut skipped = HashSet::new();
    for candidate in candidates.iter().map(|target| target.anchor()) {
        let Some(group) = dom.radio_group_key(candidate) else {
            continue;
        };
        match stops.entry(group) {
            Entry::Vacant(entry) => {
                entry.insert(candidate);
            }
            Entry::Occupied(mut entry) => {
                let skip = if dom.element(candidate).is_some_and(|radio| radio.checked()) {
                    entry.insert(candidate)
                } else {
                    candidate
                };
                skipped.insert(skip);
            }
        }
    }
    if !skipped.is_empty() {
        candidates.retain(|candidate| !skipped.contains(&candidate.anchor()));
    }
}

pub(super) fn remaining_targets<'a>(
    runtime: &PageScriptHost,
    order: &'a [FocusTarget],
    current: FocusTarget,
    reverse: bool,
) -> Option<&'a [FocusTarget]> {
    let boundary = if let Some(index) = order.iter().position(|&target| target == current) {
        if reverse { index } else { index + 1 }
    } else {
        // A newly assigned summary replaces the focused fallback. Its slot
        // precedes the gap where the fallback was, even if the authored
        // summary comes after the content in DOM order.
        let FocusTarget::DetailsSummary(details) = current else {
            return None;
        };
        let summary = runtime.dom_host().dom().main_summary_child(details)?;
        order.iter().rposition(|target| {
            super::shadow_including_contains(runtime, summary, target.anchor())
        })? + 1
    };
    Some(if reverse {
        &order[..boundary]
    } else {
        &order[boundary..]
    })
}

pub(super) fn find_in_direction(
    order: &[FocusTarget],
    reverse: bool,
    resolve: impl FnMut(FocusTarget) -> Option<FocusTarget>,
) -> Option<FocusTarget> {
    let mut candidates = order.iter().copied();
    if reverse {
        candidates.rev().find_map(resolve)
    } else {
        candidates.find_map(resolve)
    }
}

// The HTML sequential navigation search uses shadow-including DOM order when
// its starting point is not an item in the tabindex-ordered navigation scope.
// In particular, a removed or disabled control must not restart at the page's
// first positive tabindex.
pub(super) fn sequential_target_in_dom_order(
    runtime: &PageScriptHost,
    root: DomHandle,
    point: SequentialFocusStartingPoint,
    candidates: &[FocusTarget],
    reverse: bool,
    mut resolve: impl FnMut(FocusTarget) -> Option<FocusTarget>,
) -> Option<FocusTarget> {
    let dom = runtime.dom_host();
    let (anchor, after_subtree) = match point {
        SequentialFocusStartingPoint::Target(target) => (target.anchor(), false),
        SequentialFocusStartingPoint::SlotPosition { slot, previous } => {
            (previous.unwrap_or(slot), previous.is_some())
        }
        SequentialFocusStartingPoint::Position(mut boundary) => {
            let container = boundary.container();
            let offset = boundary.offset(dom)? as usize;
            match dom.nth_child(container, offset) {
                Some(next) => (next, false),
                None => (container, true),
            }
        }
    };
    let slotted = matches!(point, SequentialFocusStartingPoint::SlotPosition { .. });
    let mut nodes = Vec::new();
    let mut position = None;
    let mut stack = vec![(root, false)];
    while let Some((node, exiting)) = stack.pop() {
        if node == anchor && exiting == after_subtree {
            position = Some(nodes.len());
        }
        if exiting {
            continue;
        }
        nodes.push(FocusTarget::Element(node));
        if dom.dom().has_default_summary(node) {
            nodes.push(FocusTarget::DetailsSummary(node));
        }
        stack.push((node, true));
        // A gap left by an assigned node belongs to the slot's navigation
        // scope. Visit assigned subtrees there, once, in assignment order.
        if slotted {
            if let Some(shadow) = dom.shadow_root_handle(node) {
                stack.push((shadow, false));
                continue;
            }
            if dom.is_html_element_named(node, "slot") {
                let assigned = dom.assigned_nodes_for_slot_with_options(node, false);
                if !assigned.is_empty() {
                    stack.extend(assigned.into_iter().rev().map(|child| (child, false)));
                    continue;
                }
            }
        }
        let mut child = dom.node(node).and_then(|node| node.last_child());
        while let Some(handle) = child {
            stack.push((handle, false));
            child = dom.node(handle).and_then(|node| node.prev_sibling());
        }
        if let Some(shadow) = dom.shadow_root_handle(node) {
            stack.push((shadow, false));
        }
    }
    let position = position?;
    let (before, after) = match point {
        SequentialFocusStartingPoint::Target(_) => (position, position + 1),
        // The start of a slot's contents follows the slot itself.
        SequentialFocusStartingPoint::SlotPosition { previous: None, .. } => {
            (position + 1, position + 1)
        }
        _ => (position, position),
    };
    let candidates = candidates.iter().copied().collect::<HashSet<_>>();
    let remaining = if reverse {
        &nodes[..before]
    } else {
        &nodes[after..]
    };
    find_in_direction(remaining, reverse, |node| {
        candidates.contains(&node).then(|| resolve(node)).flatten()
    })
}
