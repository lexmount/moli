//! Only a synchronous native edit may reuse resolved records. Never put an
//! UnsafePtr in the ID index, a snapshot, or any persistent per-page cache.
use super::*;
use moli_dom::native::oilpan::{AppendCheck, Splice, SpliceChanges, TracedNode, TreeWriter};

type Handle = UnsafePtr<HeapNode>;

impl TracedNode for HeapNode {
    fn id(&self) -> DomHandle {
        self.id
    }

    fn value(&self) -> &Node {
        // SAFETY: a NodeRef is borrowed from the live store. No mutable
        // access to the store is possible during that borrow.
        unsafe { &*self.payload.get() }
    }

    fn follow(&self, link: Link) -> Option<&dyn TracedNode> {
        // SAFETY: The owner DOM borrow protects the root and forbids
        // writes along this path. The returned reference points into the
        // non-moving target, not into the array of strong slots.
        Some(unsafe { self.edge(link).get()? })
    }
}

// Direct-mapped slots are only an optimization for ID-based consumers of
// the same edit (preflight, adoption, host effects). A collision re-resolves
// through the weak index. Store handles, never copies of mutable edge values.
struct Edit {
    key: u64,
    arena: Rc<RefCell<Arena>>,
    slots: RefCell<[Option<(DomHandle, Handle)>; 16]>,
}

scoped_tls::scoped_thread_local!(static EDIT: Edit);

pub(super) fn edit(key: u64, task: &mut dyn FnMut()) {
    if EDIT.is_set() && EDIT.with(|edit| edit.key == key) {
        return task();
    }
    let edit = Edit {
        key,
        arena: owner_arena(key),
        slots: Default::default(),
    };
    // Scoped TLS borrows the stack frame and restores the previous scope on
    // unwind. No arena borrow or edge lock crosses a DOM operation.
    EDIT.set(&edit, task);
}

#[inline]
fn current<R>(key: u64, f: impl FnOnce(Option<&Edit>) -> R) -> R {
    if EDIT.is_set() {
        EDIT.with(|state| f((state.key == key).then_some(state)))
    } else {
        f(None)
    }
}

impl Edit {
    #[inline]
    fn index(id: DomHandle) -> usize {
        // Mix upper bits so corresponding elements in parallel batches
        // (e.g. a set of parents and a set of children) need not collide.
        id.encoded().wrapping_mul(0x9e37_79b9).wrapping_shr(28) as usize
    }

    #[inline]
    fn resolve(&self, id: DomHandle) -> Option<Handle> {
        let mut slots = self.slots.borrow_mut();
        let index = Self::index(id);
        let slot = &mut slots[index];
        if let Some((found, ptr)) = slot
            && *found == id
        {
            // SAFETY: both copies stay on this owner stack. Only live
            // records protected by the tree or a temporary pin enter here.
            return unsafe { UnsafePtr::new(ptr) };
        }
        let record = self.arena.borrow_mut().resolve(id)?;
        // SAFETY: this table lives in the synchronous edit's stack frame.
        *slot = Some((id, unsafe { UnsafePtr::new(&record).unwrap() }));
        Some(record)
    }
}

pub(super) fn protect(key: u64, id: DomHandle) {
    current(key, |state| match state {
        Some(edit) => edit.arena.borrow_mut().protect(id, true),
        None => with_arena(key, |arena| arena.protect(id, true)),
    });
}

pub(super) fn discard(key: u64, id: DomHandle) {
    current(key, |state| {
        if let Some(edit) = state {
            let mut slots = edit.slots.borrow_mut();
            let index = Edit::index(id);
            slots[index] = None;
        }
        with_arena(key, |arena| arena.discard(id));
    });
}

#[inline]
pub(super) fn lookup(key: u64, id: DomHandle) -> Option<Handle> {
    current(key, |state| match state {
        Some(edit) => edit.resolve(id),
        None => with_arena(key, |arena| arena.resolve(id)),
    })
}

