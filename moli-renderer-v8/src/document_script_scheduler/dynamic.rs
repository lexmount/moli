use std::collections::VecDeque;

use crate::types::{ScriptKind, ScriptMode};

/// Scheduling metadata only. The owner keeps the actual script, its realm
/// and any load delay in its own entry or task ledger.
pub(crate) trait DynamicScriptItem {
    fn position(&self) -> usize;
    fn mode(&self) -> ScriptMode;
    fn kind(&self) -> ScriptKind;
}

/// Per-Document dynamic scripts. Classic and module scripts with async=false
/// share one ordered queue, including while loading and after a load failure.
/// Async scripts can run independently of a blocked ordered head.
#[derive(Debug)]
pub(crate) struct DynamicScriptLanes<T> {
    ordered: VecDeque<T>,
    asynchronous: VecDeque<T>,
}

impl<T> Default for DynamicScriptLanes<T> {
    fn default() -> Self {
        Self {
            ordered: VecDeque::new(),
            asynchronous: VecDeque::new(),
        }
    }
}

impl<T: DynamicScriptItem> DynamicScriptLanes<T> {
    pub(crate) fn is_empty(&self) -> bool {
        self.ordered.is_empty() && self.asynchronous.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        self.ordered.iter().chain(&self.asynchronous)
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.ordered.iter_mut().chain(&mut self.asynchronous)
    }

    pub(crate) fn remove(&mut self, mut matches: impl FnMut(&T) -> bool) -> Option<T> {
        for queue in [&mut self.ordered, &mut self.asynchronous] {
            if let Some(index) = queue.iter().position(&mut matches) {
                return queue.remove(index);
            }
        }
        None
    }

    pub(crate) fn insert(&mut self, entry: T) {
        match entry.mode() {
            ScriptMode::Async => self.asynchronous.push_back(entry),
            ScriptMode::InOrder | ScriptMode::ModuleInOrder | ScriptMode::ImportMapInOrder => {
                // Starts normally append. A suspended graph or a failed script
                // can return after a later entry has already been admitted.
                if self
                    .ordered
                    .back()
                    .is_none_or(|last| last.position() <= entry.position())
                {
                    self.ordered.push_back(entry);
                } else {
                    let index = self
                        .ordered
                        .partition_point(|other| other.position() <= entry.position());
                    self.ordered.insert(index, entry);
                }
            }
            ScriptMode::Normal | ScriptMode::Defer | ScriptMode::ModuleDefer => {
                unreachable!("parser scripts must stay with the parser runner")
            }
        }
    }

    /// Return the oldest eligible completion. An owner can withhold readiness
    /// for a lifecycle gate or suspended work without changing insertion order.
    pub(crate) fn take_ready<Order: Ord>(
        &mut self,
        mut ready_order: impl FnMut(&T) -> Option<Order>,
    ) -> Option<T> {
        let ordered = self.ordered.front().and_then(|entry| {
            ready_order(entry).map(|order| (order, entry.position(), entry.mode()))
        });
        let asynchronous = self
            .asynchronous
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                ready_order(entry).map(|order| (order, entry.position(), entry.kind(), index))
            })
            .min_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));

        match (ordered, asynchronous) {
            (Some((order, position, mode)), Some((async_order, async_position, kind, index))) => {
                let import_map_first = mode == ScriptMode::ImportMapInOrder
                    && kind == ScriptKind::Module
                    && position < async_position;
                if !import_map_first && (async_order, async_position) < (order, position) {
                    self.asynchronous.remove(index)
                } else {
                    self.ordered.pop_front()
                }
            }
            (Some(_), None) => self.ordered.pop_front(),
            (None, Some((_, _, _, index))) => self.asynchronous.remove(index),
            (None, None) => None,
        }
    }
}
