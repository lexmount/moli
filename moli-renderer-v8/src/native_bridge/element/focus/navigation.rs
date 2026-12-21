use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, SequentialFocusStartingPoint};
use std::collections::{HashMap, HashSet, hash_map::Entry};

#[derive(Default)]
struct PopoverScope {
    focusable_trigger: bool,
    entries: Vec<super::SequentialFocusEntry>,
}

pub(super) struct FocusTraversal {
    pub active: Option<DomHandle>,
    triggers: HashMap<DomHandle, DomHandle>,
    scopes: HashMap<DomHandle, PopoverScope>,
}

impl FocusTraversal {
    pub fn new(runtime: &PageScriptHost, child: DomHandle, active: Option<DomHandle>) -> Self {
        let mut traversal = Self {
            active,
            triggers: HashMap::new(),
            scopes: HashMap::new(),
        };
        let dom = runtime.dom_host();
        if let Some(document) = dom.owner_document_handle(child)
            && let Some(state) = runtime.document_popovers.get(&document)
        {
            for (&popover, &trigger) in &state.triggers {
                // A trigger inside its own popover cannot supply a position
                // in the enclosing scope. Keep that popover in tree order.
                if dom.is_connected(trigger)
                    && dom.owner_document_handle(trigger) == Some(document)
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

    pub fn flatten(mut self, mut pending: Vec<DomHandle>) -> Vec<DomHandle> {
        if self.scopes.is_empty() {
            return pending;
        }
        // Expand each owner at most once, without following source chains on
        // the call stack. This also handles nested popovers in reverse DOM order.
        let mut order = Vec::with_capacity(pending.len());
        pending.reverse();
        while let Some(handle) = pending.pop() {
            if let Some(scope) = self.scopes.remove(&handle) {
                pending.extend(super::sorted_focus_handles(scope.entries).into_iter().rev());
                if !scope.focusable_trigger {
                    continue;
                }
            }
            order.push(handle);
        }
        order
    }
}

// Pick a group's stop before searching in either direction. Only consider
// sequential candidates, so a hidden, disabled or negative-tabindex checked
// radio cannot displace the first available member. Keep the chosen radio at
// its own position relative to intervening controls.
pub(super) fn retain_radio_tab_stops(runtime: &PageScriptHost, candidates: &mut Vec<DomHandle>) {
    let dom = runtime.dom_host();
    let mut stops = HashMap::new();
    let mut skipped = HashSet::new();
    for &candidate in candidates.iter() {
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
        candidates.retain(|candidate| !skipped.contains(candidate));
    }
}

pub(super) fn find_in_direction(
    order: &[DomHandle],
    reverse: bool,
    resolve: impl FnMut(DomHandle) -> Option<DomHandle>,
) -> Option<DomHandle> {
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
    candidates: &[DomHandle],
    reverse: bool,
    mut resolve: impl FnMut(DomHandle) -> Option<DomHandle>,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let (anchor, after_subtree) = match point {
        SequentialFocusStartingPoint::Element(element) => (element, false),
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
        nodes.push(node);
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
        SequentialFocusStartingPoint::Element(_) => (position, position + 1),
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
