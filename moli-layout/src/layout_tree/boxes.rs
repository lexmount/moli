//! Dense local geometry and the document-coordinate view exposed to callers.

use std::{
    fmt,
    ops::{Deref, DerefMut, Index, IndexMut},
    sync::{Arc, OnceLock},
};

use super::hit_index::HitIndex;
use super::{FrozenCoordinateSpace, FrozenLayoutBox, LayoutOutputBoxId, LayoutPoint};

/// A publication's dense boxes. Public borrows include the current document
/// origin. Internal algorithms needing only box-local data may skip that work.
pub struct FrozenLayoutBoxes<N> {
    records: Vec<FrozenLayoutBox<N>>,
    translations: Translations,
    pub(super) hit_index: HitIndex,
    materialized: bool,
    borrowed: OnceLock<Box<BorrowedBoxes<N>>>,
}

/// Sorted by numeric parent. Readers and the next staged update share one
/// immutable directory until a group joins or leaves the publication.
#[derive(Clone, Default)]
pub(crate) struct Translations(Arc<[BranchTranslation]>);

impl Translations {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[inline]
    pub(crate) fn get(&self, parent: LayoutOutputBoxId) -> Option<&BranchTranslation> {
        let i = self.0.binary_search_by_key(&parent, |t| t.parent).ok()?;
        Some(&self.0[i])
    }

    pub(crate) fn unchanged(&self, previous: &Self) -> bool {
        Arc::ptr_eq(&self.0, &previous.0)
    }

    pub(crate) fn updated(
        &self,
        mut added: Vec<BranchTranslation>,
        removed: &std::collections::HashSet<usize>,
    ) -> Self {
        if added.is_empty() && removed.is_empty() {
            return self.clone();
        }
        added.extend(
            self.0
                .iter()
                .filter(|t| !removed.contains(&t.parent.index()))
                .copied(),
        );
        added.sort_unstable_by_key(|t| t.parent);
        Self(added.into())
    }

    pub(crate) fn reservation<N>(&self, count: usize, allocations: usize) -> usize {
        if self.is_empty() {
            return 0;
        }
        FrozenLayoutBoxes::<N>::borrow_budget(count, allocations)
            .saturating_add(HitIndex::reservation(count))
            .saturating_add(size_of_val(&*self.0))
            .saturating_add(2 * size_of::<usize>())
    }
}

/// The baseline parent placement is kept across repeated moves.
/// Its direct children are leaves whose local placements are unchanged.
#[derive(Clone, Copy)]
pub(crate) struct BranchTranslation {
    pub(crate) parent: LayoutOutputBoxId,
    baseline: LayoutPoint,
}

impl BranchTranslation {
    pub(crate) fn new<N>(parent: &FrozenLayoutBox<N>) -> Option<Self> {
        let space = parent.coordinate_space;
        let [a, b, c, d, _, _] = space.local_to_viewport.coefficients;
        (space.local_to_viewport == space.local_to_viewport_ignoring_css_transforms
            && [a, b, c, d] == [1., 0., 0., 1.]
            && space.local_to_viewport.is_finite())
        .then_some(Self {
            parent: parent.id,
            baseline: parent.layout_origin_in_document,
        })
    }

    pub(crate) fn offset<N>(&self, item: &FrozenLayoutBox<N>) -> LayoutPoint {
        debug_assert_eq!(item.layout_parent, Some(self.parent));
        // Group admission verified that subtraction recovers the exact
        // numeric location. Never accumulate deltas across publications.
        let origin = item.layout_origin_in_document;
        LayoutPoint::new(origin.x - self.baseline.x, origin.y - self.baseline.y)
    }
}

impl<N> FrozenLayoutBoxes<N> {
    pub(super) fn new(records: Vec<FrozenLayoutBox<N>>) -> Self {
        Self {
            records,
            translations: Translations::default(),
            hit_index: HitIndex::default(),
            materialized: false,
            borrowed: OnceLock::new(),
        }
    }

    /// Access only local geometry, provenance, and fragment registrations.
    /// Use `origin` or `space` for placement.
    pub(crate) fn local(&self) -> &Vec<FrozenLayoutBox<N>> {
        &self.records
    }

