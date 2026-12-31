//! Only a synchronous native edit may reuse resolved records. Never put an
//! UnsafePtr in the ID index, a snapshot, or any persistent per-page cache.
use super::*;
use moli_dom::native::oilpan::{
    AppendCheck, FragmentBuild, FragmentCursor, Splice, SpliceChanges, TracedNode, TreeWriter,
};
use moli_dom::native::{Element, NodeData, NodeFlags};

type Handle = UnsafePtr<HeapNode>;

impl TracedNode for HeapNode {
    fn id(&self) -> DomHandle {
        count_access!(traced_id);
        self.export_id()
    }

    fn existing_id(&self) -> Option<DomHandle> {
        self.id.get()
    }

    fn data(&self) -> &NodeData {
        // SAFETY: NodeRef borrows the DOM. Publication initializes only
        // the number, without mutating or moving this read-only payload.
        unsafe { &*self.payload.get() }.data()
    }

    fn flags(&self) -> &NodeFlags {
        // SAFETY: The NodeRef borrow excludes a concurrent DOM write.
        unsafe { &*self.payload.get() }.flags()
    }

    fn value(&self) -> &Node {
        count_access!(traced_value);
        self.export_id();
        // SAFETY: a NodeRef is borrowed from the live store. No mutable
        // access to the store is possible during that borrow.
        unsafe { &*self.payload.get() }
    }

    fn follow(&self, link: Link) -> Option<&dyn TracedNode> {
        Some(self.borrowed_link(link)?)
    }

    fn find_next_element(
        &self,
        root: &dyn TracedNode,
        matches: &mut dyn FnMut(&Element) -> bool,
    ) -> Option<&dyn TracedNode> {
        let mut cursor = self;
        loop {
            cursor = moli_dom::native::oilpan::next_in_subtree(
                cursor,
                |node| std::ptr::addr_eq(node, root),
                Self::borrowed_link,
            )?;
            if cursor.data().as_element().is_some_and(&mut *matches) {
                return Some(cursor);
            }
        }
    }
}

impl HeapNode {
    #[inline]
    fn borrowed_link(&self, link: Link) -> Option<&Self> {
        count_access!(follow);
        // SAFETY: The owner DOM borrow protects the root and forbids
        // writes along this path. The returned reference points into the
        // non-moving target, not into the array of strong slots.
        unsafe { self.edge(link).get() }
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
    primary_fragment: bool,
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
        primary_fragment: false,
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
    primary: bool,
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
            primary: document == self.dom_host().document_handle()
                && !self.captures_node_creation_stacks(),
        }
    }
}

impl FragmentNodes {
    // Creation stack recording and non-live hosts need the normal
    // fragment path with individually addressable nodes.
    pub(crate) fn for_initial_contents(self) -> Option<Self> {
        (self.primary && self.key.is_some()).then_some(self)
    }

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
            primary_fragment: self.primary,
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

/// The insertion point lives on the stack for one validated fragment.
/// The rooted staging tree owns the open element chain through Member
/// edges. No raw node pointer escapes into the tokenizer or a Rust Vec.
pub(super) fn build_fragment(key: u64, root: DomHandle, build: &mut FragmentBuild<'_>) {
    with_edit(key, || {
        EDIT.with(|edit| {
            let parent = edit.resolve(root).expect("validated fragment");
            build(&mut OpenElement {
                edit,
                parent,
                last: None,
                pending_owner: None,
                recount: std::cell::Cell::new(false),
            });
        })
    });
}

struct OpenElement<'a> {
    edit: &'a Edit,
    parent: Handle,
    // The parser starts with an empty fragment and only appends. The
    // last child is either the most recent leaf or the element we just
    // closed. Keep its stack handle while the actual tree owns the node.
    last: Option<Handle>,
    // The nearest numbered ancestor while extending a pending branch.
    // A snapshot can also have promoted the current parent itself.
    pending_owner: Option<DomHandle>,
    // An interrupted path may be counted before its end tags arrive.
    // Recompute from actual children on every later close in that case.
    recount: std::cell::Cell<bool>,
}

impl Drop for OpenElement<'_> {
    fn drop(&mut self) {
        // An unwinding or partially built fragment can still be inspected.
        self.prepare_snapshot();
    }
}

