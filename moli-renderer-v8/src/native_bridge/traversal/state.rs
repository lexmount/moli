use std::collections::HashMap;
use std::rc::Rc;

use super::filters::{PreparedTraversalFilter, TraversalFilter};
use crate::document_runtime::DomHandle;
use crate::native_bridge::identity::PositionOwner;

#[derive(Debug, Default)]
pub(in crate::native_bridge) struct TraversalStore {
    next_id: u32,
    node_iterators: HashMap<u32, NodeIteratorState>,
    tree_walkers: HashMap<u32, TreeWalkerState>,
}

#[derive(Debug)]
struct NodeIteratorState {
    root: DomHandle,
    what_to_show: u32,
    filter: Option<TraversalFilter>,
    wrapper: Option<PositionOwner>,
    reference: NodeIteratorPosition,
    candidate: Option<NodeIteratorPosition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_bridge) struct NodeIteratorPosition {
    pub(in crate::native_bridge::traversal) node: DomHandle,
    pub(in crate::native_bridge::traversal) pointer_before: bool,
}

impl NodeIteratorPosition {
    fn adjust_for_removal(
        &mut self,
        removed: DomHandle,
        previous: DomHandle,
        following: Option<DomHandle>,
        is_inclusive_ancestor: &mut impl FnMut(DomHandle, DomHandle) -> bool,
    ) {
        if !is_inclusive_ancestor(removed, self.node) {
            return;
        }
        if self.pointer_before
            && let Some(following) = following
        {
            self.node = following;
        } else {
            self.node = previous;
            self.pointer_before = false;
        }
    }
}

#[derive(Debug)]
struct TreeWalkerState {
    root: DomHandle,
    what_to_show: u32,
    filter: Option<TraversalFilter>,
    wrapper: Option<PositionOwner>,
    current_node: DomHandle,
    active: bool,
}

pub(in crate::native_bridge) struct NodeIteratorSnapshot {
    pub(in crate::native_bridge::traversal) root: DomHandle,
    pub(in crate::native_bridge::traversal) what_to_show: u32,
    pub(in crate::native_bridge::traversal) filter: Option<Rc<PreparedTraversalFilter>>,
    pub(in crate::native_bridge::traversal) reference: NodeIteratorPosition,
}

pub(in crate::native_bridge) struct TreeWalkerSnapshot {
    pub(in crate::native_bridge::traversal) root: DomHandle,
    pub(in crate::native_bridge::traversal) what_to_show: u32,
    pub(in crate::native_bridge::traversal) filter: Option<Rc<PreparedTraversalFilter>>,
    pub(in crate::native_bridge::traversal) current_node: DomHandle,
}

impl TraversalStore {
    /// Only the wrapper owns the traversal state. Its filter is traced by
    /// that same wrapper. Drop stale IDs before publishing the next set of
    /// DOM roots, while preserving in-flight filters even on reentrant GC.
    /// Rust-only state machine tests register without a wrapper.
    pub(in crate::native_bridge) fn prune_collected_wrappers(&mut self) {
        self.node_iterators.retain(|_, state| {
            state.candidate.is_some()
                || state
                    .wrapper
                    .as_ref()
                    .is_none_or(|owner| !owner.wrapper.is_empty())
        });
        self.tree_walkers.retain(|_, state| {
            state.active
                || state
                    .wrapper
                    .as_ref()
                    .is_none_or(|owner| !owner.wrapper.is_empty())
        });
    }

    pub(in crate::native_bridge) fn extend_detached_node_roots(
        &self,
        roots: &mut std::collections::HashSet<DomHandle>,
    ) {
        for state in self.node_iterators.values() {
            // An in-flight candidate belongs to the native filter call.
            if let Some(candidate) = state.candidate {
                roots.extend([state.root, state.reference.node, candidate.node]);
            } else if !state.wrapper.as_ref().is_some_and(PositionOwner::traced) {
                roots.extend([state.root, state.reference.node]);
            }
        }
        for state in self.tree_walkers.values() {
            if state.active || !state.wrapper.as_ref().is_some_and(PositionOwner::traced) {
                roots.extend([state.root, state.current_node]);
            }
        }
    }

