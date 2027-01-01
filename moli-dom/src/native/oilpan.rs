//! The live owner can replace value storage with a traced heap. No pointer to
//! that heap is carried into a cloned DOM or an individual cloned node.
use super::Element;
pub use super::access::{Splice, SpliceChanges, TracedNode, TreeWriter, next_in_subtree};
use super::{NATIVE_DOM_NODE_CHUNK_CAPACITY as PAGE, NativeNodeId as Id, Node, NodeRef};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum Link {
    Parent,
    First,
    Last,
    Previous,
    Next,
    Document,
}

pub const LINKS: [Link; 6] = [
    Link::Parent,
    Link::First,
    Link::Last,
    Link::Previous,
    Link::Next,
    Link::Document,
];

/// A synchronous, read-only preflight. Both borrows end before any link is
/// changed and cannot be returned or saved by the caller.
#[doc(hidden)]
pub type AppendCheck<'a> = dyn for<'dom> Fn(NodeRef<'dom>, NodeRef<'dom>) -> bool + 'a;

/// A stack-scoped insertion point in a fresh, unpublished fragment.
/// The renderer holds the actual records. The tokenizer never sees a
/// managed pointer and closing a tag follows the traced parent edge.
#[doc(hidden)]
pub trait FragmentCursor {
    /// A fresh ordinary child never needs to export the identities of
    /// either adjacent endpoint to the parser.
    fn append_new(
        &mut self,
        document: Id,
        flags: super::NodeFlags,
        data: super::NodeData,
        descend: bool,
        indexed: bool,
    );
    fn ascend(&mut self);
    /// Seal any open descendant counts before the test-only snapshot.
    fn prepare_snapshot(&self);
}

/// A forward iterator can pause between publishing two adjacent children.
/// Keep a stable public ID, never a pointer into a movable or cleared page.
#[derive(Default, Debug, Clone, Copy)]
#[doc(hidden)]
pub struct PendingCursor {
    pub slot: usize,
    pub previous: Option<Id>,
}

pub type FragmentBuild<'a> = dyn FnMut(&mut dyn FragmentCursor) + 'a;

/// A negative check for a set of local names. Collisions and names of
/// retired elements only cause extra exact checks, never a positive match.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ElementNameFilter(u64);

impl ElementNameFilter {
    fn bit(name: &html5ever::LocalName) -> u64 {
        // Static atoms already have a precomputed hash. Inline atoms pack
        // the bytes directly, so fold in the first character as well.
        let hash = name.get_hash();
        1u64.rotate_left((hash ^ (hash >> 8)) as u32)
    }

    pub(super) fn insert_name(&mut self, name: &str) {
        self.0 |= Self::bit(&html5ever::LocalName::from(name));
    }

    pub fn insert(&mut self, element: &Element) {
        self.0 |= Self::bit(element.local_name_atom());
    }