impl OpenElement<'_> {
    fn initial_links<'a>(&'a self, document: &'a (DomHandle, Handle)) -> FragmentLinks<'a> {
        FragmentLinks {
            document,
            parent: &self.parent,
            previous: self.last.as_ref(),
        }
    }

    fn advance(&mut self, child: Handle, descend: bool) {
        if descend {
            self.parent = child;
            self.last = None;
        } else {
            self.last = Some(child);
        }
    }

    /// Only existing objects need updates. Publish the child through
    /// cppgc's barriered strong slots in the rooted staging tree.
    fn link_new(&mut self, child: Handle, descend: bool) {
        count_access!(link_document);
        // SAFETY: The staging tree protects the parent, the child is on
        // this stack, and no allocations or callbacks run during the splice.
        let parent = unsafe { self.parent.as_ref() };
        if let Some(previous) = &self.last {
            // SAFETY: Still linked from this parent.
            let previous = unsafe { previous.as_ref() };
            previous.tree[Link::Next as usize].set(Some(&child));
        }
        if self.last.is_none() {
            parent.tree[Link::First as usize].set(Some(&child));
        }
        parent.tree[Link::Last as usize].set(Some(&child));
        self.advance(child, descend);
    }

    fn attach(&mut self, child: Handle, descend: bool) -> SpliceChanges {
        // SAFETY: The insertion point belongs to our rooted staging tree.
        let current = unsafe { self.parent.as_ref() };
        if current.id.get().is_none() {
            self.prepare_snapshot();
        }
        let id = current.export_id();
        self.edit.arena.borrow_mut().prepare_gap(id, None);
        // SAFETY: Both records are already protected. Copy the stack
        // handle, not the payload, and do not allocate during the splice.
        let parent = unsafe { UnsafePtr::new(&self.parent) }.expect("open element");
        // SAFETY: The construction pin covers the splice. Advance the
        // insertion point only after the tree has taken ownership.
        let next = unsafe { UnsafePtr::new(&child) }.expect("new element");
        let mut writer = Writer {
            state: Some(self.edit),
            arena: &self.edit.arena,
            detached: true,
        };
        let changes = Splice::InsertBefore(None).apply_resolved(&mut writer, parent, child);
        self.advance(next, descend);
        changes
    }
}