    pub(crate) fn local_mut(&mut self) -> &mut Vec<FrozenLayoutBox<N>> {
        self.borrowed.take();
        &mut self.records
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub fn capacity(&self) -> usize {
        self.records.capacity()
    }

    pub(crate) fn materialized(&self) -> bool {
        self.materialized
    }

    pub(crate) fn translations(&self) -> &Translations {
        &self.translations
    }

    // Invalidate after any late reads of the previous publication and
    // before staged records are drained. A different set of translation
    // groups can change the basis of previously stationary owners.
    pub(crate) fn take_hit_index(
        &mut self,
        next: &Translations,
        staged: &[FrozenLayoutBox<N>],
    ) -> HitIndex {
        if !next.unchanged(&self.translations) {
            return HitIndex::default();
        }
        let mut index = std::mem::take(&mut self.hit_index);
        index.invalidate(staged);
        index
    }

    pub(crate) fn commit_translations(&mut self, translations: Translations, hits: HitIndex) {
        self.borrowed.take();
        self.translations = translations;
        self.hit_index = hits;
    }

    /// A caller can keep references from sparse lookups while also asking
    /// for a contiguous slice. Reserve both representations at admission.
    /// Binary subdivision creates at most one cache node per dense index.
    pub(crate) fn borrow_budget(count: usize, allocations: usize) -> usize {
        count
            .saturating_mul(2 * size_of::<FrozenLayoutBox<N>>() + size_of::<BorrowedEntry<N>>())
            .saturating_add(allocations.saturating_mul(2))
            .saturating_add(size_of::<BorrowedBoxes<N>>())
    }

    pub(super) fn borrow_reservation(&self, allocations: usize) -> usize {
        self.translations.reservation::<N>(self.len(), allocations)
    }

    #[cfg(test)]
    pub(crate) fn cached_bytes(&self) -> usize {
        fn record<N>(item: &FrozenLayoutBox<N>) -> usize {
            size_of::<FrozenLayoutBox<N>>()
                + item.fragments.capacity() * size_of::<super::LayoutFragmentId>()
        }
        fn sparse<N>(entry: &BorrowedEntry<N>) -> usize {
            entry.value.get().map_or(0, |item| record(item))
                + entry
                    .sides
                    .iter()
                    .filter_map(OnceLock::get)
                    .map(|child| size_of::<BorrowedEntry<N>>() + sparse(child))
                    .sum::<usize>()
        }
        self.borrowed.get().map_or(0, |cache| {
            size_of::<BorrowedBoxes<N>>()
                + sparse(&cache.entries)
                + cache
                    .complete
                    .get()
                    .map_or(0, |all| all.iter().map(record).sum::<usize>())
        })
    }

    #[inline]
    pub(super) fn origin(&self, index: usize) -> Option<LayoutPoint> {
        let item = self.records.get(index)?;
        if let Some(branch) = item.layout_parent.and_then(|p| self.translations.get(p)) {
            let delta = branch.offset(item);
            let base = self.records[branch.parent.index()].layout_origin_in_document;
            return Some(LayoutPoint::new(base.x + delta.x, base.y + delta.y));
        }
        Some(item.layout_origin_in_document)
    }

    #[inline]
    pub(super) fn space(&self, index: usize) -> Option<FrozenCoordinateSpace> {
        let item = self.records.get(index)?;
        let mut space = item.coordinate_space;
        if let Some(branch) = item.layout_parent.and_then(|p| self.translations.get(p)) {
            let delta = branch.offset(item);
            let base = self.records[branch.parent.index()].coordinate_space;
            let offset = [f64::from(delta.x), f64::from(delta.y)];
            space.local_to_viewport = base.local_to_viewport.translated_in_viewport(offset);
            space.local_to_viewport_ignoring_css_transforms = base
                .local_to_viewport_ignoring_css_transforms
                .translated_in_viewport(offset);
        }
        Some(space)
    }
}

// A legacy caller can borrow individual boxes and retain references to several
// of them at once. Allocate paths only for those explicit borrows. CSSOM,
// hit testing and paint read the shared mapping without populating this cache.
struct BorrowedBoxes<N> {
    entries: BorrowedEntry<N>,
    complete: OnceLock<Vec<FrozenLayoutBox<N>>>,
}

struct BorrowedEntry<N> {
    sides: [OnceLock<Box<Self>>; 2],
    value: OnceLock<Box<FrozenLayoutBox<N>>>,
}

impl<N> BorrowedEntry<N> {
    fn new() -> Self {
        Self {
            sides: Default::default(),
            value: OnceLock::new(),
        }
    }
}

impl<N: Clone> FrozenLayoutBoxes<N> {
    fn borrowed(&self) -> &BorrowedBoxes<N> {
        self.borrowed.get_or_init(|| {
            Box::new(BorrowedBoxes {
                entries: BorrowedEntry::new(),
                complete: OnceLock::new(),
            })
        })
    }

    fn resolved(&self, index: usize) -> FrozenLayoutBox<N> {
        let mut item = self.records[index].clone();
        item.geometry.layout_origin_in_document = self.origin(index).unwrap();
        item.coordinate_space = self.space(index).unwrap();
        item
    }

    /// Borrowing one box never constructs a complete document-coordinate array.
    pub fn get<I: FrozenBoxIndex<N>>(&self, index: I) -> Option<&I::Output> {
        index.read(self)
    }

