//! One object per live node. The DOM and GC read the same six Member
//! fields. The index supplies weak ID lookup and temporary construction
//! roots. No node payload or parallel tree is stored in the index.
#[cfg(feature = "dom-access-stats")]
mod access_stats;

macro_rules! count_access {
    ($counter:ident) => {
        #[cfg(feature = "dom-access-stats")]
        $crate::native_bridge::identity::oilpan::access_stats::$counter();
    };
}

mod access;
mod child_lists;
mod collections;
mod eligibility;
mod inert;
mod inline;
mod positions;
mod static_lists;
mod unissued;
mod worlds;
use super::*;
use crate::native_bridge::EventCallbackId;
use crate::util::private_key;
use eligibility::ordinary;
pub(super) use inline::InlineWrappers;
use moli_dom::native::oilpan::{
    ElementInspection, ElementNameFilter, LINKS, Link, LiveNumbers, NodeHeap, Owner,
    PageMask as Mask, PendingCursor, RetiredNodes, page_members as members,
};
use moli_dom::native::{Node, NodeRef};
use parking_lot::Mutex;
pub(in crate::native_bridge) use positions::PositionOwner;
use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use v8::cppgc::{self, GarbageCollected, Member, Persistent, UnsafePtr, WeakMember};

const NODE_TAG: u16 = 3;
const PAGE: usize = 256;
type TracedObject = v8::TracedReference<v8::Object>;

/// A strong tree link has one writer (the document thread) and may
/// concurrently be visited by cppgc. The pinned binding's Member::set
/// needs an exclusive Rust reference, which would overlap the marker's
/// shared reference. Use the same two binding functions on the raw slot
/// for both operations. Neither side borrows its contents in Rust.
///
/// In cppgc/member.h, assignment of a pointer uses SetRawAtomic followed
/// by AssigningWriteBarrier. In cppgc/visitor.h, Trace(Member) uses
/// GetAtomic. This is cppgc's own per-edge publication protocol, including
/// pointer compression and barriers at the actual slot address. It does
/// not cover WeakMember, traced JS handles, or concurrent mutator reads.
#[repr(transparent)]
struct TreeEdge(UnsafeCell<Member<HeapNode>>);

// These are the C shims used by v8::cppgc::Member. The pinned crate's
// Member is transparent over the C++ storage. Erase the private binding
// types only at the FFI boundary, never the Rust payload pointer.
unsafe extern "C" {
    #[link_name = "cppgc__Member__Assign"]
    fn assign_tree_member(slot: *mut std::ffi::c_void, target: *mut std::ffi::c_void);

    #[link_name = "cppgc__Visitor__Trace__Member"]
    fn trace_tree_member(visitor: *mut cppgc::Visitor, slot: *const std::ffi::c_void);
}

impl TreeEdge {
    fn new(member: Member<HeapNode>) -> Self {
        Self(UnsafeCell::new(member))
    }

    #[inline]
    fn set(&self, target: Option<&UnsafePtr<HeapNode>>) {
        use cppgc::GetRustObj;
        let ptr = target.map_or(std::ptr::null_mut(), |node| node.get_rust_obj().cast());
        // SAFETY: Only the mutator updates the initialized, stationary
        // slot. A target is a live stack handle from this graph. The null
        // pointer follows the same assignment path as Member::set.
        unsafe { assign_tree_member(self.0.get().cast(), ptr) }
    }
}

impl cppgc::Traced for TreeEdge {
    #[inline]
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        // SAFETY: The member remains initialized throughout tracing. The
        // concurrent visitor only reads the slot through GetAtomic.
        unsafe { trace_tree_member(visitor, self.0.get().cast()) }
    }
}

// Keep identity and tree links adjacent so following an edge need not
// load the element payload or the JS wrapper.
#[repr(C)]
struct HeapNode {
    id: std::cell::Cell<Option<DomHandle>>,
    // Mutator-only. A direct primary wrapper can precede the first ID.
    // The tracer only needs the actual traced reference in NodeEdges.
    pending_wrapper: std::cell::Cell<bool>,
    // Closed, unnumbered branch size including this node. Only read by
    // the mutator, in the existing padding before the first traced field.
    pending_size: std::cell::Cell<u16>,
    tree: [TreeEdge; LINKS.len()],
    edges: NodeEdgeLock,
    // Only the owning live store can borrow the payload. GC traces the
    // links separately, never reading the Rust data during an edit.
    payload: UnsafeCell<Node>,
}

// Only the tree's strong Members participate in this protocol. Keep the
// trace lock for Rust assignment of TracedReference and the auxiliary
// chains. Never enter JS or allocate a GC object under the lock.
type NodeEdgeLock = lock_api::Mutex<spin::mutex::SpinMutex<(), spin::Yield>, NodeEdges>;

#[repr(C)]
struct NodeEdges {
    wrapper: TracedObject,
    attachments: Member<NodeAttachment>,
    views: Member<collections::CachedView>,
}

// SAFETY: All outgoing edges are visited. The visitor never enters the DOM,
// a Rust callback registry, or the JS execution context.
unsafe impl GarbageCollected for HeapNode {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        for edge in &self.tree {
            visitor.trace(edge);
        }
        let edges = self.edges.lock();
        visitor.trace(&edges.wrapper);
        visitor.trace(&edges.attachments);
        visitor.trace(&edges.views);
    }
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliDOMNode"
    }
}

/// Both event listeners and mutation observers are owned by the target.
/// Keep the ID domains distinct without allocating another per-node slot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Registration {
    Listener(EventCallbackId),
    Mutation(u32),
}

// Reuse the sparse list for non-tree links. A host and its associated
// fragment retain one another without adding a slot to every text node.
// Only the parser redirect of a template can replace an existing target.
enum Attachment {
    Callback(Registration, TracedObject),
    AssociatedTree(Mutex<Member<HeapNode>>),
}

struct NodeAttachment {
    value: Attachment,
    next: Mutex<Member<Self>>,
}

// SAFETY: The discriminant never changes. Both mutable links use the same
// lock for marking and barriered updates.
unsafe impl GarbageCollected for NodeAttachment {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        match &self.value {
            Attachment::Callback(_, callback) => visitor.trace(callback),
            Attachment::AssociatedTree(target) => visitor.trace(&*target.lock()),
        }
        visitor.trace(&*self.next.lock());
    }
    fn get_name(&self) -> &'static std::ffi::CStr {
        match &self.value {
            Attachment::Callback(_, _) => c"MoliDOMListener",
            Attachment::AssociatedTree(_) => c"MoliDOMAssociatedTree",
        }
    }
}

struct Slot {
    weak: WeakMember<HeapNode>,
    pin: Member<HeapNode>,
}

// The allocation hook has an entered heap but no exclusive Isolate borrow.
// No allocation or JS entry while holding the page lock.
struct IndexPage(parking_lot::Mutex<[Slot; PAGE]>);

// SAFETY: The slots have fixed addresses in the managed page. The persistent
// page root keeps weak slots valid until all its IDs have been retired.
unsafe impl GarbageCollected for IndexPage {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        for slot in self.0.lock().iter() {
            visitor.trace(&slot.weak);
            visitor.trace(&slot.pin);
        }
    }
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliDOMIndexPage"
    }
}

struct Block {
    root: Persistent<IndexPage>,
    // Local names never change with reparenting, adoption or prefix changes.
    // Keep bits on retirement because other records may share them.
    registered_names: ElementNameFilter,
    live: Mask,
    detached: Mask,
    temporary: Mask,
    wrapped: Mask,
    child_lists: Mask,
    unissued: Mask,
    additional_count: unissued::Counts,
    pending_page: bool,
}

