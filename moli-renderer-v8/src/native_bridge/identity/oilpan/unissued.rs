//! A fresh first Text is identified by its real traced edge until a
//! numeric consumer needs a handle. Only its parent has a weak slot.
//! That edge cannot be removed before publication. No alias outside
//! this graph may retain an unnumbered object independently.
use super::*;

impl HeapNode {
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
        let parent = unsafe { self.edge(Link::Parent).get() }
            .expect("unissued text must have a parent")
            .issued();
        with_arena(key, |arena| {
            arena
                .export_first(parent, Some(self))
                .expect("live borrowed tree")
        })
    }
}

impl Arena {
    pub(super) fn allocate_unissued(
        &mut self,
        key: u64,
        parent: DomHandle,
        document: DomHandle,
        flags: moli_dom::native::NodeFlags,
        data: moli_dom::native::NodeData,
    ) -> UnsafePtr<HeapNode> {
        let page = parent.index() / PAGE;
        let (word, mask) = bit(parent);
        let block = self.blocks[page].as_mut().expect("staging parent");
        assert_eq!(block.unissued[word] & mask, 0);
        // SAFETY: A synchronous parse uses the registered document's
        // owner and roots the staging tree. The stack handle is linked
        // on return before any allocation, callback or DOM observation.
        let owner = unsafe { Owner::new(key, &API) };
        let payload = Node::unissued(owner, document, flags, data);
        let record =
            unsafe { cppgc::make_garbage_collected(&*self.heap, HeapNode::new(None, payload)) };
        if !block.pending_page {
            self.pending_pages.push(page);
            block.pending_page = true;
        }
        block.unissued[word] |= mask;
        self.numbers.set_unissued(self.numbers.unissued() + 1);
        self.immediate += 1;
        self.allocated += 1;
        record
    }

    /// Called only outside page and edge locks. On a page boundary
    /// protect the *live* child across allocation, but never pin a parent
    /// during a census. Cleared weak records are skipped even before reap.
    pub(super) fn export_first(
        &mut self,
        parent: DomHandle,
        expected: Option<&HeapNode>,
    ) -> Option<DomHandle> {
        let page = parent.index() / PAGE;
        let (word, mask) = bit(parent);
        if self.blocks.get(page)?.as_ref()?.unissued[word] & mask == 0 {
            return None;
        }
        let source = self.lookup(parent)?;
        // SAFETY: The live parent has the only outgoing owner edge we
        // permit to identify unissued text. No safepoint before rooting.
        let child = unsafe { UnsafePtr::new(source.as_ref().edge(Link::First)) }
            .expect("first text still linked");
        let record = unsafe { child.as_ref() };
        assert!(record.id.get().is_none());
        assert!(expected.is_none_or(|node| std::ptr::eq(node, record)));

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
        // SAFETY: No mutable borrow is possible until the ID exists.
        // Shared text bytes may be borrowed, so initialize only the
        // atomic number, without replacing or moving the payload.
        unsafe { &*record.payload.get() }.publish_id(id);
        record.id.set(Some(id));
        self.blocks[page].as_mut().unwrap().unissued[word] &= !mask;
        self.numbers.set_unissued(self.numbers.unissued() - 1);
        if cfg!(test) || self.gc_stats {
            self.late_issued += 1;
        }
        self.numbers.publish(id);
        Some(id)
    }

    pub(super) fn unissued_text_stats(&self) -> (usize, usize) {
        let mut count = 0;
        let mut bytes = 0;
        for &page in &self.pending_pages {
            let block = self.blocks[page].as_ref().unwrap();
            for parent in members(page, block.unissued) {
                let Some(source) = self.lookup(parent) else {
                    continue;
                };
                // SAFETY: No allocation, script or mutation between the
                // weak read and the end of this borrowed inspection.
                let text = unsafe { source.as_ref().edge(Link::First).get() }.unwrap();
                count += 1;
                bytes += unsafe { &*text.payload.get() }.data_value().unwrap().len();
            }
        }
        (count, bytes)
    }

    /// An iterator over all nodes may stop after any one result. Never
    /// issue an entire page just to yield a single item. Empty entries
    /// stay in the cursor list until the next exclusive maintenance pass.
    pub(super) fn export_next_text(&mut self, cursor: &mut usize) -> bool {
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
                .export_first(DomHandle::new(page * PAGE + slot), None)
                .is_some()
            {
                return true;
            }
        }
        false
    }

    pub(super) fn export_texts(&mut self) {
        let mut cursor = 0;
        while self.numbers.unissued() != 0 && self.export_next_text(&mut cursor) {}
    }
}
