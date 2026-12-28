//! A numbered owner can retain a chain of unissued first children. Every
//! edge is reciprocal and traced. Publishing the first child transfers
//! the suffix count to its new weak slot. A mutating splice must publish
//! the endpoint it changes first. Dead chains never require a tree walk.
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
        self.id.get().unwrap_or_else(|| self.issue_id())
    }

    #[cold]
    fn issue_id(&self) -> DomHandle {
        // SAFETY: Only the mutator reaches this method on a borrowed
        // path. No unissued node can have a mutable payload borrow.
        let key = unsafe { &*self.payload.get() }.unissued_owner();
        let mut depth = 0usize;
        let mut cursor = self;
        while cursor.id.get().is_none() {
            // SAFETY: The caller roots the entire light tree while we find
            // the nearest published owner. No writes or safepoints here.
            cursor = unsafe { cursor.edge(Link::Parent).get() }.expect("pending child");
            depth += 1;
        }
        with_arena(key, |arena| {
            let mut owner = cursor.issued();
            for _ in 0..depth {
                owner = arena.export_first(owner).expect("live borrowed tree");
            }
            assert_eq!(self.id.get(), Some(owner));
            owner
        })
    }
}

/// The owner's first unissued child already has a bit in Block::unissued.
/// For every additional binary digit of the deepest suffix on a page, add
/// one 256-bit plane. Single-child pages need no extra allocation.
#[derive(Default)]
pub(super) struct Depths(Box<[Mask]>);

impl Depths {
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

    // Sum depths of the selected owners without looking at dead nodes.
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
    pub(super) fn pending_depth(&self, id: DomHandle) -> usize {
        let (word, mask) = bit(id);
        if self.unissued[word] & mask == 0 {
            return 0;
        }
        1 + self.additional_depth.get(word, mask)
    }

    pub(super) fn pending_deaths(&self, cleared: Mask) -> usize {
        let affected: Mask = std::array::from_fn(|i| self.unissued[i] & cleared[i]);
        let owners = affected
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum::<usize>();
        owners + self.additional_depth.sum(affected)
    }