impl Block {
    fn new(heap: &cppgc::Heap) -> Self {
        let page = IndexPage(parking_lot::Mutex::new(std::array::from_fn(|_| Slot {
            weak: WeakMember::empty(),
            pin: Member::empty(),
        })));
        // SAFETY: The stack pointer goes directly into an owning handle.
        let root = Persistent::new(&unsafe { cppgc::make_garbage_collected(heap, page) });
        Self {
            root,
            registered_names: ElementNameFilter::default(),
            live: [0; 4],
            detached: [0; 4],
            temporary: [0; 4],
            wrapped: [0; 4],
            child_lists: [0; 4],
            unissued: [0; 4],
            additional_count: Default::default(),
            pending_page: false,
        }
    }

    fn page(&self) -> &IndexPage {
        self.root.get().unwrap()
    }
}

fn bit(id: DomHandle) -> (usize, u64) {
    (id.index() % PAGE / 64, 1 << (id.index() % 64))
}

// The arena can outlive a Page's current Document. A weak registration
// identifies the exact published host without rooting either end.
struct Publication {
    environment: crate::script_vm::WeakRendererPageScriptEnvironment,
    host: Weak<RefCell<PageScriptHost>>,
}

impl Publication {
    fn enqueue(&self) {
        if let Some(page) = self.environment.upgrade() {
            page.enqueue_node_publication(&self.host);
        }
    }
}

#[derive(Default)]
struct Arena {
    heap: *const cppgc::Heap,
    importing: bool,
    gc_stats: bool,
    initial: Vec<(DomHandle, [Option<DomHandle>; 6])>,
    blocks: Vec<Option<Box<Block>>>,
    // Allocations and initial import visit IDs in increasing order. Keep
    // only populated blocks on the sweep path, regardless of older gaps.
    active_pages: Vec<usize>,
    numbers: Arc<LiveNumbers>,
    pending_pages: Vec<usize>,
    late_issued: usize,
    observed_unissued_dead: usize,
    pins: Vec<DomHandle>,
    publication: Option<Publication>,
    immediate: usize,
    allocated: usize,
    retired: usize,
    observed_gc: Option<u64>,
    observed_dead: Option<Arc<RetiredNodes>>,
    bound: usize,
}

impl HeapNode {
    fn new(id: Option<DomHandle>, node: Node, fragment: Option<&FragmentLinks<'_>>) -> Self {
        #[cfg(feature = "dom-access-stats")]
        if id.is_some() {
            count_access!(issued_new);
        } else {
            count_access!(deferred_new);
        }
        Self {
            id: std::cell::Cell::new(id),
            pending_wrapper: std::cell::Cell::new(false),
            pending_size: std::cell::Cell::new(1),
            payload: UnsafeCell::new(node),
            // The parser owns a rooted path to all initial targets.
            // Construct the edges once, before publishing this object.
            tree: LINKS
                .map(|link| match (fragment, link) {
                    (Some(links), Link::Document) => Member::new(&links.document.1),
                    (Some(links), Link::Parent) => Member::new(links.parent),
                    (Some(links), Link::Previous) => {
                        links.previous.map_or_else(Member::empty, Member::new)
                    }
                    _ => Member::empty(),
                })
                .map(TreeEdge::new),
            edges: NodeEdgeLock::new(NodeEdges {
                wrapper: TracedObject::empty(),
                attachments: Member::empty(),
                views: Member::empty(),
            }),
        }
    }

    fn attach(&self, heap: &cppgc::Heap, value: Attachment) {
        let link = NodeAttachment {
            value,
            next: Mutex::new(Member::new(&self.edges.lock().attachments)),
        };
        // SAFETY: The caller roots this node, the existing chain and the
        // new target. No lock crosses allocation or publication.
        let ptr = unsafe { cppgc::make_garbage_collected(heap, link) };
        self.edges.lock().attachments.set(&ptr);
    }

    /// # Safety
    /// On the sole mutator only. Finish reading before reentry or any
    /// edge assignment. Member::get is a non-atomic mutator read.
    #[inline]
    unsafe fn edge(&self, link: Link) -> &Member<Self> {
        // SAFETY: Only the visitor can overlap this borrow and its
        // operation on a strong Member is read-only.
        unsafe { &*self.tree[link as usize].0.get() }
    }

    /// Recover cppgc's native handle from a traced neighbour. A Rust
    /// payload reference alone does not describe cppgc's object header.
    /// A detached top-level parent can still be reached through its child.
    ///
    /// # Safety
    /// Only in a synchronous read of a stable light tree. The caller must
    /// keep a rooted path to this node until the last use of the copy.
    unsafe fn incoming(&self) -> Option<UnsafePtr<Self>> {
        // SAFETY: Each pair of links is reciprocal throughout this read.
        // No allocation or write occurs while borrowing the slots.
        unsafe {
            let edge = if let Some(previous) = self.edge(Link::Previous).get() {
                previous.edge(Link::Next)
            } else if let Some(parent) = self.edge(Link::Parent).get() {
                parent.edge(Link::First)
            } else {
                self.edge(Link::First).get()?.edge(Link::Parent)
            };
            let record = UnsafePtr::new(edge)?;
            std::ptr::eq(self, record.as_ref()).then_some(record)
        }
    }

    fn has_edge(&self, link: Link) -> bool {
        // SAFETY: called by the owner while publishing construction pins.
        unsafe { UnsafePtr::new(self.edge(link)).is_some() }
    }

    fn has_template_owner(&self) -> bool {
        // SAFETY: Publication has exclusive access to the DOM. Read only
        // this traced document's flags without reentering the index.
        unsafe {
            self.edge(Link::Document).get().is_some_and(|owner| {
                (&*owner.payload.get())
                    .as_document()
                    .is_some_and(|doc| doc.is_inert_template_document())
            })
        }
    }

    fn links(&self) -> [Option<DomHandle>; 6] {
        // SAFETY: On the sole mutator, with no writes or reentry. The
        // caller holds the source live and each field is traced.
        LINKS.map(|link| unsafe { self.edge(link).get().map(HeapNode::issued) })
    }
}

impl Block {
    fn cleared_detached(&self) -> Mask {
        let mut cleared = Mask::default();
        if self.detached != Mask::default() {
            let slots = self.page().0.lock();
            // Stay in page coordinates while checking weak slots. Only
            // consumers that need individual IDs expand the bit mask.
            for (word, mut pending) in self.detached.into_iter().enumerate() {
                while pending != 0 {
                    let bit = pending.trailing_zeros() as usize;
                    // SAFETY: All weak members are traced by the rooted page.
                    if unsafe { slots[word * 64 + bit].weak.get() }.is_none() {
                        cleared[word] |= 1 << bit;
                    }
                    pending &= pending - 1;
                }
            }
        }
        cleared
    }

    // Read-only inspection of weak slots must never promote them. In
    // particular the inspector may schedule collection after the page has
    // already published its metrics. No managed allocation or JS reentry
    // while visiting. Neither reference can outlive the visitor.
    fn inspect(&self, mut visit: impl FnMut(&HeapNode, &Node)) {
        let slots = self.page().0.lock();
        for id in members(0, self.live) {
            // SAFETY: the page traces each weak slot. The visit is synchronous
            // with no safepoint, and GC never reads the payload.
            unsafe {
                if let Some(node) = slots[id.index()].weak.get() {
                    visit(node, &*node.payload.get());
                }
            }
        }
    }
}

/// Stack-only endpoints for an append to an unpublished staging tree.
/// The document and open parent stay rooted across cppgc allocation.
/// The parent's last-child edge retains the preceding sibling, if any.
struct FragmentLinks<'a> {
    document: &'a (DomHandle, UnsafePtr<HeapNode>),
    parent: &'a UnsafePtr<HeapNode>,
    previous: Option<&'a UnsafePtr<HeapNode>>,
}

