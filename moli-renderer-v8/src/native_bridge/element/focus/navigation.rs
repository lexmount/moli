use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, SequentialFocusStartingPoint};
use std::collections::{HashMap, HashSet, hash_map::Entry};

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

// The HTML sequential navigation search uses shadow-including DOM order when
// its starting point is not an item in the tabindex-ordered navigation scope.
// In particular, a removed or disabled control must not restart at the page's
// first positive tabindex.
pub(super) fn sequential_target_in_dom_order(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: SequentialFocusStartingPoint,
    candidates: &[DomHandle],
    reverse: bool,
    mut resolve: impl FnMut(DomHandle) -> Option<DomHandle>,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let (anchor, after_subtree, skip_start) = match point {
        SequentialFocusStartingPoint::Element(element) => (element, false, true),
        SequentialFocusStartingPoint::Position(mut boundary) => {
            let container = boundary.container();
            let offset = boundary.offset(dom)? as usize;
            match dom.nth_child(container, offset) {
                Some(next) => (next, false, false),
                None => (container, true, false),
            }
        }
    };
    let mut nodes = Vec::new();
    let mut position = None;
    let mut stack = vec![(document, false)];
    while let Some((node, exiting)) = stack.pop() {
        if node == anchor && exiting == after_subtree {
            position = Some(nodes.len());
        }
        if exiting {
            continue;
        }
        nodes.push(node);
        stack.push((node, true));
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
    let candidates = candidates.iter().copied().collect::<HashSet<_>>();
    let target = |node: &DomHandle| candidates.contains(node).then(|| resolve(*node)).flatten();
    if reverse {
        nodes[..position].iter().rev().find_map(target)
    } else {
        nodes[position + usize::from(skip_start)..]
            .iter()
            .find_map(target)
    }
}