    fn next_id(&mut self) -> u32 {
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("tree traversal id space exhausted");
        self.next_id
    }

    pub(in crate::native_bridge) fn node_iterators_is_empty(&self) -> bool {
        self.node_iterators.is_empty()
    }

    pub(in crate::native_bridge) fn register_node_iterator(
        &mut self,
        root: DomHandle,
        what_to_show: u32,
        filter: Option<TraversalFilter>,
        wrapper: Option<PositionOwner>,
    ) -> u32 {
        let id = self.next_id();
        self.node_iterators.insert(
            id,
            NodeIteratorState {
                root,
                what_to_show,
                filter,
                wrapper,
                reference: NodeIteratorPosition {
                    node: root,
                    pointer_before: true,
                },
                candidate: None,
            },
        );
        id
    }

    pub(in crate::native_bridge) fn register_tree_walker(
        &mut self,
        root: DomHandle,
        what_to_show: u32,
        filter: Option<TraversalFilter>,
        wrapper: Option<PositionOwner>,
    ) -> u32 {
        let id = self.next_id();
        self.tree_walkers.insert(
            id,
            TreeWalkerState {
                root,
                what_to_show,
                filter,
                wrapper,
                current_node: root,
                active: false,
            },
        );
        id
    }

    pub(in crate::native_bridge) fn node_iterator_try_begin(&mut self, id: u32) -> bool {
        match self.node_iterators.get_mut(&id) {
            Some(state) if state.candidate.is_none() => {
                state.candidate = Some(state.reference);
                true
            }
            _ => false,
        }
    }

    pub(in crate::native_bridge) fn node_iterator_end(&mut self, id: u32, accepted: bool) {
        if let Some(state) = self.node_iterators.get_mut(&id)
            && let Some(candidate) = state.candidate.take()
            && accepted
        {
            state.reference = candidate;
            if let Some(owner) = &state.wrapper {
                owner.update([state.root, candidate.node]);
            }
        }
    }

    pub(in crate::native_bridge) fn tree_walker_try_begin(&mut self, id: u32) -> bool {
        match self.tree_walkers.get_mut(&id) {
            Some(state) if !state.active => {
                state.active = true;
                true
            }
            _ => false,
        }
    }

    pub(in crate::native_bridge) fn tree_walker_end(&mut self, id: u32) {
        if let Some(state) = self.tree_walkers.get_mut(&id) {
            state.active = false;
        }
    }

    pub(in crate::native_bridge) fn node_iterator_snapshot(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: u32,
    ) -> Option<NodeIteratorSnapshot> {
        let state = self.node_iterators.get(&id)?;
        Some(NodeIteratorSnapshot {
            root: state.root,
            what_to_show: state.what_to_show,
            filter: prepare_filter(scope, state.filter.as_ref()),
            reference: state.reference,
        })
    }

    pub(in crate::native_bridge) fn tree_walker_snapshot(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: u32,
    ) -> Option<TreeWalkerSnapshot> {
        let state = self.tree_walkers.get(&id)?;
        Some(TreeWalkerSnapshot {
            root: state.root,
            what_to_show: state.what_to_show,
            filter: prepare_filter(scope, state.filter.as_ref()),
            current_node: state.current_node,
        })
    }

    pub(in crate::native_bridge) fn node_iterator_candidate(
        &self,
        id: u32,
    ) -> Option<NodeIteratorPosition> {
        self.node_iterators.get(&id)?.candidate
    }

    pub(in crate::native_bridge) fn set_node_iterator_candidate(
        &mut self,
        id: u32,
        position: NodeIteratorPosition,
    ) {
        if let Some(state) = self.node_iterators.get_mut(&id)
            && let Some(candidate) = state.candidate.as_mut()
        {
            *candidate = position;
        }
    }