/// Parser staging appends have no callbacks or post-insertion lifecycle.
/// Resolve and protect both endpoints once, without setting up an edit cache.
pub(super) fn try_append(
    key: u64,
    parent: DomHandle,
    child: DomHandle,
    check: &AppendCheck<'_>,
) -> Option<SpliceChanges> {
    let arena = owner_arena(key);
    let (parent, child) = {
        let mut records = arena.borrow_mut();
        let parent = records.resolve(parent)?;
        records.protect(child, true);
        (parent, records.lookup(child)?)
    };
    // SAFETY: Both handles are on this stack, protected by the connected
    // tree or a pin. The preflight can only read through its NodeRefs.
    // Neither a payload borrow nor a link borrow crosses the splice.
    let allowed = unsafe {
        check(
            NodeRef::from_traced(parent.as_ref()),
            NodeRef::from_traced(child.as_ref()),
        )
    };
    if !allowed {
        return None;
    }
    let mut writer = Writer {
        state: None,
        arena: &arena,
        detached: true,
    };
    Some(Splice::InsertBefore(None).apply_resolved(&mut writer, parent, child))
}

pub(super) fn splice(
    key: u64,
    parent: DomHandle,
    child: DomHandle,
    change: Splice,
) -> SpliceChanges {
    current(key, |state| {
        let owner;
        let arena = match state {
            Some(edit) => &edit.arena,
            None => {
                owner = owner_arena(key);
                &owner
            }
        };
        // Protect before cutting any incoming link, including for a move
        // where connectedness is unchanged at publication.
        arena.borrow_mut().protect(child, true);
        let detached = matches!(change, Splice::InsertBefore(_));
        change.apply(
            &mut Writer {
                state,
                arena,
                detached,
            },
            parent,
            child,
        )
    })
}

struct Writer<'a> {
    state: Option<&'a Edit>,
    arena: &'a RefCell<Arena>,
    detached: bool,
}

fn store(slot: &mut Member<HeapNode>, target: Option<&Handle>) {
    match target {
        Some(ptr) => slot.set(ptr),
        None => slot.set(&std::ptr::null_mut()),
    }
}

impl TreeWriter for Writer<'_> {
    type Handle = Handle;
    fn resolve(&mut self, id: DomHandle) -> Handle {
        match self.state {
            Some(edit) => edit.resolve(id),
            None => self.arena.borrow_mut().resolve(id),
        }
        .expect("validated splice endpoint")
    }

    fn follow(&self, from: &Handle, link: Link) -> Option<Handle> {
        // SAFETY: all handles stay on the stack for this non-reentrant splice.
        unsafe { UnsafePtr::new(from.as_ref().edge(link)) }
    }

    fn set(&mut self, from: &Handle, link: Link, to: Option<&Handle>) -> DomHandle {
        // SAFETY: No allocation or JS during the splice. All writes use
        // Member::set and the same lock as the tracing visitor.
        let record = unsafe { from.as_ref() };
        if matches!(link, Link::Parent) {
            // Fragment children were reached through strong sibling links,
            // without resolving each ID. Publish every changed owner before
            // dropping the fragment's incoming links, even on disconnected moves.
            self.arena.borrow_mut().protect(record.id, true);
        }
        store(&mut record.edges.lock().tree[link as usize], to);
        record.id
    }

    fn reparent(
        &mut self,
        child: &Handle,
        parent: Option<&Handle>,
        prev: Option<&Handle>,
        next: Option<&Handle>,
    ) {
        // SAFETY: The child was protected before the splice. Only these
        // three slots change together. Acquire the trace lock once.
        let mut edges = unsafe { child.as_ref() }.edges.lock();
        store(&mut edges.tree[Link::Parent as usize], parent);
        // Insertions start with an unlinked child. No barrier is needed
        // for a sibling slot that remains empty.
        if !self.detached || prev.is_some() {
            store(&mut edges.tree[Link::Previous as usize], prev);
        }
        if !self.detached || next.is_some() {
            store(&mut edges.tree[Link::Next as usize], next);
        }
    }
}