    pub(super) fn may_contain(self, element: &Element) -> bool {
        self.0 != 0 && self.0 & Self::bit(element.local_name_atom()) != 0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// Element inspections read live entries without acquiring temporary roots.
/// Only an index being built can require new handles. Named queries also
/// observe unindexed names in order to cache misses without a second scan.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ElementInspection<'a> {
    Registered(Option<ElementNameFilter>),
    Count,
    Named(&'a str, &'a str),
    All,
}

pub type ElementVisitor<'a> = dyn FnMut(Option<Id>, &Element) + 'a;

/// The renderer implements these operations against its thread-local owner.
/// Only scalar IDs and function pointers can escape into ordinary DOM values.
pub struct NodeHeap {
    pub numbers: fn(u64) -> Arc<LiveNumbers>,
    pub export_pending: fn(u64),
    pub export_next_pending: fn(u64, &mut PendingCursor) -> bool,
    pub readable_pending: fn(u64) -> usize,
    pub lookup: fn(u64, Id) -> *mut Node,
    pub insert: fn(u64, Node),
    pub build_fragment: fn(u64, Id, &mut FragmentBuild<'_>),
    pub links: fn(u64, Id) -> [Option<Id>; 6],
    /// Weak IDs already absent from lookup but not yet retired by the owner.
    /// No pins, script or mutating cleanup during this query.
    pub pending_clears: fn(u64) -> Option<Arc<RetiredNodes>>,
    pub copy_page: fn(u64, usize, &mut dyn FnMut(Node)),
    pub inspect_elements: fn(u64, ElementInspection<'_>, &mut ElementVisitor<'_>),
    pub may_have_registered_name: fn(u64, ElementNameFilter) -> bool,
    pub has_page: fn(u64, usize) -> bool,
    pub read: fn(u64, Id, Link) -> Option<Id>,
    pub write: fn(u64, Id, Link, Option<Id>),
    /// One additional outgoing edge for a host, a hosted fragment or a
    /// document with an inert template document. Never a light-tree link.
    pub associate: fn(u64, Id, Id),
    pub changed_scope: fn(u64, Id),
    pub discard: fn(u64, Id),
    pub resolve: fn(u64, Id) -> Option<*const dyn TracedNode>,
    pub splice: fn(u64, Id, Id, Splice<'_>) -> SpliceChanges,
    pub try_append: fn(u64, Id, Id, &AppendCheck<'_>) -> Option<SpliceChanges>,
    pub edit: fn(u64, &mut dyn FnMut()),
}

#[derive(Clone, Copy)]
pub struct Owner {
    key: u64,
    api: &'static NodeHeap,
}

impl std::fmt::Debug for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Owner").field(&self.key).finish()
    }
}

impl Owner {
    /// # Safety
    /// The key must identify one owner on this thread for the entire lifetime
    /// of the live store. Lookup must return either null or the stable, pinned
    /// address of that ID's unique payload. It may be invalidated only with
    /// exclusive access to the store. Foreign threads must reject access.
    /// Resolve must protect the starting record for the whole DOM borrow.
    /// Strong edges keep the reachable records stable until the next edit.
    /// Build_fragment runs exactly once and protects the staging root
    /// throughout the callback. The cursor owns its insertion point until
    /// it is dropped. No payload borrow or edge lock may span an allocation.
    /// Cursor operations, splice and try_append must not invoke script.
    /// The latter must run the check before changing any link, and may
    /// commit only if it returns true. Edit must execute
    /// its argument once, synchronously, without retaining any handles.
    pub unsafe fn new(key: u64, api: &'static NodeHeap) -> Self {
        Self { key, api }
    }

    pub(super) fn key(self) -> u64 {
        self.key
    }

    pub(super) fn resolve(&self, id: Id) -> Option<&dyn TracedNode> {
        let ptr = (self.api.resolve)(self.key, id)?;
        // SAFETY: Only the live store calls this with a shared borrow of the
        // owner. The entire reachable path remains traced until it ends.
        Some(unsafe { &*ptr })
    }

    pub(super) fn splice(self, parent: Id, child: Id, change: Splice<'_>) -> SpliceChanges {
        (self.api.splice)(self.key, parent, child, change)
    }

    pub(super) fn try_append(
        self,
        parent: Id,
        child: Id,
        check: &AppendCheck<'_>,
    ) -> Option<SpliceChanges> {
        (self.api.try_append)(self.key, parent, child, check)
    }

    pub(super) fn get(&self, id: Id) -> *mut Node {
        (self.api.lookup)(self.key, id)
    }

    pub(super) fn insert(&self, node: Node) {
        (self.api.insert)(self.key, node);
    }

    pub(super) fn build_fragment(self, root: Id, build: &mut FragmentBuild<'_>) {
        (self.api.build_fragment)(self.key, root, build);
    }

    pub(super) fn links(self, id: Id) -> [Option<Id>; 6] {
        (self.api.links)(self.key, id)
    }

    pub(super) fn inspect_elements(
        self,
        selection: ElementInspection<'_>,
        visit: &mut ElementVisitor<'_>,
    ) {
        (self.api.inspect_elements)(self.key, selection, visit);
    }

    pub(super) fn has_page(self, page: usize) -> bool {
        (self.api.has_page)(self.key, page)
    }

    pub(super) fn may_have_registered_name(self, local_name: &str) -> bool {
        let mut filter = ElementNameFilter::default();
        filter.insert_name(local_name);
        (self.api.may_have_registered_name)(self.key, filter)
    }

    pub(super) fn read(self, id: Id, link: Link) -> Option<Id> {
        (self.api.read)(self.key, id, link)
    }

    pub(super) fn write(self, id: Id, link: Link, target: Option<Id>) {
        (self.api.write)(self.key, id, link, target);
    }