impl FragmentCursor for OpenElement<'_> {
    fn prepare_snapshot(&self) {
        self.recount.set(true);
        // SAFETY: The open path belongs to the rooted staging tree. No
        // writes to traced fields, allocations or JS during this walk.
        let mut cursor = Some(unsafe { self.parent.as_ref() });
        while let Some(current) = cursor {
            if current.id.get().is_none() {
                current.close_branch();
            }
            cursor = unsafe { current.edge(Link::Parent).get() };
        }
    }

    fn append_new(
        &mut self,
        document: DomHandle,
        flags: NodeFlags,
        data: NodeData,
        descend: bool,
        indexed: bool,
    ) {
        let owner = self
            .edit
            .document
            .as_ref()
            .filter(|(id, _)| self.edit.primary_fragment && *id == document);
        let mut arena = self.edit.arena.borrow_mut();
        debug_assert!(!arena.importing);

        // Only the checked ordinary fragment grammar can enter this
        // branch. Keep the same eager IDs as an ordinary connected insertion
        // for layout, style and existing numeric consumers.
        if let Some(owner) = owner
            && !indexed
            && !flags.connected()
        {
            // SAFETY: The staging tree retains its open parent during the parse.
            let parent = unsafe { self.parent.as_ref() };
            if parent.data().as_element().is_some() {
                let anchor = parent
                    .id
                    .get()
                    .or(self.pending_owner)
                    .unwrap_or_else(|| parent.nearest_owner());
                if let Some(count) = arena.available_group(anchor) {
                    let links = self.initial_links(owner);
                    let child =
                        arena.allocate_unissued(self.edit.key, anchor, count, &links, flags, data);
                    drop(arena);
                    self.pending_owner = Some(anchor);
                    if !descend && !self.recount.get() {
                        // SAFETY: The staging tree still owns this open
                        // parent. Text and void nodes close immediately.
                        unsafe { self.parent.as_ref() }.include_branch(1);
                    }
                    self.link_new(child, descend);
                    return;
                }
            }
        }

        let id = DomHandle::new(arena.numbers.issued());
        let node = Node::new(id, None, Some(document), flags, data);
        if let Some(owner) = owner
            && ordinary(&node)
        {
            let initial = self.initial_links(owner);
            let (child, links) = arena.allocate_record(self.edit.key, node, Some(&initial));
            arena.immediate += 1;
            drop(arena);
            debug_assert!(
                links
                    .iter()
                    .enumerate()
                    .all(|(slot, target)| slot == Link::Document as usize || target.is_none())
            );
            self.link_new(child, descend);
            return;
        }
        let child = arena.allocate(self.edit.key, node, self.edit.document.as_ref());
        drop(arena);
        self.attach(child, descend);
    }

    fn ascend(&mut self) {
        // SAFETY: Only strong parent edges of this rooted staging tree
        // are read. Neither payload mutation nor allocation is possible.
        let current = unsafe { self.parent.as_ref() };
        let parent = unsafe { UnsafePtr::new(current.edge(Link::Parent)) }.expect("open element");
        if current.id.get().is_some() {
            // Returning from another owner's subtree. The next pending
            // child, if any, must use the enclosing branch's owner.
            self.pending_owner = None;
        } else if self.recount.get() {
            current.close_branch();
        } else {
            // SAFETY: The same rooted tree owns both endpoints. The
            // completed branch includes all its pending children.
            unsafe { parent.as_ref() }.include_branch(current.pending_size.get());
        }
        self.last = Some(std::mem::replace(&mut self.parent, parent));
    }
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
        if let Some((document, ptr)) = &self.document
            && *document == id
        {
            count_access!(document_hit);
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
            count_access!(edit_hit);
            // SAFETY: both copies stay on this owner stack. Only live
            // records protected by the tree or a temporary pin enter here.
            return unsafe { UnsafePtr::new(ptr) };
        }
        count_access!(edit_miss);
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
        // SAFETY: Both handles remain protected after preflight.
        arena
            .borrow_mut()
            .prepare_gap(unsafe { parent.as_ref() }.issued(), None);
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
    change: Splice<'_>,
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
        {
            let mut arena = arena.borrow_mut();
            arena.protect(child, true);
            match change {
                Splice::Remove => arena.prepare_removal(parent, child),
                Splice::RemoveAll { remaining } => {
                    // Validation already issued every direct child. Protect
                    // them all before dropping the first strong sibling edge.
                    for &root in remaining {
                        arena.protect(root, true);
                    }
                }
                Splice::MoveBefore { from, anchor } => {
                    arena.prepare_removal(from, child);
                    arena.prepare_gap(parent, anchor);
                }
                Splice::InsertBefore(anchor) | Splice::FragmentBefore(anchor) => {
                    arena.prepare_gap(parent, anchor);
                }
            }
        }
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
        count_access!(tree_follow);
        // SAFETY: all handles stay on the stack for this non-reentrant splice.
        unsafe { UnsafePtr::new(from.as_ref().edge(link)) }
    }

    fn set(&mut self, from: &Handle, link: Link, to: Option<&Handle>) -> DomHandle {
        // SAFETY: No allocation or JS during the splice. All writes use
        // cppgc's barriered pointer assignment.
        let record = unsafe { from.as_ref() };
        if matches!(link, Link::Parent) {
            // Fragment children were reached through strong sibling links,
            // without resolving each ID. Publish every changed owner before
            // dropping the fragment's incoming links, even on disconnected moves.
            self.arena.borrow_mut().protect(record.issued(), true);
        }
        record.tree[link as usize].set(to);
        record.issued()
    }

    fn reparent(
        &mut self,
        child: &Handle,
        parent: Option<&Handle>,
        prev: Option<&Handle>,
        next: Option<&Handle>,
    ) {
        // SAFETY: The child was protected before the splice. Only these
        // three slots change. No allocation or mutator read intervenes.
        let record = unsafe { child.as_ref() };
        record.tree[Link::Parent as usize].set(parent);
        // Insertions start with an unlinked child. No barrier is needed
        // for a sibling slot that remains empty.
        if !self.detached || prev.is_some() {
            record.tree[Link::Previous as usize].set(prev);
        }
        if !self.detached || next.is_some() {
            record.tree[Link::Next as usize].set(next);
        }
    }
}
