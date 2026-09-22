use std::ops::Range;

use crate::{NavigationHistoryEntryKey, SessionHistoryContextId, SessionHistoryEntry};

/// A frame contributes one change when it navigates. Until its next change,
/// all intervening joint steps see the same entry. A gap marks the lifetime
/// of another parent Document or an opaque browser-owned step.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    start: usize,
    entry: Option<SessionHistoryEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FrameHistory {
    pub parent: Option<SessionHistoryContextId>,
    // A live context can have no visible entry after document replacement.
    // Its children may initialize before the parent entry is restored.
    detached: bool,
    changes: Vec<Change>,
    // An attachment or replacement can change the projection without creating
    // a step. Keep the steps this frame actually pushed even while detached.
    pushed_steps: Vec<usize>,
}

impl FrameHistory {
    pub fn entry_at(&self, index: usize) -> Option<&SessionHistoryEntry> {
        let end = self.changes.partition_point(|change| change.start <= index);
        self.changes[..end].last()?.entry.as_ref()
    }

    pub(super) fn entries(
        &self,
        length: usize,
    ) -> impl Iterator<Item = (Range<usize>, &SessionHistoryEntry)> {
        self.changes
            .iter()
            .enumerate()
            .filter_map(move |(i, change)| {
                let end = self.changes.get(i + 1).map_or(length, |next| next.start);
                Some((change.start..end, change.entry.as_ref()?))
            })
    }

    pub fn entry_ranges(
        &self,
        key: &NavigationHistoryEntryKey,
        length: usize,
    ) -> impl Iterator<Item = Range<usize>> {
        self.entries(length)
            .filter_map(move |(range, entry)| (&entry.key == key).then_some(range))
    }

    /// Same-document pushes need only one initial entry in a new child.
    pub fn document_ranges(&self, current: usize, length: usize) -> Option<Vec<Range<usize>>> {
        let document = &self.entry_at(current)?.document;
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (range, entry) in self.entries(length) {
            if &entry.document != document {
                continue;
            }
            if let Some(last) = ranges.last_mut()
                && last.end == range.start
            {
                last.end = range.end;
            } else {
                ranges.push(range);
            }
        }
        Some(ranges)
    }

    /// The caller has already discarded any forward branch. Other frames
    /// continue to use their last entry without appending anything.
    pub fn push(&mut self, index: usize, entry: SessionHistoryEntry) {
        self.detached = false;
        self.pushed_steps.push(index);
        if self.changes.last().and_then(|change| change.entry.as_ref()) != Some(&entry) {
            self.changes.push(Change {
                start: index,
                entry: Some(entry),
            });
        }
    }

    pub fn end_document(&mut self, index: usize) {
        if self
            .changes
            .last()
            .is_some_and(|change| change.entry.is_some())
        {
            self.changes.push(Change {
                start: index,
                entry: None,
            });
        }
    }

    pub fn truncate(&mut self, length: usize) {
        self.changes
            .truncate(self.changes.partition_point(|change| change.start < length));
        self.pushed_steps
            .truncate(self.pushed_steps.partition_point(|&step| step < length));
    }

    pub fn keep_only(&mut self, current: usize) {
        let entry = self.entry_at(current).cloned();
        self.pushed_steps = Vec::new();
        self.changes = Vec::new();
        if let Some(entry) = entry {
            self.changes.push(Change {
                start: 0,
                entry: Some(entry),
            });
        }
    }

    /// Rebuild the sparse projection while retaining the steps this frame pushed.
    pub fn restore<'a>(&mut self, saved: impl Iterator<Item = Option<&'a SessionHistoryEntry>>) {
        let mut changes = Vec::<Change>::new();
        for (start, restored) in saved.enumerate() {
            let entry = restored.or_else(|| self.entry_at(start));
            if changes.last().and_then(|change| change.entry.as_ref()) != entry {
                changes.push(Change {
                    start,
                    entry: entry.cloned(),
                });
            }
        }
        self.changes = changes;
        self.detached = false;
    }

    pub fn detach(&mut self) -> bool {
        self.changes = Vec::new();
        !std::mem::replace(&mut self.detached, true)
    }

    pub fn can_discard(&self) -> bool {
        self.detached && self.pushed_steps.is_empty()
    }

    pub fn pushed_steps(&self) -> &[usize] {
        &self.pushed_steps
    }

    pub fn preserve_changes(&self, prune: &mut [bool]) {
        for change in &self.changes {
            prune[change.start] = false;
        }
    }

    pub fn reindex(&mut self, indices: &[usize], prune: &[bool]) {
        for change in &mut self.changes {
            debug_assert!(!prune[change.start]);
            change.start = indices[change.start];
        }
        self.pushed_steps.retain(|&step| !prune[step]);
        for step in &mut self.pushed_steps {
            *step = indices[*step];
        }
    }

    /// Fill gaps in the parent Document's lifetime without overwriting an
    /// existing entry restored from an earlier visit.
    pub fn attach(&mut self, range: Range<usize>, entry: &SessionHistoryEntry, length: usize) {
        self.detached = false;
        self.edit(range, length, |slot| {
            slot.get_or_insert_with(|| entry.clone());
        });
    }

    /// Replace the shared entry in this chain. Only the ranges that cross
    /// Documents lose their descendant projections.
    pub fn replace(
        &mut self,
        current: usize,
        entry: SessionHistoryEntry,
        length: usize,
    ) -> Vec<Range<usize>> {
        let Some(old) = self.entry_at(current) else {
            self.attach(current..current + 1, &entry, length);
            return Vec::new();
        };
        let key = old.key.clone();
        let mut retired = Vec::new();
        for index in 0..self.changes.len() {
            let Some(old) = self.changes[index].entry.as_ref() else {
                continue;
            };
            if old.key != key {
                continue;
            }
            if old.document != entry.document {
                let end = self
                    .changes
                    .get(index + 1)
                    .map_or(length, |next| next.start);
                retired.push(self.changes[index].start..end);
            }
            self.changes[index].entry = Some(entry.clone());
        }
        self.coalesce();
        retired
    }

    pub fn clear_range(&mut self, range: Range<usize>, length: usize) {
        self.edit(range, length, |slot| *slot = None);
    }

    fn edit(
        &mut self,
        range: Range<usize>,
        length: usize,
        mut update: impl FnMut(&mut Option<SessionHistoryEntry>),
    ) {
        let start = self.split_at(range.start);
        let end = if range.end == length {
            self.changes.len()
        } else {
            self.split_at(range.end)
        };
        for change in &mut self.changes[start..end] {
            update(&mut change.entry);
        }
        self.coalesce();
    }

    fn split_at(&mut self, start: usize) -> usize {
        let index = self.changes.partition_point(|change| change.start < start);
        if self
            .changes
            .get(index)
            .is_none_or(|change| change.start != start)
        {
            let entry = self.changes[..index]
                .last()
                .and_then(|change| change.entry.clone());
            self.changes.insert(index, Change { start, entry });
        }
        index
    }

    fn coalesce(&mut self) {
        self.changes.dedup_by(|a, b| a.entry == b.entry);
        if self
            .changes
            .first()
            .is_some_and(|change| change.entry.is_none())
        {
            self.changes.remove(0);
        }
    }
}
