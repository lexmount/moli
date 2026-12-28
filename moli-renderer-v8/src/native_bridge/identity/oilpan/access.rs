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
    document: Option<(DomHandle, Handle)>,
    // Only populated by the synchronous fragment builder. The parent
    // edges on the traced tree serve as its stack of open elements.
    fragment_cursor: RefCell<Option<Handle>>,
}

scoped_tls::scoped_thread_local!(static EDIT: Edit);

pub(super) fn edit(key: u64, task: &mut dyn FnMut()) {
    with_edit(key, task)
}

fn with_edit<R>(key: u64, task: impl FnOnce() -> R) -> R {
    if EDIT.is_set() && EDIT.with(|edit| edit.key == key) {
        return task();
    }
    let edit = Edit {
        key,
        arena: owner_arena(key),
        slots: Default::default(),
        document: None,
        fragment_cursor: RefCell::default(),
    };
    // Scoped TLS borrows the stack frame and restores the previous scope on
    // unwind. No arena borrow or edge lock crosses a DOM operation.
    EDIT.set(&edit, task)
}

/// Only scalar identity crosses the call that selects the arena. The
/// actual records are scoped to the callback, outside the parser's heap.
pub(crate) struct FragmentNodes {
    key: Option<u64>,
    document: DomHandle,
}

impl PageScriptHost {
    /// Keep resolved targets of one native invalidation pass on the stack.
    /// The caller must finish before observer delivery or any script entry.
    pub(crate) fn with_native_mutation_nodes<R>(&mut self, task: impl FnOnce(&mut Self) -> R) -> R {
        let Some(key) = self.bridge.identity.oilpan.as_ref().map(|graph| graph.key) else {
            return task(self);
        };
        with_edit(key, || task(self))
    }

    pub(crate) fn fragment_nodes(&self, document: DomHandle) -> FragmentNodes {
        FragmentNodes {
            key: self.bridge.identity.oilpan.as_ref().map(|graph| graph.key),
            document,
        }
    }
}

impl FragmentNodes {
    /// The detached tree sink runs without script or owner publication.
    /// Drop every stack handle before custom element upgrades can reenter.
    pub(crate) fn parse<R>(self, parse: impl FnOnce() -> R) -> R {
        let Some(key) = self.key else {
            return parse();
        };
        let arena = owner_arena(key);
        let document = arena
            .borrow_mut()
            .resolve(self.document)
            .map(|node| (self.document, node));
        let edit = Edit {
            key,
            arena,
            slots: Default::default(),
            document,
            fragment_cursor: RefCell::default(),
        };
        EDIT.set(&edit, parse)
    }
}

pub(super) fn insert(key: u64, node: Node) {
    current(key, |state| {
        if let Some(edit) = state {
            let id = node.id();
            let record = edit
                .arena
                .borrow_mut()
                .allocate(key, node, edit.document.as_ref());
            // Transfer the fresh record straight to the stack frame which
            // performs the next append. The construction pin owns it until
            // publication, including during another cppgc allocation.
            edit.slots.borrow_mut()[Edit::index(id)] = Some((id, record));
        } else {
            with_arena(key, |arena| {
                arena.allocate(key, node, None);
            });
        }
    });
}

/// Allocate and attach in the same edit. The fresh record goes directly
/// from the allocator to the splice, without a trip through the ID table.
pub(super) fn append_new(key: u64, parent: DomHandle, node: Node) -> SpliceChanges {
    current(key, |state| {
        let owner;
        let arena = match state {
            Some(edit) => &edit.arena,
            None => {
                owner = owner_arena(key);
                &owner
            }
        };
        let is_element = node.is_element();
        let document = state.and_then(|edit| edit.document.as_ref());
        let child = arena.borrow_mut().allocate(key, node, document);
        // Resolve only after allocation. No payload or link borrow crosses
        // a safepoint. The allocator has already pinned the new record.
        let parent = match state {
            Some(edit) => edit
                .fragment_parent(parent)
                .or_else(|| edit.resolve(parent)),
            None => arena.borrow_mut().resolve(parent),
        }
        .expect("open fragment parent");
        if let Some(edit) = state {
            let cursor = if is_element { &child } else { &parent };
            // SAFETY: the handle stays on the owner stack. All new nodes
            // stay pinned until the fragment has been handed to its owner.
            *edit.fragment_cursor.borrow_mut() = unsafe { UnsafePtr::new(cursor) };
        }
        let mut writer = Writer {
            state,
            arena,
            detached: true,
        };
        Splice::InsertBefore(None).apply_resolved(&mut writer, parent, child)
    })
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
    fn fragment_parent(&self, id: DomHandle) -> Option<Handle> {
        // Most appends use the current element or its enclosing container.
        // Bound the climb for runs of end tags and unrelated insertion sites.
        let cursor = self.fragment_cursor.borrow();
        // SAFETY: the cursor points to a pinned parser record. Follow only
        // strong edges on the owner stack, finishing before the first write.
        unsafe {
            let mut current = UnsafePtr::new(cursor.as_ref()?)?;
            for _ in 0..4 {
                let node = current.as_ref();
                if node.id == id {
                    return Some(current);
                }
                current = UnsafePtr::new(node.edge(Link::Parent))?;
            }
            None
        }
    }

    #[inline]
    fn index(id: DomHandle) -> usize {
        // Mix upper bits so corresponding elements in parallel batches
        // (e.g. a set of parents and a set of children) need not collide.
        id.encoded().wrapping_mul(0x9e37_79b9).wrapping_shr(28) as usize
    }

    #[inline]
    fn resolve(&self, id: DomHandle) -> Option<Handle> {
        if let Some((document, ptr)) = &self.document
            && *document == id
        {
            // SAFETY: this is the owner of the active fragment and remains
            // rooted for the synchronous parse. Copies stay on the stack.
            return unsafe { UnsafePtr::new(ptr) };
        }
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
            edit.fragment_cursor.borrow_mut().take();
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
/// Take fresh nodes from the staging frame when available. Older nodes
/// and standalone sinks still resolve through the registered owner.
pub(super) fn try_append(
    key: u64,
    parent: DomHandle,
    child: DomHandle,
    check: &AppendCheck<'_>,
) -> Option<SpliceChanges> {
    current(key, |state| {
        let owner;
        let (arena, parent, child) = if let Some(edit) = state {
            edit.arena.borrow_mut().protect(child, true);
            (&edit.arena, edit.resolve(parent)?, edit.resolve(child)?)
        } else {
            owner = owner_arena(key);
            let mut records = owner.borrow_mut();
            let parent = records.resolve(parent)?;
            records.protect(child, true);
            (&owner, parent, records.lookup(child)?)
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
            state,
            arena,
            detached: true,
        };
        Some(Splice::InsertBefore(None).apply_resolved(&mut writer, parent, child))
    })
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