    fn at(&self, index: usize) -> Option<&FrozenLayoutBox<N>> {
        let item = self.records.get(index)?;
        if item
            .layout_parent
            .is_none_or(|p| self.translations.get(p).is_none())
        {
            return Some(item);
        }
        let cache = self.borrowed();
        if let Some(all) = cache.complete.get() {
            return all.get(index);
        }
        let mut entry = &cache.entries;
        let (mut start, mut end) = (0usize, self.len());
        loop {
            let middle = start.midpoint(end);
            if middle == index {
                return Some(entry.value.get_or_init(|| Box::new(self.resolved(index))));
            }
            let right = index > middle;
            if right {
                start = middle + 1;
            } else {
                end = middle;
            }
            entry = entry.sides[usize::from(right)].get_or_init(|| Box::new(BorrowedEntry::new()));
        }
    }
}

impl<N: Clone> Deref for FrozenLayoutBoxes<N> {
    type Target = Vec<FrozenLayoutBox<N>>;

    fn deref(&self) -> &Self::Target {
        if self.translations.is_empty() {
            return &self.records;
        }
        let cache = self.borrowed();
        cache
            .complete
            .get_or_init(|| (0..self.len()).map(|i| self.resolved(i)).collect())
    }
}

impl<N: Clone> DerefMut for FrozenLayoutBoxes<N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if !self.translations.is_empty() {
            for i in 0..self.len() {
                let origin = self.origin(i).unwrap();
                let space = self.space(i).unwrap();
                self.records[i].geometry.layout_origin_in_document = origin;
                self.records[i].coordinate_space = space;
            }
            self.commit_translations(Translations::default(), HitIndex::default());
            // Writing an absolute f32 origin can lose low bits of the local
            // placement. Revalidate before sharing this branch again.
            self.materialized = true;
        }
        &mut self.records
    }
}

/// Single-box reads keep the tree sparse. Slice borrows request contiguous
/// storage, so they use the complete document-coordinate representation.
pub trait FrozenBoxIndex<N: Clone>: std::slice::SliceIndex<[FrozenLayoutBox<N>]> {
    fn read(self, boxes: &FrozenLayoutBoxes<N>) -> Option<&Self::Output>;
}

impl<N: Clone> FrozenBoxIndex<N> for usize {
    fn read(self, boxes: &FrozenLayoutBoxes<N>) -> Option<&Self::Output> {
        boxes.at(self)
    }
}

macro_rules! range_index {
    ($($range:ty),*) => {$(
        impl<N: Clone> FrozenBoxIndex<N> for $range {
            fn read(self, boxes: &FrozenLayoutBoxes<N>) -> Option<&Self::Output> {
                boxes.deref().get(self)
            }
        }
    )*}
}
range_index!(
    std::ops::Range<usize>,
    std::ops::RangeFrom<usize>,
    std::ops::RangeFull,
    std::ops::RangeInclusive<usize>,
    std::ops::RangeTo<usize>,
    std::ops::RangeToInclusive<usize>
);

impl<N: Clone, I: FrozenBoxIndex<N>> Index<I> for FrozenLayoutBoxes<N> {
    type Output = I::Output;

    fn index(&self, index: I) -> &Self::Output {
        self.get(index).expect("layout box index out of bounds")
    }
}

impl<N: Clone, I: FrozenBoxIndex<N>> IndexMut<I> for FrozenLayoutBoxes<N> {
    fn index_mut(&mut self, index: I) -> &mut Self::Output {
        &mut self.deref_mut()[index]
    }
}

impl<'a, N: Clone> IntoIterator for &'a FrozenLayoutBoxes<N> {
    type Item = &'a FrozenLayoutBox<N>;
    type IntoIter = std::slice::Iter<'a, FrozenLayoutBox<N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, N: Clone> IntoIterator for &'a mut FrozenLayoutBoxes<N> {
    type Item = &'a mut FrozenLayoutBox<N>;
    type IntoIter = std::slice::IterMut<'a, FrozenLayoutBox<N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<N: Clone> IntoIterator for FrozenLayoutBoxes<N> {
    type Item = FrozenLayoutBox<N>;
    type IntoIter = std::vec::IntoIter<FrozenLayoutBox<N>>;

    fn into_iter(mut self) -> Self::IntoIter {
        std::mem::take(self.deref_mut()).into_iter()
    }
}

impl<N: Clone + fmt::Debug> fmt::Debug for FrozenLayoutBoxes<N> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.deref().fmt(formatter)
    }
}

impl<N: Clone + PartialEq> PartialEq for FrozenLayoutBoxes<N> {
    fn eq(&self, other: &Self) -> bool {
        self.deref() == other.deref()
    }
}
