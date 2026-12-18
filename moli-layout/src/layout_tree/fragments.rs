//! Fragment addresses are scoped to a publication. The initial result uses a
//! single allocation. Reflow can replace one formatting context with a run of
//! any length without moving the following contexts or rewriting their IDs.
use super::{LayoutFragment, MAX_RETAINED_LAYOUT_FRAGMENTS};
use std::ops::{Index, Range};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutFragments {
    pub(crate) base: Vec<LayoutFragment>,
    // Sorted by the owner's original range, in layout order. Empty on the
    // one-shot path. A new run supersedes the last one for the same owner.
    pub(crate) owners: Vec<OwnerFragments>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OwnerFragments {
    pub(crate) original: Range<usize>,
    pub(crate) items: std::sync::Arc<[LayoutFragment]>,
}

impl OwnerFragments {
    pub(crate) fn start(&self) -> usize {
        self.items[0].id.index()
    }
}

impl LayoutFragments {
    pub fn len(&self) -> usize {
        self.owners.iter().fold(self.base.len(), |n, run| {
            n - run.original.len() + run.items.len()
        })
    }

    pub fn is_empty(&self) -> bool {
        self.base.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &LayoutFragment> {
        self.runs().flatten()
    }

    pub(crate) fn runs(&self) -> impl Iterator<Item = &[LayoutFragment]> {
        self.owners
            .iter()
            .map(|r| (r.original.clone(), r.items.as_ref()))
            .chain(std::iter::once((self.base.len()..self.base.len(), &[][..])))
            .scan(0, |cursor, (range, run)| {
                let from = std::mem::replace(cursor, range.end);
                Some([&self.base[from..range.start], run])
            })
            .flatten()
    }

    /// Look up a fragment ID, which can be sparse after a local reflow.
    /// Use iter() for traversal, not integer offsets into the document.
    pub fn get(&self, index: usize) -> Option<&LayoutFragment> {
        if let Some(item) = self.base.get(index) {
            let at = self.owners.partition_point(|r| r.original.end <= index);
            return self
                .owners
                .get(at)
                .is_none_or(|r| r.original.start > index)
                .then_some(item);
        }
        self.owners
            .iter()
            .find_map(|r| r.items.get(index.checked_sub(r.start())?))
    }

    pub(crate) fn slice(&self, range: Range<usize>) -> &[LayoutFragment] {
        if range.end <= self.base.len() {
            return &self.base[range];
        }
        self.owners
            .iter()
            .find_map(|run| {
                let offset = range.start.checked_sub(run.start())?;
                run.items.get(offset..offset + range.len())
            })
            .expect("inline fragments belong to one formatting context")
    }

    pub(crate) fn owner(&self, i: usize) -> (Range<usize>, &[LayoutFragment]) {
        let start = self
            .base
            .partition_point(|f| f.coordinate_space.index() <= i);
        let end =
            start + self.base[start..].partition_point(|f| f.coordinate_space.index() == i + 1);
        let range = start..end;
        let items = self
            .owners
            .binary_search_by_key(&start, |r| r.original.start)
            .ok()
            .filter(|_| start != end)
            .map_or_else(
                || &self.base[range.clone()],
                |at| self.owners[at].items.as_ref(),
            );
        (range, items)
    }

    // Keep dense addresses available for subsequent construction edits.
    // Reuse gaps when an owner changes repeatedly. The admission limit
    // bounds the total live address space of all result runs.
    pub(crate) fn next_start(owners: &[OwnerFragments], count: usize) -> Option<usize> {
        let mut spans = owners
            .iter()
            .map(|r| r.start()..r.start() + r.items.len())
            .collect::<Vec<_>>();
        spans.sort_unstable_by_key(|r| r.start);
        let mut start = MAX_RETAINED_LAYOUT_FRAGMENTS;
        for span in spans {
            if span.start - start >= count {
                break;
            }
            start = span.end;
        }
        (start.checked_add(count)? <= u32::MAX as usize).then_some(start)
    }

    pub(crate) fn run_bytes(owners: &Vec<OwnerFragments>) -> usize {
        owners.capacity() * size_of::<OwnerFragments>()
            + owners
                .iter()
                .map(|r| size_of_val(&*r.items) + 2 * size_of::<usize>())
                .sum::<usize>()
    }
}

impl Index<usize> for LayoutFragments {
    type Output = LayoutFragment;
    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("live fragment address")
    }
}
