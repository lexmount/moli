//! Principal CSS boxes are unique per source within one published CSS tree.

use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::atomic::{AtomicUsize, Ordering};

use hashbrown::HashTable;

use super::{FrozenLayoutBox, LayoutOutputBoxId};

// Tiny trees fit entirely within the local search and need no hash table.
const LOOKAHEAD: usize = 8;

/// Keep only dense IDs in the table. The owning boxes supply the keys, including
/// the equality check on hash collisions. Continuations and proxies have no entry.
#[derive(Default)]
pub(crate) struct PrincipalBoxIndex {
    last: AtomicUsize,
    hashes: RandomState,
    ids: HashTable<LayoutOutputBoxId>,
}

impl PrincipalBoxIndex {
    pub(crate) fn new<N: Copy + Hash>(boxes: &[FrozenLayoutBox<N>], sources: usize) -> Self {
        if boxes.len() <= LOOKAHEAD {
            return Self::default();
        }
        let mut index = Self::with_capacity(sources);
        index.extend(boxes, 0);
        index
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            last: AtomicUsize::new(0),
            hashes: RandomState::new(),
            ids: HashTable::with_capacity(capacity),
        }
    }

    pub(crate) fn allocation_size(&self) -> usize {
        self.ids.allocation_size()
    }

    pub(crate) fn extend<N: Copy + Hash>(&mut self, boxes: &[FrozenLayoutBox<N>], start: usize) {
        if boxes.len() <= LOOKAHEAD {
            return;
        }
        let hash = |id: &LayoutOutputBoxId| {
            self.hashes
                .hash_one(boxes[id.index()].principal_source.unwrap())
        };
        for b in &boxes[start..] {
            if let Some(source) = b.principal_source {
                self.ids
                    .insert_unique(self.hashes.hash_one(source), b.id, hash);
            }
        }
    }

    pub(super) fn find<'a, N: Copy + Eq + Hash>(
        &self,
        boxes: &'a [FrozenLayoutBox<N>],
        source: N,
    ) -> Option<&'a FrozenLayoutBox<N>> {
        // Repeated and consecutive CSSOM reads can skip hashing. The hint may
        // come from another reader or predate a tail edit. Always check the key.
        let start = if boxes.len() <= LOOKAHEAD {
            0
        } else {
            self.last.load(Ordering::Relaxed).min(boxes.len())
        };
        let nearby = boxes[start..].iter().take(LOOKAHEAD).find(|b| {
            #[cfg(test)]
            super::source_query::SOURCE_OUTPUT_BOX_VISITS.with(|n| n.set(n.get() + 1));
            b.principal_source == Some(source)
        });
        if boxes.len() <= LOOKAHEAD {
            return nearby;
        }
        let hit = nearby.or_else(|| {
            let id = self.ids.find(self.hashes.hash_one(source), |id| {
                boxes[id.index()].principal_source == Some(source)
            })?;
            Some(&boxes[id.index()])
        });
        self.last
            .store(hit.map_or(0, |b| b.id.index()), Ordering::Relaxed);
        hit
    }

    /// Reserve a replacement before budget admission only if appending the new
    /// tail might grow the table. Removing old IDs may leave tombstones, so
    /// those slots do not count as spare capacity.
    pub(crate) fn replacement(&self, prefix: usize, total: usize) -> Option<Self> {
        if total <= LOOKAHEAD {
            return Some(Self::default());
        }
        (total - prefix > self.ids.capacity() - self.ids.len()).then(|| Self::with_capacity(total))
    }

    pub(crate) fn remove_tail<N: Copy + Hash>(&mut self, tail: &[FrozenLayoutBox<N>]) {
        for b in tail {
            if let Some(source) = b.principal_source {
                self.ids
                    .find_entry(self.hashes.hash_one(source), |&id| id == b.id)
                    .expect("published principal box")
                    .remove();
            }
        }
    }
}