    pub(super) fn associate(self, id: Id, target: Id) {
        (self.api.associate)(self.key, id, target);
    }

    pub(super) fn discard(self, id: Id) {
        (self.api.discard)(self.key, id);
    }

    pub(super) fn changed_scope(self, id: Id) {
        (self.api.changed_scope)(self.key, id);
    }
}

impl super::NativeDom {
    pub(super) fn edit_owner(&self) -> Option<Owner> {
        self.nodes.live.as_ref().map(|live| live.owner)
    }
}

// Internal only. Return owned effects, never a borrowed node or a GC handle.
pub(super) fn edit<R>(owner: Option<Owner>, operation: impl FnOnce() -> R) -> R {
    let Some(owner) = owner else {
        return operation();
    };
    let mut task = Some(operation);
    let mut result = None;
    (owner.api.edit)(owner.key, &mut || {
        result = Some(task.take().expect("one synchronous edit")());
    });
    result.expect("owner must execute the edit")
}

type Chunks = Arc<Vec<Option<Arc<Vec<Node>>>>>;

#[derive(Debug, Default)]
struct SnapshotCache {
    chunks: Chunks,
    valid: bool,
    pending: Option<Arc<RetiredNodes>>,
}

impl SnapshotCache {
    // Each observation includes all outstanding deaths. Merge the two
    // ordered runs so subsequent GCs preserve previously rebuilt pages.
    fn invalidate_clears(&mut self, dead: &RetiredNodes) {
        let prior = self.pending.take();
        let mut seen = prior
            .as_deref()
            .map_or(&[][..], |batch| batch.pages.as_slice());
        for page in &dead.pages {
            while seen.first().is_some_and(|old| old.0 < page.0) {
                seen = &seen[1..];
            }
            if seen.first() != Some(page) {
                self.invalidate_page(page.0);
            }
        }
    }

    fn invalidate_page(&mut self, page: usize) {
        self.valid = false;
        if self.chunks.get(page).is_some_and(Option::is_some) {
            Arc::make_mut(&mut self.chunks)[page] = None;
        }
    }
}

/// One watermark shared by the registered owner and live value store.
/// All changes occur on the owner thread. A late ID never overwrites a
/// retired number, and its issuance leaves tree order unchanged.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct LiveNumbers {
    issued: std::sync::atomic::AtomicUsize,
    unissued: std::sync::atomic::AtomicUsize,
}

impl LiveNumbers {
    pub fn new(issued: usize) -> Self {
        Self {
            issued: issued.into(),
            unissued: Default::default(),
        }
    }

