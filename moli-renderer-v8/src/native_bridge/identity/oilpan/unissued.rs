//! Each unnumbered descendant is charged to its nearest numbered owner.
//! Reciprocal traced links keep a whole branch alive. Publishing one child
//! moves just its branch count to the new slot, leaving siblings untouched.
//! Splices publish their actual endpoints before changing any edge. Weak
//! cleanup uses scalar counts only and never tries to follow dead links.
use super::*;
use moli_dom::native::oilpan::TracedNode;

impl HeapNode {
    /// The active primary realm has installed both directions of the
    /// binding. No V8 access is needed to copy this fact into the index.
    pub(super) fn note_pending_wrapper(&self) {
        debug_assert!(self.id.get().is_none());
        debug_assert!(!self.pending_wrapper.get());
        self.pending_wrapper.set(true);
    }

    #[inline]
    pub(super) fn has_pending_wrapper(&self) -> bool {
        self.pending_wrapper.get()
    }

    /// For installed handles or nonallocating code after an export pass.
    #[inline]
    pub(super) fn issued(&self) -> DomHandle {
        self.id.get().expect("numbered node")
    }

    #[inline]
    pub(super) fn export_id(&self) -> DomHandle {
        count_access!(export_id);
        self.id.get().unwrap_or_else(|| self.issue_id())
    }

    #[cold]
    fn issue_id(&self) -> DomHandle {
        // SAFETY: Only the mutator reaches this method on a borrowed
        // path. No unissued node can have a mutable payload borrow.
        let key = unsafe { &*self.payload.get() }.unissued_owner();
        with_arena(key, |arena| {
            arena.export_path(self).expect("live borrowed tree")
        })
    }

    /// During construction only, before the staging tree is exposed.
    pub(super) fn nearest_owner(&self) -> DomHandle {
        let mut current = self;
        loop {
            if let Some(id) = current.id.get() {
                return id;
            }
            // SAFETY: The rooted staging tree owns every open ancestor.
            current = unsafe { current.edge(Link::Parent).get() }.expect("open parent");
        }
    }

    /// On a normal parse, account for each closed child directly. A
    /// numbered parent already has its count in the weak owner index.
    pub(super) fn include_branch(&self, size: u16) {
        if self.id.get().is_none() {
            let total = self
                .pending_size
                .get()
                .checked_add(size)
                .expect("bounded group");
            self.pending_size.set(total);
        }
    }

    /// Repeating this for an interrupted open path is idempotent.
    /// Numbered children account for their own branches.
    pub(super) fn close_branch(&self) {
        debug_assert!(self.id.get().is_none());
        let mut size = 1u16;
        let mut child = self.pending_after(Link::First);
        while let Some(node) = child {
            size = size
                .checked_add(node.pending_size.get())
                .expect("bounded group");
            child = node.pending_after(Link::Next);
        }
        self.pending_size.set(size);
    }

    /// Read links only while the tree is stable, either on a rooted path
    /// or in a synchronous weak-slot inspection with no safepoint.
    fn pending_after(&self, link: Link) -> Option<&Self> {
        // SAFETY: No edge mutation, script or allocation during this scan.
        let mut node = unsafe { self.edge(link).get() }?;
        while node.id.get().is_some() {
            node = unsafe { node.edge(Link::Next).get() }?;
        }
        Some(node)
    }

    fn pending_descendants(&self) -> impl Iterator<Item = &HeapNode> {
        std::iter::successors(self.pending_after(Link::First), move |&node| {
            if let Some(child) = node.pending_after(Link::First) {
                return Some(child);
            }
            let mut cursor = node;
            loop {
                if let Some(next) = cursor.pending_after(Link::Next) {
                    return Some(next);
                }
                // SAFETY: Every pending branch has reciprocal parent edges.
                cursor = unsafe { cursor.edge(Link::Parent).get() }?;
                if std::ptr::eq(self, cursor) {
                    return None;
                }
            }
        })
    }
}

/// The owner's first unissued descendant already has a bit in Block::unissued.
/// For every additional binary digit of the largest group on a page, add
/// one 256-bit plane. Single-child pages need no extra allocation.
#[derive(Default)]
pub(super) struct Counts(Box<[Mask]>);

impl Counts {
    fn store(&mut self, word: usize, mask: u64, value: usize) {
        let required = (usize::BITS - value.leading_zeros()) as usize;
        if self.0.len() < required {
            let mut planes = vec![Mask::default(); required].into_boxed_slice();
            planes[..self.0.len()].copy_from_slice(&self.0);
            self.0 = planes;
        }
        for (shift, plane) in self.0.iter_mut().enumerate() {
            if value & (1 << shift) == 0 {
                plane[word] &= !mask;
            } else {
                plane[word] |= mask;
            }
        }
    }