    pub(in crate::native_bridge) fn apply_node_iterator_pre_remove_steps<F>(
        &mut self,
        removed_node: DomHandle,
        previous_node: DomHandle,
        next_after_removed_subtree: Option<DomHandle>,
        mut is_inclusive_ancestor: F,
    ) where
        F: FnMut(DomHandle, DomHandle) -> bool,
    {
        for state in self.node_iterators.values_mut() {
            if is_inclusive_ancestor(removed_node, state.root) {
                continue;
            }
            let following =
                next_after_removed_subtree.filter(|&node| is_inclusive_ancestor(state.root, node));
            let old = state.reference.node;
            state.reference.adjust_for_removal(
                removed_node,
                previous_node,
                following,
                &mut is_inclusive_ancestor,
            );
            if old != state.reference.node
                && let Some(owner) = &state.wrapper
            {
                owner.update([state.root, state.reference.node]);
            }
            if let Some(candidate) = state.candidate.as_mut() {
                candidate.adjust_for_removal(
                    removed_node,
                    previous_node,
                    following,
                    &mut is_inclusive_ancestor,
                );
            }
        }
    }

    pub(in crate::native_bridge) fn set_tree_walker_current_node(
        &mut self,
        id: u32,
        current_node: DomHandle,
    ) {
        if let Some(state) = self.tree_walkers.get_mut(&id) {
            state.current_node = current_node;
            if let Some(owner) = &state.wrapper {
                owner.update([state.root, current_node]);
            }
        }
    }
}

fn prepare_filter(
    scope: &mut v8::PinScope<'_, '_>,
    filter: Option<&TraversalFilter>,
) -> Option<Rc<PreparedTraversalFilter>> {
    let filter = filter?;
    Some(Rc::new(filter.prepare(scope)?))
}

#[cfg(test)]
mod tests {
    use super::{NodeIteratorPosition, TraversalStore};
    use crate::document_runtime::DomHandle;

    fn handle(idx: usize) -> DomHandle {
        DomHandle::new(idx)
    }

    #[test]
    fn next_id_is_strictly_monotonic_starting_at_one() {
        let mut store = TraversalStore::default();
        let id1 = store.register_node_iterator(handle(0), 0xFFFF_FFFF, None, None);
        let id2 = store.register_node_iterator(handle(0), 0xFFFF_FFFF, None, None);
        let id3 = store.register_tree_walker(handle(0), 0xFFFF_FFFF, None, None);
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(id3, 3);
    }

    #[test]
    fn node_iterator_try_begin_is_mutually_exclusive_until_end() {
        // This is the core invariant introduced by P1-6: re-entrant traversal
        // on the same iterator must throw InvalidStateError. The store
        // enforces it by returning false on any try_begin that sees an
        // already-active state, until end() flips it back.
        let mut store = TraversalStore::default();
        let id = store.register_node_iterator(handle(7), 0, None, None);

        // Initial state is inactive — first begin claims the lock.
        assert!(store.node_iterator_try_begin(id));
        // Re-entrant begin while active must fail.
        assert!(!store.node_iterator_try_begin(id));
        assert!(!store.node_iterator_try_begin(id));

        // After end() the iterator is reclaimable again.
        store.node_iterator_end(id, false);
        assert!(store.node_iterator_try_begin(id));
    }

    #[test]
    fn node_iterators_is_empty_tracks_registered_iterators() {
        let mut store = TraversalStore::default();
        assert!(store.node_iterators_is_empty());

        store.register_node_iterator(handle(0), 0, None, None);

        assert!(!store.node_iterators_is_empty());
    }

    #[test]
    fn tree_walker_try_begin_is_mutually_exclusive_until_end() {
        // Same active-flag invariant on the TreeWalker side.
        let mut store = TraversalStore::default();
        let id = store.register_tree_walker(handle(11), 0, None, None);

        assert!(store.tree_walker_try_begin(id));
        assert!(!store.tree_walker_try_begin(id));
        store.tree_walker_end(id);
        assert!(store.tree_walker_try_begin(id));
    }

    #[test]
    fn active_flag_is_per_iterator_not_global() {
        // Two distinct iterators are independent — beginning one must not
        // block the other. The store keys the flag by id.
        let mut store = TraversalStore::default();
        let a = store.register_node_iterator(handle(1), 0, None, None);
        let b = store.register_node_iterator(handle(2), 0, None, None);
        assert!(store.node_iterator_try_begin(a));
        assert!(store.node_iterator_try_begin(b));
        store.node_iterator_end(a, false);
        // b stays active even after a ends.
        assert!(!store.node_iterator_try_begin(b));
        store.node_iterator_end(b, false);
        assert!(store.node_iterator_try_begin(b));
    }

