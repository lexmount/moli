//! Replace-all keeps one child-list accumulator per target. Records for other
//! targets and attributes are queued normally, even during a nested script.
use super::{
    DomHost, DomMutationRecord, DomMutationRecordKind, HashMap, MutationObserverState,
    NativeNodeId, ObserverStore, QueuedMutationRecord, QueuedMutationRecordKind,
};
use std::{collections::HashSet, mem};

pub(super) struct ChildListScope {
    target: NativeNodeId,
    depth: usize,
    interested: Vec<u32>,
    added: Vec<NativeNodeId>,
    removed: Vec<NativeNodeId>,
    previous: Option<NativeNodeId>,
    next: Option<NativeNodeId>,
}

impl ChildListScope {
    fn new(target: NativeNodeId, interested: Vec<u32>) -> Self {
        Self {
            target,
            depth: 1,
            interested,
            added: Vec::new(),
            removed: Vec::new(),
            previous: None,
            next: None,
        }
    }

    pub(super) fn extend_detached_node_roots(&self, roots: &mut HashSet<NativeNodeId>) {
        roots.insert(self.target);
        roots.extend(self.added.iter().chain(&self.removed).copied());
        roots.extend(self.previous);
        roots.extend(self.next);
    }

    pub(super) fn has_recipients(&self) -> bool {
        !self.interested.is_empty()
    }

    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    fn publish(&mut self, observers: &mut HashMap<u32, MutationObserverState>) -> bool {
        if self.is_empty() {
            return false;
        }
        let record = QueuedMutationRecord {
            target: self.target,
            kind: QueuedMutationRecordKind::ChildList {
                added_nodes: mem::take(&mut self.added).into(),
                removed_nodes: mem::take(&mut self.removed).into(),
                previous_sibling: self.previous.take(),
                next_sibling: self.next.take(),
            },
        };
        let mut queued = false;
        for id in &self.interested {
            if let Some(state) = observers.get_mut(id) {
                state.queued_records.push(record.clone());
                queued = true;
            }
        }
        queued
    }
}

impl ObserverStore {
    /// Snapshot registrations at entry. A previously observed document
    /// keeps an empty scope after disconnect, so reentrant script cannot
    /// join the already open group by registering a new observer.
    pub(super) fn child_list_interest(
        &self,
        dom: &DomHost,
        target: NativeNodeId,
        records_enabled: bool,
    ) -> Option<Vec<u32>> {
        if !self.observed_child_list {
            return None;
        }
        if self
            .child_list_scopes
            .iter()
            .any(|scope| scope.target == target)
        {
            return Some(Vec::new());
        }
        let document = dom.owner_document_handle(target)?;
        if !dom.node(document)?.as_document()?.has_observed_child_list() {
            return None;
        }
        if !records_enabled {
            return Some(Vec::new());
        }
        Some(
            self.mutation_observers
                .iter()
                .filter_map(|(&id, state)| {
                    state
                        .registrations
                        .iter()
                        .any(|registration| {
                            registration.options.child_list
                                && registration.matches_target(dom, target)
                        })
                        .then_some(id)
                })
                .collect(),
        )
    }

    pub(super) fn begin_child_list_scope(&mut self, target: NativeNodeId, interested: Vec<u32>) {
        if let Some(scope) = self
            .child_list_scopes
            .iter_mut()
            .find(|s| s.target == target)
        {
            scope.depth += 1;
        } else {
            self.child_list_scopes
                .push(ChildListScope::new(target, interested));
        }
    }

    pub(super) fn end_child_list_scope(&mut self, target: NativeNodeId) -> bool {
        // A reentrant navigation can discard the whole observation store.
        let Some(index) = self
            .child_list_scopes
            .iter()
            .position(|s| s.target == target)
        else {
            return false;
        };
        let scope = &mut self.child_list_scopes[index];
        scope.depth -= 1;
        if scope.depth != 0 {
            return false;
        }
        self.child_list_scopes
            .swap_remove(index)
            .publish(&mut self.mutation_observers)
    }

    /// Returns None for an unscoped record. A scoped operation can publish an
    /// earlier batch if reentrant script inserts or removes out of order.
    pub(super) fn accumulate_child_list(&mut self, record: &DomMutationRecord) -> Option<bool> {
        let DomMutationRecordKind::ChildList(change) = record.kind() else {
            return None;
        };
        let scope = self
            .child_list_scopes
            .iter_mut()
            .find(|s| s.target == record.target())?;
        let observers = &mut self.mutation_observers;
        if scope.interested.is_empty() {
            return Some(false);
        }
        let contiguous = if let Some(first) = change.removed_nodes().first() {
            scope.added.is_empty() && scope.next == Some(*first)
        } else {
            change.previous_sibling() == scope.added.last().copied().or(scope.previous)
                && change.next_sibling() == scope.next
        };
        let queued = !contiguous && scope.publish(observers);
        if scope.is_empty() {
            scope.previous = change.previous_sibling();
        }
        scope.next = change.next_sibling();
        scope.removed.extend_from_slice(change.removed_nodes());
        scope.added.extend_from_slice(change.added_nodes());
        Some(queued)
    }
}