    fn get(&self, word: usize, mask: u64) -> usize {
        self.0.iter().rev().fold(0, |value, plane| {
            2 * value + usize::from(plane[word] & mask != 0)
        })
    }

    // Sum counts of the selected owners without looking at dead nodes.
    fn sum(&self, selected: Mask) -> usize {
        self.0.iter().rev().fold(0, |value, plane| {
            let hits = selected
                .iter()
                .zip(plane)
                .map(|(mask, bits)| (mask & bits).count_ones() as usize)
                .sum::<usize>();
            2 * value + hits
        })
    }
}

impl Block {
    pub(super) fn pending_count(&self, id: DomHandle) -> usize {
        let (word, mask) = bit(id);
        if self.unissued[word] & mask == 0 {
            return 0;
        }
        1 + self.additional_count.get(word, mask)
    }

    pub(super) fn pending_deaths(&self, cleared: Mask) -> usize {
        let affected: Mask = std::array::from_fn(|i| self.unissued[i] & cleared[i]);
        let owners = affected
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum::<usize>();
        owners + self.additional_count.sum(affected)
    }

    pub(super) fn inspect_records(&self, pending: bool, mut visit: impl FnMut(&HeapNode, &Node)) {
        self.inspect(|record, node| {
            visit(record, node);
            if pending && self.pending_page && self.pending_count(record.issued()) != 0 {
                for child in record.pending_descendants() {
                    debug_assert!(child.id.get().is_none());
                    // SAFETY: The enclosing inspection has the live page
                    // lock and cannot reenter the DOM or allocate in cppgc.
                    visit(child, unsafe { &*child.payload.get() });
                }
            }
        });
    }
}

impl Arena {
    /// No additional table for the common one-text case. A page with
    /// larger groups stores scalar counts, never untraced object pointers.
    fn set_pending_count(&mut self, id: DomHandle, count: usize) {
        let page = id.index() / PAGE;
        let block = self.blocks[page].as_mut().expect("live owner");
        if !block.pending_page {
            self.pending_pages.push(page);
            block.pending_page = true;
        }
        let (word, mask) = bit(id);
        block.additional_count.store(word, mask, count - 1);
        block.unissued[word] |= mask;
    }

    /// Publish just enough ancestors for the queried element names.
    /// Other names are still reported to the negative-lookup cache; a
    /// read-only count requires neither publication nor temporary pins.
    pub(super) fn publish_index_entries(&mut self, selection: ElementInspection<'_>) {
        if matches!(
            selection,
            ElementInspection::Registered | ElementInspection::Count
        ) {
            return;
        }
        self.publish_matching_paths(|node| {
            let Some(element) = node.data().as_element() else {
                return false;
            };
            match selection {
                ElementInspection::All => true,
                ElementInspection::Named(ns, name) => {
                    element.namespace() == ns && element.local_name() == name
                }
                _ => false,
            }
        });
    }

    /// Called before collecting retiring wrappers into V8 Locals. Resolve
    /// only paths needed to reach live wrappers. The reciprocal tree
    /// edges keep each unnumbered child and its numbered owner together.
    pub(super) fn export_pending_wrappers(&mut self) {
        self.publish_matching_paths(HeapNode::has_pending_wrapper);
    }

    fn publish_matching_paths(&mut self, needs_id: impl Fn(&HeapNode) -> bool) {
        // A published branch can acquire its own slot on a later page.
        // Never revisit it during the same pass.
        let end = self.numbers.issued();
        let pages = self.pending_pages.len();
        for position in 0..pages {
            let page = self.pending_pages[position];
            let mask = self.blocks[page].as_ref().unwrap().unissued;
            for id in members(page, mask) {
                if id.index() >= end {
                    break;
                }
                let Some(root) = self.lookup(id) else {
                    continue;
                };
                // SAFETY: No safepoint during the weak inspection. Publishing
                // a path protects the reciprocal tree across any allocation.
                // Preorder visits an ancestor before its children. Issuing
                // the current node or an ancestor cannot skip an unread peer.
                for node in unsafe { root.as_ref() }.pending_descendants() {
                    if needs_id(node) {
                        self.export_path(node).expect("live reciprocal path");
                    }
                }
            }
        }
    }

    /// A full owner group simply starts a new numbered branch. Even a
    /// fragment wider than 65,535 nodes needs no oversized node header.
    pub(super) fn available_group(&self, owner: DomHandle) -> Option<usize> {
        let count = self.blocks[owner.index() / PAGE]
            .as_ref()
            .expect("staging owner")
            .pending_count(owner);
        (count < usize::from(u16::MAX)).then_some(count)
    }