    #[test]
    fn unknown_id_does_not_panic_and_signals_failure_to_begin() {
        // end() on an unknown id must be a no-op (not panic). try_begin()
        // on an unknown id must return false (not claim a missing slot).
        let mut store = TraversalStore::default();
        store.node_iterator_end(999, false);
        store.tree_walker_end(999);
        assert!(!store.node_iterator_try_begin(999));
        assert!(!store.tree_walker_try_begin(999));
    }

    #[test]
    #[should_panic(expected = "tree traversal id space exhausted")]
    fn next_id_exhaustion_never_reuses_u32_max() {
        let mut store = TraversalStore {
            next_id: u32::MAX - 1,
            ..Default::default()
        };
        let id1 = store.register_node_iterator(handle(0), 0, None, None);
        assert_eq!(id1, u32::MAX);
        let _ = store.register_node_iterator(handle(0), 0, None, None);
    }

    #[test]
    fn node_iterator_end_commits_only_an_accepted_candidate() {
        let mut store = TraversalStore::default();
        let id = store.register_node_iterator(handle(0), 0, None, None);
        let reference = store.node_iterators[&id].reference;
        let candidate = NodeIteratorPosition {
            node: handle(1),
            pointer_before: false,
        };
        for accepted in [false, true] {
            assert!(store.node_iterator_try_begin(id));
            store.set_node_iterator_candidate(id, candidate);
            assert_eq!(store.node_iterators[&id].reference, reference);
            store.node_iterator_end(id, accepted);
            assert_eq!(store.node_iterator_candidate(id), None);
            assert_eq!(
                store.node_iterators[&id].reference,
                if accepted { candidate } else { reference }
            );
        }
    }

    #[test]
    fn node_iterator_pre_remove_steps_apply_dom_spec_cases() {
        let mut store = TraversalStore::default();
        let untouched_root = store.register_node_iterator(handle(2), 0, None, None);
        let pointer_after = store.register_node_iterator(handle(0), 0, None, None);
        let pointer_before_with_next = store.register_node_iterator(handle(0), 0, None, None);
        let pointer_before_without_next = store.register_node_iterator(handle(0), 0, None, None);

        for (id, pointer_before) in [
            (untouched_root, false),
            (pointer_after, false),
            (pointer_before_with_next, true),
        ] {
            store.node_iterators.get_mut(&id).unwrap().reference = NodeIteratorPosition {
                node: handle(4),
                pointer_before,
            };
        }

        let is_ancestor = |ancestor: DomHandle, node: DomHandle| {
            ancestor == node
                || matches!(
                    (ancestor.index(), node.index()),
                    (0, 1..=5) | (1, 2..=4) | (2, 3..=4) | (3, 4)
                )
        };

        store.apply_node_iterator_pre_remove_steps(
            handle(2),
            handle(1),
            Some(handle(5)),
            is_ancestor,
        );
        let untouched = store.node_iterators.get(&untouched_root).unwrap();
        assert_eq!(untouched.reference.node, handle(4));
        assert!(!untouched.reference.pointer_before);

        let after = store.node_iterators.get(&pointer_after).unwrap();
        assert_eq!(after.reference.node, handle(1));
        assert!(!after.reference.pointer_before);

        let before_next = store.node_iterators.get(&pointer_before_with_next).unwrap();
        assert_eq!(before_next.reference.node, handle(5));
        assert!(before_next.reference.pointer_before);

        assert!(store.node_iterator_try_begin(pointer_before_without_next));
        store.set_node_iterator_candidate(
            pointer_before_without_next,
            NodeIteratorPosition {
                node: handle(4),
                pointer_before: true,
            },
        );
        store.apply_node_iterator_pre_remove_steps(
            handle(2),
            handle(1),
            Some(handle(6)),
            is_ancestor,
        );
        store.node_iterator_end(pointer_before_without_next, true);
        let before_no_next = store
            .node_iterators
            .get(&pointer_before_without_next)
            .unwrap();
        assert_eq!(before_no_next.reference.node, handle(1));
        assert!(!before_no_next.reference.pointer_before);
    }
}