impl Arena {
    #[inline]
    fn record_pin(&mut self, id: DomHandle) {
        if self.pins.is_empty()
            && let Some(publication) = &self.publication
        {
            publication.enqueue();
        }
        self.pins.push(id);
    }

    fn ensure_page(&mut self, id: DomHandle, heap: &cppgc::Heap) -> &mut Block {
        let index = id.index() / PAGE;
        if self.blocks.len() <= index {
            self.blocks.resize_with(index + 1, || None);
        }
        self.blocks[index].get_or_insert_with(|| {
            debug_assert!(self.active_pages.last().is_none_or(|&page| page < index));
            self.active_pages.push(index);
            Box::new(Block::new(heap))
        })
    }

    fn allocate_record(
        &mut self,
        key: u64,
        mut node: Node,
        fragment: Option<&FragmentLinks<'_>>,
    ) -> (UnsafePtr<HeapNode>, [Option<DomHandle>; LINKS.len()]) {
        // SAFETY: only the registered document owner enters this method,
        // from installation until the page releases its graph before teardown.
        let heap = unsafe { &*self.heap };
        let id = node.id();
        // SAFETY: this node belongs to this registered page until teardown.
        let links = node.enter_heap(unsafe { Owner::new(key, &API) });
        let block = self.ensure_page(id, heap);
        let (word, mask) = bit(id);
        assert_eq!(block.live[word] & mask, 0);
        if let Some(element) = node.as_element() {
            block.registered_names.insert(element);
        }
        // A normal fragment splice pins each newly connected node until
        // publication. Do this under the existing slot lock for a direct
        // connected append too. Same-turn reads can use the strong slot,
        // and removal need not resolve and pin every weak slot again.
        let pin = fragment.is_none() || node.is_connected();
        let record = HeapNode::new(Some(id), node, fragment);
        // SAFETY: Held on the stack until registered in the strong index
        // or linked into the rooted fragment. In the latter case append_new
        // performs the splice before the next allocation or script entry.
        let record = unsafe { cppgc::make_garbage_collected(heap, record) };
        {
            let slot = &mut block.page().0.lock()[id.index() % PAGE];
            if pin {
                slot.pin.set(&record);
            }
            slot.weak.set(&record);
        }
        block.live[word] |= mask;
        if pin {
            block.temporary[word] |= mask;
            self.record_pin(id);
        } else {
            // The detached fragment owns this node until a lookup or move.
            block.detached[word] |= mask;
        }
        self.allocated += 1;
        if !self.importing {
            self.numbers.publish(id);
        }
        (record, links)
    }

    fn allocate(
        &mut self,
        key: u64,
        node: Node,
        document: Option<&(DomHandle, UnsafePtr<HeapNode>)>,
    ) -> UnsafePtr<HeapNode> {
        let id = node.id();
        let (record, mut links) = self.allocate_record(key, node, None);
        if self.importing {
            // Parser IDs may point forward. Keep everything pinned for the
            // two-pass import and discard the input links immediately after.
            self.initial.push((id, links));
        } else {
            self.immediate += 1;
            // The staging document stays rooted throughout a synchronous
            // fragment parse. Inert template documents can differ, so use
            // the ordinary path for them and all other incoming edges.
            let owner = &mut links[Link::Document as usize];
            if let Some((id, document)) = document
                && *owner == Some(*id)
            {
                // SAFETY: both stack handles have live roots. Publish the
                // edge in its final location with the cppgc write barrier.
                unsafe { record.as_ref() }.tree[Link::Document as usize].set(Some(document));
                *owner = None;
            }
            self.initialize(&record, links);
        }
        record
    }

    fn initialize(&self, record: &UnsafePtr<HeapNode>, links: [Option<DomHandle>; 6]) {
        for (link, target) in LINKS.into_iter().zip(links) {
            if target.is_some() {
                self.write(record, link, target);
            }
        }
    }

    fn write(&self, ptr: &UnsafePtr<HeapNode>, link: Link, target: Option<DomHandle>) {
        let target = target.and_then(|id| self.lookup(id));
        // SAFETY: both pointers are on the owner stack, with no GC entry
        // between lookup and the barriered store.
        unsafe { ptr.as_ref() }.tree[link as usize].set(target.as_ref());
    }

    fn associate(&mut self, source: DomHandle, target: DomHandle) {
        let Some(source) = self.resolve(source) else {
            return;
        };
        let Some(target) = self.resolve(target) else {
            return;
        };
        // SAFETY: resolve protects both records through this synchronous
        // write. The active owner supplies the heap. Never hold a lock or
        // borrow the payload during allocation.
        unsafe {
            let source = source.as_ref();
            let mut current = UnsafePtr::new(&source.edges.lock().attachments);
            while let Some(link) = current {
                if let Attachment::AssociatedTree(edge) = &link.as_ref().value {
                    edge.lock().set(&target);
                    return;
                }
                current = UnsafePtr::new(&*link.as_ref().next.lock());
            }
            source.attach(
                &*self.heap,
                Attachment::AssociatedTree(Mutex::new(Member::new(&target))),
            );
        }
    }

    #[inline]
    fn lookup(&self, id: DomHandle) -> Option<UnsafePtr<HeapNode>> {
        count_access!(lookup);
        let block = self.blocks.get(id.index() / PAGE)?.as_ref()?;
        let (word, mask) = bit(id);
        if block.temporary[word] & mask != 0 {
            // A construction/edit root already owns this node. Only the
            // document thread writes pins, under exclusive arena access.
            // Concurrent tracing shares this strong slot read-only. Do not
            // extend this to weak slots, which the collector can clear.
            let slots = block.page().0.data_ptr();
            count_access!(pin);
            // SAFETY: The rooted page is stable for this arena borrow. No
            // safepoint, slot write or re-entry until the stack copy is made.
            return unsafe { UnsafePtr::new(&(*slots)[id.index() % PAGE].pin) };
        }
        count_access!(weak_slot);
        // SAFETY: Always used on the owner stack. A cleared weak slot is None.
        unsafe { UnsafePtr::new(&block.page().0.lock()[id.index() % PAGE].weak) }
    }

    // Only detached, published records need to be re-rooted. Construction
    // pins and the document's connected tree already cover the whole borrow.
    #[inline]
    fn resolve(&mut self, id: DomHandle) -> Option<UnsafePtr<HeapNode>> {
        let block = self.blocks.get(id.index() / PAGE)?.as_ref()?;
        let (word, mask) = bit(id);
        if block.detached[word] & mask != 0 && block.temporary[word] & mask == 0 {
            self.pin(id);
        }
        self.lookup(id)
    }

    fn pin(&mut self, id: DomHandle) {
        self.protect(id, false);
    }

    fn protect(&mut self, id: DomHandle, changing: bool) {
        let Some(Some(block)) = self.blocks.get_mut(id.index() / PAGE) else {
            return;
        };
        let (word, mask) = bit(id);
        if block.live[word] & mask == 0
            || block.temporary[word] & mask != 0
            || (!changing && block.detached[word] & mask == 0)
        {
            return;
        }
        {
            let slot = &mut block.page().0.lock()[id.index() % PAGE];
            // A weak ID can still be present between GC and the next reap.
            // SAFETY: the root page is locked, no GC entry before pinning.
            let Some(record) = (unsafe { UnsafePtr::new(&slot.weak) }) else {
                return;
            };
            slot.pin.set(&record);
        }
        block.temporary[word] |= mask;
        self.record_pin(id);
    }