    pub(super) fn allocate_unissued(
        &mut self,
        key: u64,
        parent: DomHandle,
        count: usize,
        links: &FragmentLinks<'_>,
        flags: moli_dom::native::NodeFlags,
        data: moli_dom::native::NodeData,
    ) -> UnsafePtr<HeapNode> {
        // SAFETY: A synchronous parse uses the registered document's
        // owner and roots the staging tree. The stack handle is linked
        // on return before any allocation, callback or DOM observation.
        let owner = unsafe { Owner::new(key, &API) };
        let payload = Node::unissued(owner, links.document.0, flags, data);
        let record = unsafe {
            cppgc::make_garbage_collected(&*self.heap, HeapNode::new(None, payload, Some(links)))
        };
        self.set_pending_count(parent, count + 1);
        self.numbers.set_unissued(self.numbers.unissued() + 1);
        self.immediate += 1;
        self.allocated += 1;
        record
    }

    fn has_pending(&self, id: DomHandle) -> bool {
        let (word, mask) = bit(id);
        self.blocks[id.index() / PAGE]
            .as_ref()
            .is_some_and(|block| block.unissued[word] & mask != 0)
    }

    /// An edit can expose the numeric IDs of both sides of a gap. Publish
    /// exactly those records before the non-allocating tree writer runs.
    pub(super) fn prepare_removal(&mut self, parent: DomHandle, child: DomHandle) {
        if self.has_pending(parent) {
            self.prepare_edge(child, Link::Previous);
            self.prepare_edge(child, Link::Next);
        }
    }

    pub(super) fn prepare_gap(&mut self, parent: DomHandle, anchor: Option<DomHandle>) {
        if self.has_pending(parent) {
            match anchor {
                Some(next) => self.prepare_edge(next, Link::Previous),
                None => self.prepare_edge(parent, Link::Last),
            }
        }
    }

    pub(super) fn prepare_edge(&mut self, id: DomHandle, link: Link) {
        let Some(source) = self.lookup(id) else {
            return;
        };
        // SAFETY: The mutator holds the tree stable until publication.
        if let Some(node) = unsafe { source.as_ref().edge(link).get() }
            && node.id.get().is_none()
        {
            self.export_path(node).expect("live edit endpoint");
        }
    }

    fn export_path(&mut self, target: &HeapNode) -> Option<DomHandle> {
        debug_assert!(target.id.get().is_none());
        // SAFETY: The owner path is reciprocal. There is no reentry and
        // no GC until export_child protects the entire tree. The temporary
        // vector borrows only ancestors in that tree.
        let mut parent = unsafe { target.edge(Link::Parent).get() }?;
        if let Some(owner) = parent.id.get() {
            return self.export_child(owner, target);
        }
        let mut path = vec![parent];
        let mut owner = loop {
            parent = unsafe { parent.edge(Link::Parent).get() }?;
            if let Some(owner) = parent.id.get() {
                break owner;
            }
            path.push(parent);
        };
        for ancestor in path.into_iter().rev() {
            owner = self.export_child(owner, ancestor)?;
        }
        self.export_child(owner, target)
    }