    #[inline]
    pub fn issued(&self) -> usize {
        self.issued.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn publish(&self, id: Id) {
        assert_eq!(self.issued(), id.index());
        self.issued
            .store(id.index() + 1, std::sync::atomic::Ordering::Relaxed);
    }

    #[inline]
    pub fn unissued(&self) -> usize {
        self.unissued.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_unissued(&self, count: usize) {
        self.unissued
            .store(count, std::sync::atomic::Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(super) struct Live {
    pub(super) owner: Owner,
    pub(super) numbers: Arc<LiveNumbers>,
    // Lazily export value-only snapshots. A mutation invalidates just its
    // chunk. A snapshot retained across a mutation owns the old values.
    snapshot: parking_lot::Mutex<SnapshotCache>,
}

impl Live {
    pub(super) fn new(owner: Owner) -> Self {
        Self {
            owner,
            numbers: (owner.api.numbers)(owner.key),
            snapshot: Default::default(),
        }
    }

    pub(super) fn export_pending(&self) {
        if self.numbers.unissued() != 0 {
            (self.owner.api.export_pending)(self.owner.key);
        }
    }

    pub(super) fn export_next_pending(&self, cursor: &mut PendingCursor) -> bool {
        self.numbers.unissued() != 0 && (self.owner.api.export_next_pending)(self.owner.key, cursor)
    }

    pub(super) fn readable_pending(&self) -> usize {
        if self.numbers.unissued() == 0 {
            return 0;
        }
        (self.owner.api.readable_pending)(self.owner.key)
    }

    pub(super) fn changed(&mut self, index: usize) {
        self.snapshot.get_mut().invalidate_page(index / PAGE);
    }

    /// A fragment starts empty. Every changed node except the root was
    /// appended at or after `first`. Drop that cached suffix, including
    /// its possibly partial first page. The common case after the first
    /// append is an already empty suffix. Check on each append so even an
    /// intervening snapshot or a partially unwound build remains sound.
    pub(super) fn changed_fragment(&mut self, root: Id, first: usize) {
        let cache = self.snapshot.get_mut();
        cache.invalidate_page(root.index() / PAGE);
        let page = first / PAGE;
        if cache.chunks.len() > page {
            Arc::make_mut(&mut cache.chunks).truncate(page);
        }
    }

    pub(super) fn pending_clears(&self) -> Option<Arc<RetiredNodes>> {
        (self.owner.api.pending_clears)(self.owner.key)
    }

    pub(super) fn snapshot(&self, len: usize) -> (Chunks, usize) {
        let pending = self.pending_clears();
        let count = pending.as_ref().map_or(0, |dead| dead.len());
        let mut state = self.snapshot.lock();
        // A GC may have invalidated a cached chunk between two reads.
        // Preserve sharing on unaffected pages and on repeated exports.
        if let Some(dead) = &pending
            && state
                .pending
                .as_ref()
                .is_none_or(|seen| !Arc::ptr_eq(seen, dead))
        {
            state.invalidate_clears(dead);
        }
        state.pending = pending;
        let SnapshotCache {
            chunks: cached,
            valid,
            ..
        } = &mut *state;
        if *valid {
            return (cached.clone(), count);
        }
        let pages = len.div_ceil(PAGE);
        if cached.len() < pages {
            Arc::make_mut(cached).resize_with(pages, || None);
        }
        for page in 0..pages {
            if cached[page].is_some() {
                continue;
            }
            let start = page * PAGE;
            let end = (start + PAGE).min(len);
            let mut values = Vec::new();
            (self.owner.api.copy_page)(self.owner.key, page, &mut |node| {
                if values.is_empty() {
                    values.reserve_exact(end - start);
                }
                while values.len() < node.id().index() - start {
                    values.push(Node::tombstone(Id::new(start + values.len())));
                }
                values.push(node);
            });
            if !values.is_empty() || end - start < PAGE {
                while values.len() < end - start {
                    values.push(Node::tombstone(Id::new(start + values.len())));
                }
                Arc::make_mut(cached)[page] = Some(Arc::new(values));
            }
        }
        *valid = true;
        (cached.clone(), count)
    }
}

/// The node heap and the snapshot cache use the same ID pages.
pub type PageMask = [u64; PAGE / 64];

pub fn page_members(page: usize, mask: PageMask) -> impl Iterator<Item = Id> {
    mask.into_iter()
        .enumerate()
        .flat_map(move |(word, mut bits)| {
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let id = Id::new(page * PAGE + word * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
                Some(id)
            })
        })
}

/// Cleared IDs from one maintenance pass, in allocation order. Keep a mask
/// only for pages that lost nodes. Neither holes in the ID space nor the
/// number of surviving nodes increase the size of the batch.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RetiredNodes {
    pages: Vec<(usize, PageMask)>,
    count: usize,
}

impl RetiredNodes {
    pub fn push_page(&mut self, page: usize, mask: PageMask) {
        if mask == PageMask::default() {
            return;
        }
        assert!(self.pages.last().is_none_or(|&(last, _)| last < page));
        self.count += mask
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum::<usize>();
        self.pages.push((page, mask));
    }

    /// Explicit deletion outside the managed heap can supply tree order.
    pub fn from_ids(ids: &[Id]) -> Self {
        let mut ids = ids.to_vec();
        ids.sort_unstable_by_key(|id| id.index());
        let mut batch = Self::default();
        for group in ids.chunk_by(|a, b| a.index() / PAGE == b.index() / PAGE) {
            let mut mask = PageMask::default();
            for id in group {
                mask[id.index() % PAGE / 64] |= 1 << (id.index() % 64);
            }
            batch.push_page(group[0].index() / PAGE, mask);
        }
        batch
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    pub fn contains(&self, id: Id) -> bool {
        let page = id.index() / PAGE;
        let Ok(index) = self.pages.binary_search_by_key(&page, |&(page, _)| page) else {
            return false;
        };
        let word = self.pages[index].1[id.index() % PAGE / 64];
        word & (1 << (id.index() % 64)) != 0
    }

    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.pages
            .iter()
            .flat_map(|&(page, mask)| page_members(page, mask))
    }

    /// The registration bitmap can end in the middle of a page or before
    /// the first cleared ID when no wrapper has been created for those nodes.
    pub fn clear_bits(&self, registrations: &mut [u64]) {
        for &(page, mask) in &self.pages {
            let Some(words) = registrations.get_mut(page * mask.len()..) else {
                break;
            };
            for (word, retired) in words.iter_mut().zip(mask) {
                *word &= !retired;
            }
        }
    }
}

impl super::NativeDom {
    /// The managed heap already cleared these weak slots. Explicit private
    /// deletions still call owner.discard to unlink a live slot. Here we
    /// only invalidate affected snapshot pages and advance storage counters.
    pub(super) fn reap_oilpan_nodes(&mut self, dead: &RetiredNodes) {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let nodes = &mut self.nodes;
        let live = nodes
            .live
            .as_mut()
            .expect("reaping requires a live node heap");
        live.snapshot.get_mut().invalidate_clears(dead);
        nodes.retired += dead.len();
        nodes.write_revision = nodes.write_revision.wrapping_add(dead.len() as u64);
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::{Id, PAGE, PageMask, RetiredNodes, SnapshotCache};
    use std::sync::Arc;

    #[test]
    fn successive_weak_observations_only_invalidate_changed_pages() {
        let chunk = Arc::new(Vec::new());
        let mut cache = SnapshotCache {
            chunks: Arc::new(vec![Some(chunk.clone()); 5]),
            valid: true,
            pending: Some(Arc::new(RetiredNodes::from_ids(
                &[0, PAGE * 2, PAGE * 4].map(Id::new),
            ))),
        };
        let next =
            RetiredNodes::from_ids(&[0, PAGE, PAGE * 2, PAGE * 2 + 1, PAGE * 4].map(Id::new));
        cache.invalidate_clears(&next);
        assert!(!cache.valid);
        assert!(cache.pending.is_none());
        for page in [0, 3, 4] {
            assert!(Arc::ptr_eq(cache.chunks[page].as_ref().unwrap(), &chunk));
        }
        for page in [1, 2] {
            assert!(cache.chunks[page].is_none());
        }
        cache.pending = Some(Arc::new(next));
        cache.valid = true;
        let prior = cache.pending.clone().unwrap();
        cache.invalidate_clears(&prior);
        assert!(cache.valid);
    }

    #[test]
    fn sparse_deaths_keep_only_affected_pages_and_clear_partial_registration_words() {
        let far = 1_000_000 * PAGE;
        let ids = [far + 1, 256, 65, 63, 64, 255, 65, 320, far + 255].map(Id::new);
        let dead = RetiredNodes::from_ids(&ids);
        assert_eq!(dead.pages.len(), 3);
        assert_eq!(dead.len(), 8);
        assert!(
            dead.ids()
                .map(Id::index)
                .eq([63, 64, 65, 255, 256, 320, far + 1, far + 255])
        );
        for id in ids {
            assert!(dead.contains(id));
        }
        for other in [0, 62, 66, 254, 257, 319, 321, 512, far, far + 256] {
            assert!(!dead.contains(Id::new(other)));
        }
        let mut registrations = [u64::MAX; 5];
        dead.clear_bits(&mut registrations);
        assert_eq!(
            registrations,
            [u64::MAX >> 1, !3, u64::MAX, u64::MAX >> 1, !1]
        );
    }

    #[test]
    fn dense_deaths_preserve_unaffected_pages() {
        let mut dead = RetiredNodes::default();
        dead.push_page(0, PageMask::default());
        assert!(dead.is_empty());
        for page in 1..=128 {
            dead.push_page(page, [u64::MAX; PAGE / 64]);
        }
        assert_eq!(dead.len(), 128 * PAGE);
        assert!(dead.ids().map(Id::index).eq(PAGE..129 * PAGE));
        let mut registrations = vec![u64::MAX; 130 * PAGE / 64];
        dead.clear_bits(&mut registrations);
        for (page, words) in registrations.chunks(PAGE / 64).enumerate() {
            let expected = if page == 0 || page == 129 {
                u64::MAX
            } else {
                0
            };
            assert!(words.iter().all(|word| *word == expected));
        }
    }
}