    // Construction and edit pins already point to the records. Resolve
    // consecutive IDs from the same page under one lock. Nothing in this
    // loop may enter JS, allocate on the heap or resolve an ID via the DOM.
    fn release_pins(&mut self, pins: &[DomHandle], host: &PageScriptHost) {
        let document = host.dom_host().document_handle();
        for run in pins.chunk_by(|a, b| a.index() / PAGE == b.index() / PAGE) {
            let Some(Some(block)) = self.blocks.get_mut(run[0].index() / PAGE) else {
                continue;
            };
            let mut slots = block.root.get().unwrap().0.lock();
            for &id in run {
                let (word, mask) = bit(id);
                if block.temporary[word] & mask == 0 {
                    continue;
                }
                let slot = &mut slots[id.index() % PAGE];
                // SAFETY: the rooted page traces the pin. The owner has
                // exclusive access to the DOM, with no mutation during
                // inspection. End all borrows before clearing the pin.
                let Some(record) = (unsafe { slot.pin.get() }) else {
                    continue;
                };
                let node = unsafe { &*record.payload.get() };
                let keep = if node.is_connected() {
                    block.detached[word] &= !mask;
                    !record.has_edge(Link::Parent)
                        && host.dom_host().author_shadow_root_host(id).is_none()
                } else {
                    block.detached[word] |= mask;
                    // Enroll child and windowless factory documents by
                    // origin. Even a detached descendant traces its owner
                    // document after its original window has retired.
                    match node.owner_document() {
                        Some(owner)
                            if owner == document
                                || record.has_template_owner()
                                || host.is_traced_child_document(owner) =>
                        {
                            let can_trace = ordinary(node)
                                || (host.is_retired_child_document(owner)
                                    && eligibility::inert(node));
                            !can_trace || host.oilpan_detached_owner(id)
                        }
                        Some(owner) if host.bridge.identity.is_inert_html_document(owner) => {
                            !eligibility::inert(node) || host.oilpan_inert_owner(id)
                        }
                        None if node.is_document() && host.is_traced_child_document(id) => false,
                        None if node.is_document()
                            && host.bridge.identity.is_inert_html_document(id) =>
                        {
                            host.oilpan_inert_owner(id)
                        }
                        // Shared by one owner document, which traces it.
                        // Contents also retain it via their document link.
                        None if node
                            .as_document()
                            .is_some_and(|doc| doc.is_inert_template_document()) =>
                        {
                            false
                        }
                        _ => true,
                    }
                };
                block.temporary[word] &= !mask;
                if !keep {
                    slot.pin.set(&std::ptr::null_mut());
                }
            }
        }
    }

    fn discard(&mut self, id: DomHandle) {
        let Some(Some(block)) = self.blocks.get_mut(id.index() / PAGE) else {
            return;
        };
        let (word, mask) = bit(id);
        if block.live[word] & mask == 0 {
            return;
        }
        if self
            .observed_dead
            .as_ref()
            .is_some_and(|dead| dead.contains(id))
        {
            self.observed_gc = None;
            self.observed_dead = None;
        }
        // Private retirement consumes an entire unreachable component.
        // Never export its unnumbered descendants into orphaned weak slots.
        if block.unissued[word] & mask != 0 {
            let count = block.pending_count(id);
            block.unissued[word] &= !mask;
            self.numbers.set_unissued(self.numbers.unissued() - count);
            self.retired += count;
        }
        block.live[word] &= !mask;
        block.wrapped[word] &= !mask;
        block.child_lists[word] &= !mask;
        block.detached[word] &= !mask;
        block.temporary[word] &= !mask;
        self.retired += 1;
        let slot = &mut block.page().0.lock()[id.index() % PAGE];
        slot.pin.set(&std::ptr::null_mut());
        slot.weak.set(&std::ptr::null_mut());
    }

    // Observe weak clearing without pinning anything or retiring host state.
    // Only GC can clear published weak members. Explicit removal updates
    // this cache in discard, and publication can only move live records.
    fn pending_clears(&mut self) -> Option<Arc<RetiredNodes>> {
        let epoch = GC_EPOCH.get();
        if self.observed_gc != Some(epoch) {
            let mut dead = RetiredNodes::default();
            self.observed_unissued_dead = 0;
            for &index in &self.active_pages {
                let block = self.blocks[index].as_ref().expect("active index page");
                let cleared = block.cleared_detached();
                if block.pending_page {
                    self.observed_unissued_dead += block.pending_deaths(cleared);
                }
                dead.push_page(index, cleared);
            }
            if dead.is_empty() {
                self.observed_dead = None;
            } else if self.observed_dead.as_deref() != Some(&dead) {
                self.observed_dead = Some(Arc::new(dead));
            }
            self.observed_gc = Some(epoch);
        }
        self.observed_dead.clone()
    }

    fn take_dead(&mut self) -> RetiredNodes {
        // Actual retirement always checks the slots independently.
        self.observed_gc = Some(GC_EPOCH.get());
        self.observed_dead = None;
        let mut dead = RetiredNodes::default();
        self.observed_unissued_dead = 0;
        let mut unissued_dead = 0;
        self.active_pages.retain(|&index| {
            let entry = &mut self.blocks[index];
            let block = entry.as_mut().expect("active index page");
            let cleared = block.cleared_detached();
            if cleared != Mask::default() {
                if block.pending_page {
                    unissued_dead += block.pending_deaths(cleared);
                }
                for (word, &mask) in cleared.iter().enumerate() {
                    debug_assert_eq!(block.temporary[word] & mask, 0);
                    block.unissued[word] &= !mask;
                    block.live[word] &= !mask;
                    block.wrapped[word] &= !mask;
                    block.child_lists[word] &= !mask;
                    block.detached[word] &= !mask;
                }
                dead.push_page(index, cleared);
            }
            // Explicit discard can also empty a page. Drop the persistent
            // root and its active index together, even without weak deaths.
            if block.live == Mask::default() {
                *entry = None;
                return false;
            }
            true
        });
        // Exclusive maintenance is the only place allowed to compact
        // these pages. Borrowed iterators keep cursors into this array.
        self.pending_pages.retain(|&page| {
            let Some(block) = self.blocks[page].as_mut() else {
                return false;
            };
            block.pending_page = block.unissued != Mask::default();
            if !block.pending_page {
                block.additional_count = Default::default();
            }
            block.pending_page
        });
        self.numbers
            .set_unissued(self.numbers.unissued() - unissued_dead);
        self.retired += dead.len() + unissued_dead;
        dead
    }
}

#[cfg(test)]
impl PageScriptHost {
    pub(crate) fn pin_oilpan_node_for_test(&self, id: DomHandle) -> impl Drop + use<> {
        let graph = self.bridge.identity.oilpan.as_ref().unwrap();
        let node = graph.arena.borrow().lookup(id).unwrap();
        Persistent::new(&node)
    }

    pub(crate) fn oilpan_index_len_for_test(&self) -> usize {
        let graph = self.bridge.identity.oilpan.as_ref().unwrap();
        let arena = graph.arena.borrow();
        arena.allocated - arena.retired
    }

    pub(crate) fn oilpan_number_counts_for_test(&self) -> (usize, usize, usize) {
        let graph = self.bridge.identity.oilpan.as_ref().unwrap();
        let arena = graph.arena.borrow();
        (
            arena.numbers.issued(),
            arena.numbers.unissued(),
            arena.late_issued,
        )
    }

    pub(crate) fn oilpan_active_pages_for_test(&self) -> Vec<usize> {
        let graph = self.bridge.identity.oilpan.as_ref().unwrap();
        graph.arena.borrow().active_pages.clone()
    }
}

// No V8 handles in Send/Sync DOM snapshots. A live key resolves only
// on the owner thread, and stops resolving before the heap is disposed.
#[derive(Default)]
struct OwnerRegistry {
    pages: HashMap<u64, Weak<RefCell<Arena>>>,
    // Repeated ID reads outside an edit usually belong to the same page.
    // Cache only a weak arena, never an address on the managed heap.
    recent: Option<(u64, Weak<RefCell<Arena>>)>,
}