    /// Called only on a live path outside page and edge locks. A new page
    /// can allocate, so protect the whole tree through the child. Never
    /// pin a weakly cleared owner or promote anything just for a census.
    fn export_child(&mut self, parent: DomHandle, record: &HeapNode) -> Option<DomHandle> {
        let page = parent.index() / PAGE;
        let (word, mask) = bit(parent);
        let count = self.blocks.get(page)?.as_ref()?.pending_count(parent);
        let size = usize::from(record.pending_size.get());
        assert!(size != 0 && size <= count);
        assert!(record.id.get().is_none());
        // SAFETY: The caller resolved a live owner and a direct child on
        // a stable tree. Its incoming edge is still reciprocal, and there
        // has been no safepoint between that resolution and this copy.
        let owner = self.lookup(parent)?;
        let child = unsafe { record.incoming() }?;
        let physical = unsafe { record.edge(Link::Parent).get() }?;
        assert!(std::ptr::eq(physical, unsafe { owner.as_ref() }));

        let id = DomHandle::new(self.numbers.issued());
        let target = id.index() / PAGE;
        let _root = self
            .blocks
            .get(target)
            .is_none_or(Option::is_none)
            .then(|| Persistent::new(&child));
        // SAFETY: The graph owns this heap. No page or edge lock, and no
        // script or callbacks into the DOM during page allocation.
        let block = self.ensure_page(id, unsafe { &*self.heap });
        let (slot_word, slot_bit) = bit(id);
        assert_eq!(block.live[slot_word] & slot_bit, 0);
        block.page().0.lock()[id.index() % PAGE].weak.set(&child);
        block.live[slot_word] |= slot_bit;
        block.detached[slot_word] |= slot_bit;
        // No script or V8 allocation may observe a half-published binding.
        // All later numeric and primary lookups must see the same wrapper.
        if record.pending_wrapper.replace(false) {
            block.wrapped[slot_word] |= slot_bit;
            if record.has_primary_child_list() {
                block.child_lists[slot_word] |= slot_bit;
            }
        }
        // SAFETY: No mutable borrow is possible until the ID exists.
        // Shared text bytes may be borrowed, so initialize only the
        // atomic number, without replacing or moving the payload.
        unsafe { &*record.payload.get() }.publish_id(id);
        record.id.set(Some(id));
        if count == size {
            self.blocks[page].as_mut().unwrap().unissued[word] &= !mask;
        } else {
            self.set_pending_count(parent, count - size);
        }
        if size > 1 {
            self.set_pending_count(id, size - 1);
        }
        self.numbers.set_unissued(self.numbers.unissued() - 1);
        if cfg!(test) || self.gc_stats {
            self.late_issued += 1;
            count_access!(late_id);
        }
        self.numbers.publish(id);
        Some(id)
    }

    /// An iterator may stop after any result, so publish one child and
    /// resume by sibling ID. Scan active pages in ascending ID order:
    /// publication can create new owners on the last page, regardless of
    /// when that page first acquired an unnumbered child.
    pub(super) fn export_next_pending(&mut self, cursor: &mut PendingCursor) -> bool {
        while let Some(&page) = self.active_pages.get(cursor.slot / PAGE) {
            let offset = cursor.slot % PAGE;
            let word = offset / 64;
            let bits =
                self.blocks[page].as_ref().unwrap().unissued[word] & (u64::MAX << (offset % 64));
            if bits == 0 {
                cursor.slot += 64 - offset % 64;
                cursor.previous = None;
                continue;
            }
            let slot = word * 64 + bits.trailing_zeros() as usize;
            if slot != offset {
                cursor.slot += slot - offset;
                cursor.previous = None;
            }
            let owner = DomHandle::new(page * PAGE + slot);
            let (start, link) = match cursor.previous.take() {
                Some(previous) => (previous, Link::Next),
                None => (owner, Link::First),
            };
            // A weakly cleared owner or sibling implies the entire branch
            // has gone away. Do not touch that branch before retirement.
            if let Some(source) = self.lookup(start) {
                // SAFETY: The live source owns its entire tree. No edge
                // changes or safepoints before export_child takes over.
                let child = unsafe { source.as_ref() }
                    .pending_after(link)
                    .expect("pending child");
                let id = self
                    .export_child(owner, child)
                    .expect("live pending branch");
                cursor.previous = Some(id);
                return true;
            }
            cursor.slot += 1;
        }
        false
    }

    pub(super) fn export_pending(&mut self) {
        let mut cursor = PendingCursor::default();
        while self.numbers.unissued() != 0 && self.export_next_pending(&mut cursor) {}
    }
}

#[cfg(test)]
mod count_tests {
    use super::*;

    #[test]
    fn sparse_counts_grow_with_the_largest_group_and_sum_only_cleared_owners() {
        let mut counts = Counts::default();
        let mut selected = Mask::default();
        let mut values = [0usize; PAGE];
        for (index, expected) in values.iter_mut().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            counts.store(word, mask, 0);
            assert!(counts.0.is_empty());
            if index % 3 != 1 {
                selected[word] |= mask;
            }
            *expected = index;
        }
        for (index, &value) in values.iter().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            counts.store(word, mask, value);
            if index == 1 {
                assert_eq!(std::mem::size_of_val(&*counts.0), 32);
            }
        }
        assert_eq!(counts.0.len(), 8);
        for (index, replacement) in [(0, 1024), (63, 0), (64, 3), (127, 0), (255, 1)] {
            let (word, mask) = bit(DomHandle::new(index));
            counts.store(word, mask, replacement);
            values[index] = replacement;
        }
        for (index, &value) in values.iter().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            assert_eq!(counts.get(word, mask), value);
        }
        assert_eq!(
            counts.sum(selected),
            members(0, selected)
                .map(|id| values[id.index()])
                .sum::<usize>()
        );
        assert_eq!(counts.sum(Mask::default()), 0);
    }
}