    /// Each unnumbered record has exactly one owning first-child edge.
    /// Called only for a live source without a safepoint or tree mutation.
    fn pending_chain<'a>(&self, record: &'a HeapNode) -> impl Iterator<Item = &'a HeapNode> {
        let depth = self.pending_depth(record.issued());
        std::iter::successors(Some(record), |&parent| {
            // SAFETY: The source is live. Only traced links are read.
            unsafe { parent.edge(Link::First).get() }
        })
        .skip(1)
        .take(depth)
    }

    pub(super) fn inspect_records(&self, pending: bool, mut visit: impl FnMut(&HeapNode, &Node)) {
        self.inspect(|record, node| {
            visit(record, node);
            if pending && self.pending_page {
                for child in self.pending_chain(record) {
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
    /// deeper chains stores scalar lengths, never untraced object pointers.
    fn set_pending_depth(&mut self, id: DomHandle, depth: usize) {
        let page = id.index() / PAGE;
        let block = self.blocks[page].as_mut().expect("live owner");
        if !block.pending_page {
            self.pending_pages.push(page);
            block.pending_page = true;
        }
        let (word, mask) = bit(id);
        block.additional_depth.store(word, mask, depth - 1);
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
        self.publish_matching_prefixes(|node| {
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
    /// only prefixes needed to reach live wrappers. The reciprocal tree
    /// edges keep each unnumbered child and its numbered owner together.
    pub(super) fn export_pending_wrappers(&mut self) {
        self.publish_matching_prefixes(HeapNode::has_pending_wrapper);
    }

    fn publish_matching_prefixes(&mut self, needs_id: impl Fn(&HeapNode) -> bool) {
        // A published prefix may re-register the suffix on a later page.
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
                // SAFETY: Read the chain before any allocation. If an
                // index page is needed, export_first roots the record.
                let depth = self.blocks[page]
                    .as_ref()
                    .unwrap()
                    .pending_chain(unsafe { root.as_ref() })
                    .enumerate()
                    .filter_map(|(i, node)| needs_id(node).then_some(i + 1))
                    .max()
                    .unwrap_or(0);
                let mut owner = id;
                for _ in 0..depth {
                    let Some(next) = self.export_first(owner) else {
                        break;
                    };
                    owner = next;
                }
            }
        }
    }

    pub(super) fn allocate_unissued(
        &mut self,
        key: u64,
        parent: DomHandle,
        document: DomHandle,
        flags: moli_dom::native::NodeFlags,
        data: moli_dom::native::NodeData,
    ) -> UnsafePtr<HeapNode> {
        let page = parent.index() / PAGE;
        let depth = self.blocks[page]
            .as_ref()
            .expect("staging owner")
            .pending_depth(parent);
        // SAFETY: A synchronous parse uses the registered document's
        // owner and roots the staging tree. The stack handle is linked
        // on return before any allocation, callback or DOM observation.
        let owner = unsafe { Owner::new(key, &API) };
        let payload = Node::unissued(owner, document, flags, data);
        let record =
            unsafe { cppgc::make_garbage_collected(&*self.heap, HeapNode::new(None, payload)) };
        self.set_pending_depth(parent, depth + 1);
        self.numbers.set_unissued(self.numbers.unissued() + 1);
        self.immediate += 1;
        self.allocated += 1;
        record
    }

    /// Called only outside page and edge locks. On a page boundary
    /// protect the *live* child across allocation, but never pin a parent
    /// during a census. Cleared weak records are skipped even before reap.
    pub(super) fn export_first(&mut self, parent: DomHandle) -> Option<DomHandle> {
        let page = parent.index() / PAGE;
        let (word, mask) = bit(parent);
        let depth = self.blocks.get(page)?.as_ref()?.pending_depth(parent);
        if depth == 0 {
            return None;
        }
        let source = self.lookup(parent)?;
        // SAFETY: The live parent has the only outgoing owner edge we
        // permit to identify an unissued child. No safepoint before rooting.
        let child = unsafe { UnsafePtr::new(source.as_ref().edge(Link::First)) }
            .expect("first child still linked");
        let record = unsafe { child.as_ref() };
        assert!(record.id.get().is_none());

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
        }
        // SAFETY: No mutable borrow is possible until the ID exists.
        // Shared text bytes may be borrowed, so initialize only the
        // atomic number, without replacing or moving the payload.
        unsafe { &*record.payload.get() }.publish_id(id);
        record.id.set(Some(id));
        self.blocks[page].as_mut().unwrap().unissued[word] &= !mask;
        if depth > 1 {
            self.set_pending_depth(id, depth - 1);
        }
        self.numbers.set_unissued(self.numbers.unissued() - 1);
        if cfg!(test) || self.gc_stats {
            self.late_issued += 1;
        }
        self.numbers.publish(id);
        Some(id)
    }

    /// An iterator over all nodes may stop after any one result. Never
    /// issue an entire page just to yield a single item. Empty entries
    /// stay in the cursor list until the next exclusive maintenance pass.
    pub(super) fn export_next_pending(&mut self, cursor: &mut usize) -> bool {
        while let Some(&page) = self.pending_pages.get(*cursor / PAGE) {
            let offset = *cursor % PAGE;
            let word = offset / 64;
            let bits =
                self.blocks[page].as_ref().unwrap().unissued[word] & (u64::MAX << (offset % 64));
            if bits == 0 {
                *cursor += 64 - offset % 64;
                continue;
            }
            let slot = word * 64 + bits.trailing_zeros() as usize;
            *cursor += slot - offset + 1;
            if self
                .export_first(DomHandle::new(page * PAGE + slot))
                .is_some()
            {
                return true;
            }
        }
        false
    }

    pub(super) fn export_pending(&mut self) {
        let mut cursor = 0;
        while self.numbers.unissued() != 0 && self.export_next_pending(&mut cursor) {}
    }
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn sparse_depths_grow_with_the_largest_suffix_and_sum_only_cleared_owners() {
        let mut depths = Depths::default();
        let mut selected = Mask::default();
        let mut values = [0usize; PAGE];
        for (index, expected) in values.iter_mut().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            depths.store(word, mask, 0);
            assert!(depths.0.is_empty());
            if index % 3 != 1 {
                selected[word] |= mask;
            }
            *expected = index;
        }
        for (index, &value) in values.iter().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            depths.store(word, mask, value);
            if index == 1 {
                assert_eq!(std::mem::size_of_val(&*depths.0), 32);
            }
        }
        assert_eq!(depths.0.len(), 8);
        for (index, replacement) in [(0, 1024), (63, 0), (64, 3), (127, 0), (255, 1)] {
            let (word, mask) = bit(DomHandle::new(index));
            depths.store(word, mask, replacement);
            values[index] = replacement;
        }
        for (index, &value) in values.iter().enumerate() {
            let (word, mask) = bit(DomHandle::new(index));
            assert_eq!(depths.get(word, mask), value);
        }
        assert_eq!(
            depths.sum(selected),
            members(0, selected)
                .map(|id| values[id.index()])
                .sum::<usize>()
        );
        assert_eq!(depths.sum(Mask::default()), 0);
    }
}