thread_local! {
    static ARENAS: RefCell<OwnerRegistry> = RefCell::default();
    static GC_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

struct ObservesNodeClearing;

// A GC can interrupt an edit with the arena already borrowed. Never touch
// an owner or allocate here. Other isolates on this thread can only cause
// a redundant observation on demand. No pointer survives isolate reuse.
extern "C" fn observed_gc(
    _isolate: v8::UnsafeRawIsolatePtr,
    _kind: v8::GCType,
    _flags: v8::GCCallbackFlags,
    _data: *mut std::ffi::c_void,
) {
    let _ = GC_EPOCH.try_with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

fn owner_arena(key: u64) -> Rc<RefCell<Arena>> {
    ARENAS
        .with_borrow_mut(|registry| {
            if let Some((cached, arena)) = &registry.recent
                && *cached == key
            {
                return arena.upgrade();
            }
            let arena = registry.pages.get(&key)?;
            registry.recent = Some((key, arena.clone()));
            arena.upgrade()
        })
        .expect("live DOM access outside its owning page thread")
}

fn with_arena<T>(key: u64, op: impl FnOnce(&mut Arena) -> T) -> T {
    op(&mut owner_arena(key).borrow_mut())
}

static API: NodeHeap = NodeHeap {
    numbers: |key| with_arena(key, |arena| arena.numbers.clone()),
    export_pending: |key| with_arena(key, Arena::export_pending),
    export_next_pending: |key, cursor| with_arena(key, |arena| arena.export_next_pending(cursor)),
    readable_pending: |key| {
        with_arena(key, |arena| {
            arena.pending_clears();
            arena.numbers.unissued() - arena.observed_unissued_dead
        })
    },
    lookup: |key, id| {
        let Some(ptr) = access::lookup(key, id) else {
            return std::ptr::null_mut();
        };
        // SAFETY: The incoming tree edge or detached pin covers the DOM borrow.
        unsafe { ptr.as_ref().payload.get() }
    },
    insert: access::insert,
    build_fragment: access::build_fragment,
    has_page: |key, page| {
        with_arena(key, |arena| {
            arena.blocks.get(page).is_some_and(Option::is_some)
        })
    },
    pending_clears: |key| with_arena(key, Arena::pending_clears),
    copy_page: |key, page, emit| {
        with_arena(key, |arena| {
            if let Some(Some(block)) = arena.blocks.get(page) {
                block.inspect(|record, node| emit(node.snapshot_with_links(record.links())));
            }
        })
    },
    may_have_registered_name: |key, filter| {
        with_arena(key, |arena| {
            arena.active_pages.iter().any(|&page| {
                let block = arena.blocks[page].as_ref().expect("active index page");
                block.registered_names.intersects(filter)
            })
        })
    },
    inspect_elements: |key, selection, visit| {
        with_arena(key, |arena| {
            arena.publish_index_entries(selection);
            let include_pending = !matches!(
                selection,
                ElementInspection::Registered(_) | ElementInspection::All
            );
            for &page in &arena.active_pages {
                let block = arena.blocks[page].as_ref().expect("active index page");
                if let ElementInspection::Registered(Some(filter)) = selection
                    && !block.registered_names.intersects(filter)
                {
                    continue;
                }
                block.inspect_records(include_pending, |record, node| {
                    if let Some(element) = node.as_element() {
                        visit(record.id.get(), element);
                    }
                });
            }
        });
    },
    links: |key, id| {
        let ptr = access::lookup(key, id).expect("snapshot of live node");
        // SAFETY: This individual Node clone holds a DOM borrow. Do not
        // take an edge lock or an arena borrow over late publication.
        LINKS.map(|link| unsafe { ptr.as_ref().edge(link).get().map(HeapNode::export_id) })
    },
    read: |key, id, link| {
        let ptr = access::lookup(key, id)?;
        // SAFETY: Read a traced edge on the owner stack without a safepoint.
        unsafe { ptr.as_ref().edge(link).get().map(HeapNode::export_id) }
    },
    write: |key, id, link, target| {
        with_arena(key, |arena| {
            if matches!(link, Link::First | Link::Last | Link::Previous | Link::Next) {
                arena.prepare_edge(id, link);
            }
            if matches!(link, Link::Parent | Link::Document) {
                arena.protect(id, true);
            }
            if let Some(ptr) = arena.lookup(id) {
                arena.write(&ptr, link, target);
            }
        })
    },
    associate: |key, source, target| with_arena(key, |arena| arena.associate(source, target)),
    changed_scope: |key, id| access::protect(key, id),
    discard: access::discard,
    resolve: |key, id| {
        let ptr = access::lookup(key, id)?;
        // SAFETY: the store only dereferences this within its shared borrow.
        Some(unsafe { ptr.as_ref() } as *const dyn moli_dom::native::oilpan::TracedNode)
    },
    splice: access::splice,
    try_append: access::try_append,
    edit: access::edit,
};

// A new primary Context on an existing host must not recognize an old
// holder as its own. Neither this marker nor its weak Realm owns a view.
struct PrimaryQueryKey {
    symbol: v8::Global<v8::Symbol>,
    realm: v8::Weak<v8::Context>,
}

pub(super) struct Graph {
    key: u64,
    arena: Rc<RefCell<Arena>>,
    wrapper_key: std::cell::OnceCell<v8::Global<v8::Symbol>>,
    primary_query_key: std::cell::OnceCell<PrimaryQueryKey>,
    roots: Vec<Persistent<HeapNode>>,
    fallback: RefCell<Vec<(DomHandle, v8::Weak<v8::Object>)>>,
    removed: Vec<(DomHandle, EventCallbackId)>,
}

impl std::fmt::Debug for Graph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Graph")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Drop for Graph {
    fn drop(&mut self) {
        let _ = ARENAS.try_with(|all| {
            let mut registry = all.borrow_mut();
            registry.pages.remove(&self.key);
            if registry
                .recent
                .as_ref()
                .is_some_and(|(key, _)| *key == self.key)
            {
                registry.recent = None;
            }
        });
    }
}

impl Graph {
    pub(super) fn pin_member(&self, id: DomHandle) {
        self.arena.borrow_mut().pin(id);
    }

    // A wrapper in a child or isolated realm still needs its source.
    // That realm manages the wrapper's lifetime. An edge back from the
    // document would keep a retired realm alive.
    pub(super) fn bind_in_other_realm(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: BridgeHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        match handle {
            BridgeHandle::Node(id) => {
                let Some(ptr) = self.arena.borrow_mut().resolve(id) else {
                    return;
                };
                if wrapper.is_api_wrapper() {
                    // SAFETY: This new Node shares the page heap. Its JS
                    // wrapper traces the node, independently of the canonical
                    // main-world wrapper stored on the record.
                    unsafe { v8::Object::wrap::<NODE_TAG, HeapNode>(scope, wrapper, &ptr) }
                } else {
                    self.observe_untraced(scope, id, wrapper);
                }
            }
            BridgeHandle::ClassList(id, _)
            | BridgeHandle::Dataset(id)
            | BridgeHandle::Style(id)
            | BridgeHandle::ComputedStyle(id, _) => {
                self.bind_view_source(scope, id, wrapper);
            }
            BridgeHandle::Window => {}
        }
    }

    fn bind_view_source(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        self.pin_member(id);
        if !self.bind_node_view(scope, id, wrapper, false) {
            self.observe_untraced(scope, id, wrapper);
        }
    }

    // A template without a cppgc slot needs a native root only as long
    // as its JS object survives. Never renew the root merely by ID.
    fn observe_untraced(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        self.pin_member(id);
        self.fallback
            .borrow_mut()
            .push((id, v8::Weak::new(scope, wrapper)));
    }

    pub(super) fn bind(
        &self,
        identity: &BridgeIdentityStore,
        scope: &mut v8::PinScope<'_, '_>,
        handle: BridgeHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        match handle {
            BridgeHandle::Node(id) if wrapper.is_api_wrapper() => {
                let Some(ptr) = self.arena.borrow_mut().resolve(id) else {
                    return false;
                };
                self.bind_record(scope, wrapper, &ptr);
                true
            }
            BridgeHandle::ClassList(id, _)
            | BridgeHandle::Dataset(id)
            | BridgeHandle::Style(id) => {
                self.pin_member(id);
                if self.bind_node_view(scope, id, wrapper, true) {
                    return true;
                }
                // Some interface templates do not have an API wrapper slot.
                // These views can still be linked to the canonical JS owner.
                let name = match handle {
                    BridgeHandle::ClassList(_, kind) => match kind {
                        DomTokenListKind::Class => "moli.dom.classList",
                        DomTokenListKind::Part => "moli.dom.part",
                        DomTokenListKind::Rel => "moli.dom.relList",
                        DomTokenListKind::HtmlFor => "moli.dom.htmlFor",
                        DomTokenListKind::Sizes => "moli.dom.sizes",
                        DomTokenListKind::Controls => "moli.dom.controlsList",
                        DomTokenListKind::Sandbox => "moli.dom.sandbox",
                    },
                    BridgeHandle::Dataset(_) => "moli.dom.dataset",
                    BridgeHandle::Style(_) => "moli.dom.style",
                    _ => unreachable!(),
                };
                if identity.link_view(scope, id, wrapper, name).is_some() {
                    return true;
                }
                self.observe_untraced(scope, id, wrapper);
                false
            }
            BridgeHandle::ComputedStyle(id, _) | BridgeHandle::Node(id) => {
                self.observe_untraced(scope, id, wrapper);
                false
            }
            BridgeHandle::Window => false,
        }
    }

    fn unlink(&mut self) {
        let arena = self.arena.borrow();
        for (id, removed) in self.removed.drain(..) {
            Self::unlink_registration(&arena, id, Registration::Listener(removed));
        }
    }

    fn unlink_registration(arena: &Arena, id: DomHandle, removed: Registration) {
        let Some(ptr) = arena.lookup(id) else {
            return;
        };
        // SAFETY: No allocations or JS entry during the list splice.
        unsafe {
            let node = ptr.as_ref();
            let mut previous: Option<UnsafePtr<NodeAttachment>> = None;
            let mut current = UnsafePtr::new(&node.edges.lock().attachments);
            while let Some(link) = current {
                let next = UnsafePtr::new(&*link.as_ref().next.lock());
                if matches!(&link.as_ref().value, Attachment::Callback(id, _) if *id == removed) {
                    let splice = |edge: &mut Member<NodeAttachment>| match next {
                        Some(ref target) => edge.set(target),
                        None => edge.set(&std::ptr::null_mut()),
                    };
                    if let Some(previous) = previous {
                        splice(&mut previous.as_ref().next.lock());
                    } else {
                        splice(&mut node.edges.lock().attachments);
                    }
                    break;
                }
                previous = Some(link);
                current = next;
            }
        }
    }

    // Publish the native owners before dropping construction roots. This
    // visits dirty slots only. Scanning the weak index is a separate GC job.
    fn publish(&mut self, host: &mut PageScriptHost) -> usize {
        self.unlink();
        let mut roots = host.oilpan_roots();
        self.fallback.get_mut().retain(|(id, wrapper)| {
            if wrapper.is_empty() {
                return false;
            }
            roots.insert(*id);
            true
        });
        let mut pins = {
            let mut arena = self.arena.borrow_mut();
            // IDs are stable within this graph. Reuse a persistent while
            // any native owner still needs it, then bind only new roots.
            self.roots
                .retain(|root| root.get().is_some_and(|node| roots.remove(&node.issued())));
            self.roots.extend(
                roots
                    .into_iter()
                    .filter_map(|id| arena.lookup(id).map(|node| Persistent::new(&node))),
            );
            if self.roots.capacity() > 1024 && self.roots.len() < self.roots.capacity() / 4 {
                self.roots.shrink_to_fit();
            }
            std::mem::take(&mut arena.pins)
        };
        let writes = pins.len();
        let mut arena = self.arena.borrow_mut();
        arena.release_pins(&pins, host);
        pins.clear();
        if arena.pins.is_empty() && pins.capacity() <= 8192 {
            arena.pins = pins;
        }
        writes
    }

    fn reap(&mut self, host: &mut PageScriptHost) -> usize {
        host.bridge.identity.reap_live_collections();
        let (dead, retired) = {
            let mut arena = self.arena.borrow_mut();
            let before = arena.retired;
            let dead = arena.take_dead();
            (dead, arena.retired - before)
        };
        if dead.is_empty() {
            return 0;
        }
        let identity = &host.bridge.identity;
        let mut cache = identity.default_world_wrapper_cache.borrow_mut();
        cache.wrappers.retain(|_, entry| !entry.collected());
        cache.wrappers.release_unused_capacity();
        drop(cache);
        host.retire_oilpan_listeners(&dead);
        host.clear_retired_node_caches(&dead);
        // Include never-numbered leaves in physical GC statistics. Host
        // caches only have entries for the handles in the retirement mask.
        retired
    }

    // A conservative stack root can keep the native tree alive after the
    // last Persistent goes away. Once JS owns the retired realm's wrappers
    // and the DOM has a complete snapshot, the old tree must no longer
    // retain the realm through wrappers, listeners or cached views.
    fn detach_js_edges(&self) {
        let arena = self.arena.borrow();
        for &page in &arena.active_pages {
            let block = arena.blocks[page].as_ref().expect("active index page");
            block.inspect(|record, _| {
                let mut edges = record.edges.lock();
                edges.wrapper = TracedObject::empty();
                edges.attachments.set(&std::ptr::null_mut());
                edges.views.set(&std::ptr::null_mut());
            });
        }
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge) fn traces_dom_nodes(&self) -> bool {
        self.oilpan.is_some()
    }

    // getComputedStyle creates a fresh object. It needs a single edge to
    // its source, without retaining every style ever read from that node.
    pub(in crate::native_bridge) fn bind_computed_style(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        style: v8::Local<'_, v8::Object>,
    ) {
        if let Some(graph) = &self.oilpan {
            graph.bind_view_source(scope, id, style);
        }
    }

    fn link_view(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        view: v8::Local<'_, v8::Object>,
        name: &str,
    ) -> Option<()> {
        let node = self.existing_reflector_id(&BridgeHandle::Node(id))?;
        let owner = self.cached_wrapper(scope, node)?;
        let back = private_key(scope, "moli.dom.owner")?;
        let key = private_key(scope, name)?;
        view.set_private(scope, back, owner.into())?.then_some(())?;
        owner.set_private(scope, key, view.into())?.then_some(())
    }

    pub(in crate::native_bridge) fn trace_listener(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        callback: v8::Local<'_, v8::Object>,
        key: EventCallbackId,
    ) -> bool {
        self.trace_registration(scope, id, callback, Registration::Listener(key))
    }

    fn trace_registration(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        callback: v8::Local<'_, v8::Object>,
        key: Registration,
    ) -> bool {
        let Some(graph) = &self.oilpan else {
            return false;
        };
        graph.pin_member(id);
        let Some(node) = graph.arena.borrow().lookup(id) else {
            return false;
        };
        let value = Attachment::Callback(key, TracedObject::new(scope, callback));
        // SAFETY: The node is reachable through the connected tree or a pin.
        unsafe { node.as_ref() }.attach(scope.get_cpp_heap().unwrap(), value);
        true
    }

    pub(in crate::native_bridge) fn remove_listener_link(
        &mut self,
        node: DomHandle,
        key: EventCallbackId,
    ) {
        if let Some(graph) = &mut self.oilpan {
            if graph.removed.is_empty()
                && let Some(publication) = &graph.arena.borrow().publication
            {
                publication.enqueue();
            }
            graph.removed.push((node, key));
        }
    }

    pub(in crate::native_bridge) fn register_singleton_list(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        list: v8::Local<'_, v8::Object>,
        node: DomHandle,
    ) {
        let Some(graph) = &self.oilpan else {
            self.retain_snapshot_nodes(&[node]);
            return;
        };
        self.singleton_lists
            .push((node, v8::Weak::new(scope, list)));
        graph.pin_member(node);
    }
}

// Keep the frame on the stack during collection small. cppgc conservatively
// scans native stack slots, including unused spill space from a previous
// script turn. Only the graph and scalar counters cross this boundary.
struct PendingCollection {
    graph: Box<Graph>,
    writes: usize,
    delayed: usize,
    started: Instant,
    before: Instant,
}

impl PendingCollection {
    #[inline(never)]
    fn prepare(host: &RefCell<PageScriptHost>, isolate: &mut v8::Isolate) -> Option<Self> {
        let started = Instant::now();
        let mut owner = host.borrow_mut();
        if !owner.can_collect_detached_elements() {
            return None;
        }
        owner.install_oilpan(isolate);
        // Without a cppgc heap, ordinary DOM storage and its strong
        // wrapper cache stay in place. The V8 collection still runs.
        let mut graph = owner.bridge.identity.oilpan.take()?;
        let delayed = graph.reap(&mut owner);
        let writes = graph.publish(&mut owner);
        Some(Self {
            graph,
            writes,
            delayed,
            started,
            before: Instant::now(),
        })
    }

    #[inline(never)]
    fn finish(self, host: &RefCell<PageScriptHost>, trigger: DomGcTrigger) {
        let after = Instant::now();
        let Self {
            mut graph,
            writes,
            delayed,
            started,
            before,
        } = self;
        let mut owner = host.borrow_mut();
        let dead = delayed + graph.reap(&mut owner);
        if graph.arena.borrow().gc_stats {
            let elapsed = after.elapsed().as_micros();
            let prefix = match trigger {
                DomGcTrigger::Explicit => "DOM",
                DomGcTrigger::Scheduled => "DOM_MAINTENANCE",
            };
            #[cfg(feature = "dom-access-stats")]
            if matches!(trigger, DomGcTrigger::Explicit) {
                access_stats::report(graph.key);
            }
            let mut arena = graph.arena.borrow_mut();
            eprintln!(
                "{prefix}_GC,{},{},{},{},{},{},{},{}",
                owner.dom_host().dom().len(),
                arena.allocated - arena.retired,
                std::mem::take(&mut arena.bound),
                dead,
                arena.retired,
                (before - started).as_micros(),
                (after - before).as_micros(),
                elapsed
            );
            eprintln!(
                "{prefix}_INDEX,{},{},{},{},{}",
                arena.allocated,
                arena.numbers.issued(),
                arena.late_issued,
                std::mem::size_of::<Slot>(),
                std::mem::size_of::<HeapNode>()
            );
            eprintln!(
                "{prefix}_ALLOC,{},{},{},{}",
                arena.immediate,
                arena.allocated,
                writes,
                arena.active_pages.len()
            );
        }
        owner.bridge.identity.oilpan = Some(graph);
    }
}

impl PageScriptHost {
    /// The registration keeps an observing object alive through its
    /// target. The reverse link in the observer store is weak.
    pub(crate) fn trace_mutation_registration(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        target: DomHandle,
        observer: v8::Local<'_, v8::Object>,
        id: u32,
    ) -> bool {
        self.bridge
            .identity
            .trace_registration(scope, target, observer, Registration::Mutation(id))
    }

    /// Remove immediately. An observer can synchronously re-register on
    /// the same node with the same ID after disconnect().
    pub(crate) fn unlink_mutation_registration(&self, target: DomHandle, id: u32) {
        if let Some(graph) = &self.bridge.identity.oilpan {
            Graph::unlink_registration(&graph.arena.borrow(), target, Registration::Mutation(id));
        }
    }

    /// Read directly from a canonical wrapper while its V8 local roots the
    /// node. A proxy, foreign realm or unbound wrapper can still use the
    /// validated DOM handle. No Rust borrow crosses a JS call or mutation.
    pub(in crate::native_bridge) fn read_receiver_node<R>(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        receiver: v8::Local<'_, v8::Object>,
        id: DomHandle,
        read: impl FnOnce(NodeRef<'_>) -> R,
    ) -> Option<R> {
        self.with_receiver(scope, receiver, id, |node, _, _| read(node))
    }

    /// The receiver Local retains the entire light tree while looking up
    /// a relative. Finish all payload borrows before allocating a wrapper.
    pub(in crate::native_bridge) fn read_related_node<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
        target: v8::Local<'s, v8::Object>,
        select: impl for<'n> FnOnce(NodeRef<'n>) -> Option<Option<NodeRef<'n>>>,
    ) -> anyhow::Result<(
        *mut Self,
        Option<crate::native_bridge::node::RelatedNode<'s>>,
    )> {
        use crate::native_bridge::node::RelatedNode;
        enum Selection<'s> {
            Ready(RelatedNode<'s>),
            Cold(UnsafePtr<HeapNode>, v8::Local<'s, v8::Context>),
        }
        let (runtime, selected) = Self::read_node_target_in_context(
            scope,
            target,
            true,
            |host, scope, root, canonical| {
                let Some(relative) = select(root)? else {
                    return Some(Selection::Ready(RelatedNode::Null));
                };
                // Keep wrapper pairing for adopted facades and detached
                // documents. A proxy can have a distinct creation context.
                if let Some(context) = canonical
                    && let Some(record) = relative.traced::<HeapNode>()
                    && let Some(graph) = host.bridge.identity.oilpan.as_ref()
                {
                    // The receiver Local roots this light tree. Its live
                    // registration bits can distinguish a cold edge without
                    // locking or opening an empty V8 TracedReference.
                    // A parsed relative may already have a wrapper and
                    // still be reachable only by its traced edges.
                    let wrapped = match record.id.get() {
                        Some(id) => graph.arena.borrow().wrapper_state(id),
                        None => Some(record.has_pending_wrapper()),
                    };
                    if wrapped == Some(true) {
                        if let Some(wrapper) = record.primary_wrapper(scope, host)
                            && wrapper.get_creation_context(scope) == Some(context)
                        {
                            return Some(Selection::Ready(RelatedNode::Wrapper(wrapper)));
                        }
                    } else if wrapped == Some(false)
                        && receiver == target
                        && context == scope.get_current_context()
                        && host.is_page_default_context(context)
                        // SAFETY: Both selectors return only relatives along
                        // light-tree edges of the branded, live receiver.
                        && let Some(node) = unsafe { record.incoming() }
                    {
                        return Some(Selection::Cold(node, context));
                    }
                }
                Some(Selection::Ready(RelatedNode::Handle(relative.id())))
            },
        )?;
        let related = selected.flatten().map(|selection| match selection {
            Selection::Ready(result) => result,
            Selection::Cold(node, context) => {
                // SAFETY: No script, context switch or mutation since
                // inline_receiver validated this graph. The receiver Local
                // still traces the relative through its light-tree edges.
                let host = unsafe { &*runtime };
                let graph = host.bridge.identity.oilpan.as_ref().expect("live receiver");
                graph
                    .fresh_member_wrapper(scope, context, host, &node)
                    .map_or_else(
                        || RelatedNode::Handle(graph.export_handle(&node)),
                        RelatedNode::Wrapper,
                    )
            }
        });
        Ok((runtime, related))
    }

    pub(in crate::native_bridge) fn with_receiver<'s, R>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'_, v8::Object>,
        id: DomHandle,
        read: impl FnOnce(NodeRef<'_>, &v8::PinScope<'s, '_>, bool) -> R,
    ) -> Option<R> {
        if let Some(graph) = &self.bridge.identity.oilpan
            && let Some(ptr) = graph.inline_receiver(scope, receiver)
        {
            // SAFETY: The receiver roots this node through the read.
            // A paired or adopted facade may describe a different handle.
            let node = unsafe { ptr.as_ref() };
            if node.id.get() == Some(id) {
                return Some(read(NodeRef::from_traced(node), scope, true));
            }
        }
        self.dom_host()
            .dom()
            .node_ref(id)
            .map(|root| read(root, scope, false))
    }

    /// Main-world bootstrap can precede or follow binding the Document.
    pub(crate) fn register_node_publication(
        &self,
        environment: &crate::script_vm::RendererPageScriptEnvironment,
    ) {
        let Some(graph) = &self.bridge.identity.oilpan else {
            return;
        };
        let Some(host) = environment.document_host() else {
            return;
        };
        if !std::ptr::eq(host.as_ptr(), self) {
            return;
        }
        let publication = Publication {
            environment: environment.downgrade(),
            host: Rc::downgrade(&host),
        };
        let mut arena = graph.arena.borrow_mut();
        if !arena.pins.is_empty() || !graph.removed.is_empty() {
            publication.enqueue();
        }
        arena.publication = Some(publication);
    }

    /// Visit weak records once without pinning them or exporting a
    /// full Rust snapshot. The fixed memory visitor cannot enter script
    /// or ask for additional DOM data while the page lock is held.
    pub(crate) fn visit_oilpan_memory(
        &self,
        tally: &mut crate::script_vm::DomMemoryVisitor<'_>,
    ) -> bool {
        let Some(graph) = self.bridge.identity.oilpan.as_ref() else {
            return false;
        };
        let arena = graph.arena.borrow();
        for &page in &arena.active_pages {
            let block = arena.blocks[page].as_ref().expect("active index page");
            block.inspect_records(true, |record, node| {
                // SAFETY: inspect skipped cleared entries. Strong links are
                // stable until the visitor returns. There is no safepoint,
                // script or mutation during this read of parent and child.
                let script_parent = node.is_text()
                    && unsafe { record.edge(Link::Parent).get() }.is_some_and(|parent| {
                        unsafe { &*parent.payload.get() }.is_html_element_named("script")
                    });
                tally.record(node, script_parent);
            });
        }
        true
    }

    pub(crate) fn assert_node_heap_owner(&self) {
        assert_eq!(
            self.dom_host().node_heap_key(),
            self.bridge.identity.oilpan.as_ref().map(|graph| graph.key),
            "the active DOM must belong to its Window's node graph"
        );
    }

    pub(crate) fn install_oilpan(&mut self, isolate: &mut v8::Isolate) {
        if self.bridge.identity.oilpan.is_some() {
            return;
        }
        let Some(heap) = isolate.get_cpp_heap() else {
            return;
        };
        let heap = std::ptr::from_ref(heap);
        if isolate.get_slot::<ObservesNodeClearing>().is_none() {
            isolate.set_slot(ObservesNodeClearing);
            isolate.add_gc_epilogue_callback(
                observed_gc,
                std::ptr::null_mut(),
                v8::GCType::kGCTypeScavenge
                    | v8::GCType::kGCTypeMinorMarkSweep
                    | v8::GCType::kGCTypeMarkSweepCompact
                    | v8::GCType::kGCTypeProcessWeakCallbacks,
            );
        }
        static KEY: AtomicU64 = AtomicU64::new(1);
        let key = KEY.fetch_add(1, Ordering::Relaxed);
        let arena = Rc::new(RefCell::new(Arena {
            heap,
            importing: true,
            gc_stats: std::env::var_os("MOLI_DOM_GC_STATS").is_some(),
            numbers: Arc::new(LiveNumbers::new(self.dom_host().dom().len())),
            ..Default::default()
        }));
        ARENAS.with_borrow_mut(|all| all.pages.insert(key, Rc::downgrade(&arena)));
        // SAFETY: the live page owns this graph until it exports ordinary
        // Rust values on teardown. Initial pins cover forward references.
        unsafe { self.dom_host_mut().enter_node_heap(Owner::new(key, &API)) };
        {
            let mut arena = arena.borrow_mut();
            arena.importing = false;
            for (id, links) in std::mem::take(&mut arena.initial) {
                let record = arena.lookup(id).expect("pinned imported node");
                arena.initialize(&record, links);
            }
        }
        self.bridge.identity.oilpan = Some(Box::new(Graph {
            key,
            arena,
            wrapper_key: Default::default(),
            primary_query_key: Default::default(),
            roots: Vec::new(),
            fallback: RefCell::default(),
            removed: Vec::new(),
        }));
        if let Some(environment) = self.page_script_environment() {
            self.register_node_publication(&environment);
        }
    }

    fn oilpan_roots(&mut self) -> HashSet<DomHandle> {
        self.refresh_oilpan_ranges();
        let mut roots = self.detached_node_roots();
        let identity = &mut self.bridge.identity;
        roots.extend(identity.external_nodes.iter().copied());
        identity.singleton_lists.retain(|(id, list)| {
            if list.is_empty() {
                return false;
            }
            roots.insert(*id);
            true
        });
        for handles in identity.static_handle_collections.borrow().untraced_lists() {
            roots.extend(handles.iter().copied());
        }
        identity.live_collections.extend_untraced_roots(&mut roots);
        roots
    }

    pub(crate) fn has_pending_node_publication(&self) -> bool {
        self.bridge.identity.oilpan.as_ref().is_some_and(|graph| {
            (!graph.removed.is_empty() || !graph.arena.borrow().pins.is_empty())
                && self.can_collect_detached_elements()
        })
    }

    // End the synchronous edit at the outer script turn. A V8 collection
    // between turns can now see which trees are no longer owned, even on a
    // busy page that hasn't reached the next memory-pressure sample.
    pub(crate) fn publish_node_edges(&mut self) {
        if let Some(mut graph) = self.bridge.identity.oilpan.take() {
            graph.publish(self);
            self.bridge.identity.oilpan = Some(graph);
        }
    }

    pub(crate) fn collect_detached_elements<R>(
        host: &RefCell<Self>,
        isolate: &mut v8::Isolate,
        trigger: DomGcTrigger,
        collect: impl FnOnce(&mut v8::Isolate) -> R,
    ) -> R {
        host.borrow_mut()
            .bridge
            .traversal
            .prune_collected_wrappers();
        let pending = PendingCollection::prepare(host, isolate);
        let result = collect(isolate);
        if let Some(pending) = pending {
            pending.finish(host, trigger);
        }
        result
    }

    pub(in crate::native_bridge) fn release_oilpan_graph(&mut self) {
        if let Some(mut graph) = self.bridge.identity.oilpan.take() {
            graph.reap(self);
            // retire_inline_wrappers has restored numeric fields. Keep the
            // corresponding live IDs available after dropping the graph.
            graph.restore_inline_reflectors(&mut self.bridge.identity.node_reflectors);
            self.dom_host_mut().leave_node_heap();
            // The snapshot has now issued IDs for all surviving descendants.
            graph.detach_js_edges();
        }
    }
}
