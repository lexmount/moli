//! One object per live node. The DOM and GC read the same six Member
//! fields. The index supplies weak ID lookup and temporary construction
//! roots. No node payload or parallel tree is stored in the index.
mod access;
use super::*;
use crate::native_bridge::EventCallbackId;
use crate::util::{RealmObjectHandle, private_key};
use moli_dom::native::oilpan::{LINKS, Link, NodeHeap, Owner};
use moli_dom::native::{Node, NodeType};
use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use v8::cppgc::{self, GarbageCollected, GcCell, Member, Persistent, UnsafePtr, WeakMember};

const NODE_TAG: u16 = 3;
const PAGE: usize = 256;
type Mask = [u64; PAGE / 64];
type TracedObject = v8::TracedReference<v8::Object>;

// Keep identity and tree links adjacent so following an edge need not
// load the element payload or the JS wrapper.
#[repr(C)]
struct HeapNode {
    id: DomHandle,
    edges: parking_lot::Mutex<[Member<Self>; 6]>,
    // Only the owning live store can borrow the payload. GC traces the
    // links separately, never reading the Rust data during an edit.
    payload: UnsafeCell<Node>,
    wrapper: GcCell<TracedObject>,
    listeners: GcCell<Member<Listener>>,
}

// SAFETY: All outgoing edges are visited. The visitor never enters the DOM,
// a Rust callback registry, or the JS execution context.
unsafe impl GarbageCollected for HeapNode {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        for edge in self.edges.lock().iter() {
            visitor.trace(edge);
        }
        visitor.trace(&self.wrapper);
        visitor.trace(&self.listeners);
    }
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliDOMNode"
    }
}

struct Listener {
    id: EventCallbackId,
    callback: TracedObject,
    next: GcCell<Member<Self>>,
}

// SAFETY: Both outgoing edges are always traced. The ID is a scalar.
unsafe impl GarbageCollected for Listener {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        visitor.trace(&self.callback);
        visitor.trace(&self.next);
    }
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliDOMListener"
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
    live: Mask,
    detached: Mask,
    temporary: Mask,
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
            live: [0; 4],
            detached: [0; 4],
            temporary: [0; 4],
        }
    }

    fn page(&self) -> &IndexPage {
        self.root.get().unwrap()
    }
}

fn bit(id: DomHandle) -> (usize, u64) {
    (id.index() % PAGE / 64, 1 << (id.index() % 64))
}

fn members(page: usize, mask: Mask) -> impl Iterator<Item = DomHandle> {
    mask.into_iter()
        .enumerate()
        .flat_map(move |(word, mut bits)| {
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let id = DomHandle::new(page * PAGE + word * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
                Some(id)
            })
        })
}

#[derive(Default)]
struct Arena {
    heap: *const cppgc::Heap,
    importing: bool,
    initial: Vec<(DomHandle, [Option<DomHandle>; 6])>,
    blocks: Vec<Option<Box<Block>>>,
    pins: Vec<DomHandle>,
    immediate: usize,
    allocated: usize,
    retired: usize,
    bound: usize,
}

impl HeapNode {
    /// Read a strong slot on the sole mutator. Only the tracer can run
    /// concurrently with this read. It takes the write/trace lock but
    /// reads strong slots by shared reference. Keep weak slots separate:
    /// cppgc can clear them.
    ///
    /// # Safety
    /// On the owner thread, with no edge write in progress. The caller
    /// must finish reading the slot before reentry or any write.
    #[inline]
    unsafe fn edge(&self, link: Link) -> &Member<Self> {
        // SAFETY: Writers and tracing still take the mutex. There is only
        // one writer, on this thread, and neither reader changes the slot.
        unsafe { &(*self.edges.data_ptr())[link as usize] }
    }

    fn has_edge(&self, link: Link) -> bool {
        // SAFETY: called by the owner while publishing construction pins.
        unsafe { UnsafePtr::new(self.edge(link)).is_some() }
    }

    fn links(&self) -> [Option<DomHandle>; 6] {
        let edges = self.edges.lock();
        // SAFETY: each field is traced, and the caller holds the source live.
        std::array::from_fn(|i| unsafe { edges[i].get().map(|target| target.id) })
    }
}

impl Block {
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

impl Arena {
    fn allocate(&mut self, key: u64, mut node: Node) {
        // SAFETY: only the registered document owner enters this method,
        // from installation until the page releases its graph before teardown.
        let heap = unsafe { &*self.heap };
        let id = node.id();
        // SAFETY: this node belongs to this registered page until teardown.
        let links = node.enter_heap(unsafe { Owner::new(key, &API) });
        let index = id.index() / PAGE;
        if self.blocks.len() <= index {
            self.blocks.resize_with(index + 1, || None);
        }
        let block = self.blocks[index].get_or_insert_with(|| Box::new(Block::new(heap)));
        let (word, mask) = bit(id);
        assert_eq!(block.live[word] & mask, 0);
        let record = HeapNode {
            id,
            payload: UnsafeCell::new(node),
            edges: parking_lot::Mutex::new(std::array::from_fn(|_| Member::empty())),
            wrapper: GcCell::new(TracedObject::empty()),
            listeners: GcCell::new(Member::empty()),
        };
        // SAFETY: A stack pointer until both barriered slots are set. The
        // construction pin survives until the first publication of this ID.
        let record = unsafe { cppgc::make_garbage_collected(heap, record) };
        {
            let slot = &mut block.page().0.lock()[id.index() % PAGE];
            slot.pin.set(&record);
            slot.weak.set(&record);
        }
        block.live[word] |= mask;
        block.temporary[word] |= mask;
        self.allocated += 1;
        self.pins.push(id);
        if self.importing {
            // Parser IDs may point forward. Keep everything pinned for the
            // two-pass import and discard the input links immediately after.
            self.initial.push((id, links));
        } else {
            self.immediate += 1;
            self.initialize(&record, links);
        }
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
        // between lookup and the barriered store. Trace takes the same lock.
        let mut edges = unsafe { ptr.as_ref() }.edges.lock();
        let slot = &mut edges[link as usize];
        if let Some(target) = target {
            slot.set(&target);
        } else {
            slot.set(&std::ptr::null_mut());
        }
    }

    fn lookup(&self, id: DomHandle) -> Option<UnsafePtr<HeapNode>> {
        let block = self.blocks.get(id.index() / PAGE)?.as_ref()?;
        // SAFETY: Always used on the owner stack. A cleared weak slot is None.
        unsafe { UnsafePtr::new(&block.page().0.lock()[id.index() % PAGE].weak) }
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
            slot.pin.set(&slot.weak);
        }
        block.temporary[word] |= mask;
        self.pins.push(id);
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
                } else {
                    block.detached[word] |= mask;
                    !ordinary(record, node)
                        || node.owner_document() != Some(document)
                        || host.oilpan_detached_owner(id)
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
        block.live[word] &= !mask;
        block.detached[word] &= !mask;
        block.temporary[word] &= !mask;
        self.retired += 1;
        let slot = &mut block.page().0.lock()[id.index() % PAGE];
        slot.pin.set(&std::ptr::null_mut());
        slot.weak.set(&std::ptr::null_mut());
    }

    fn take_dead(&mut self) -> Vec<DomHandle> {
        let mut dead = Vec::new();
        for (index, entry) in self.blocks.iter_mut().enumerate() {
            let Some(block) = entry else { continue };
            if block.detached == [0; 4] {
                continue;
            }
            {
                let slots = block.root.get().unwrap().0.lock();
                for id in members(index, block.detached) {
                    // SAFETY: All weak members are traced by the rooted page.
                    if unsafe { slots[id.index() % PAGE].weak.get() }.is_none() {
                        let (word, mask) = bit(id);
                        block.live[word] &= !mask;
                        block.detached[word] &= !mask;
                        dead.push(id);
                    }
                }
            }
            if block.live == [0; 4] {
                *entry = None;
            }
        }
        self.retired += dead.len();
        dead
    }
}

fn ordinary(record: &HeapNode, node: &Node) -> bool {
    match node.node_type() {
        NodeType::Element => node.as_element().is_some_and(|e| {
            e.namespace() == "http://www.w3.org/1999/xhtml"
                && e.custom_element_state() == moli_dom::native::CustomElementState::Uncustomized
                && matches!(e.local_name(), "div" | "span" | "section" | "p" | "b" | "i")
        }),
        NodeType::Text | NodeType::Comment => true,
        NodeType::DocumentFragment => {
            !record.has_edge(Link::First)
                && node.data().as_document_fragment().unwrap().host().is_none()
        }
        _ => false,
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
    lookup: |key, id| {
        let Some(ptr) = access::lookup(key, id) else {
            return std::ptr::null_mut();
        };
        // SAFETY: The incoming tree edge or detached pin covers the DOM borrow.
        unsafe { ptr.as_ref().payload.get() }
    },
    insert: |key, node| with_arena(key, |arena| arena.allocate(key, node)),
    has_page: |key, page| {
        with_arena(key, |arena| {
            arena.blocks.get(page).is_some_and(Option::is_some)
        })
    },
    copy_page: |key, page, emit| {
        with_arena(key, |arena| {
            if let Some(Some(block)) = arena.blocks.get(page) {
                block.inspect(|record, node| emit(node.snapshot_with_links(record.links())));
            }
        })
    },
    inspect_elements: |key, visit| {
        with_arena(key, |arena| {
            for block in arena.blocks.iter().flatten() {
                block.inspect(|_, node| {
                    if let Some(element) = node.as_element() {
                        visit(node.id(), element);
                    }
                });
            }
        });
    },
    links: |key, id| {
        with_arena(key, |arena| {
            let ptr = arena.lookup(id).expect("snapshot of live node");
            // SAFETY: the caller holds a reference to the live node.
            unsafe { ptr.as_ref().links() }
        })
    },
    read: |key, id, link| {
        let ptr = access::lookup(key, id)?;
        // SAFETY: Read a traced edge on the owner stack without a safepoint.
        unsafe { ptr.as_ref().edge(link).get().map(|n| n.id) }
    },
    write: |key, id, link, target| {
        with_arena(key, |arena| {
            if matches!(link, Link::Parent | Link::Document) {
                arena.protect(id, true);
            }
            if let Some(ptr) = arena.lookup(id) {
                arena.write(&ptr, link, target);
            }
        })
    },
    changed_scope: |key, id| access::protect(key, id),
    discard: access::discard,
    resolve: |key, id| {
        let ptr = access::lookup(key, id)?;
        // SAFETY: the store only dereferences this within its shared borrow.
        Some(unsafe { ptr.as_ref() } as *const dyn moli_dom::native::oilpan::TracedNode)
    },
    splice: access::splice,
    edit: access::edit,
};

pub(super) struct Graph {
    key: u64,
    arena: Rc<RefCell<Arena>>,
    roots: Vec<Persistent<HeapNode>>,
    fallback: RefCell<HashSet<DomHandle>>,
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

    pub(super) fn pin_components(&mut self) {
        let mut arena = self.arena.borrow_mut();
        for i in 0..arena.blocks.len() {
            if let Some(block) = arena.blocks[i].as_ref() {
                for id in members(i, block.detached) {
                    arena.pin(id);
                }
            }
        }
    }

    // A foreign realm owns its own wrapper cache and release policy. Only
    // retain the raw DOM value here, never that realm's JS object.
    pub(super) fn retain_native_only(&self, id: DomHandle) {
        self.fallback.borrow_mut().insert(id);
        self.pin_member(id);
    }

    pub(super) fn bind(
        &self,
        identity: &BridgeIdentityStore,
        scope: &mut v8::PinScope<'_, '_>,
        handle: BridgeHandle,
        wrapper: v8::Local<'_, v8::Object>,
        entry: &mut BridgeCachedWrapper,
    ) {
        let id = match handle {
            BridgeHandle::Node(id) if wrapper.is_api_wrapper() => {
                let mut arena = self.arena.borrow_mut();
                arena.pin(id);
                let Some(ptr) = arena.lookup(id) else { return };
                let reference = TracedObject::new(scope, wrapper);
                // SAFETY: The canonical wrapper and the record have the same
                // heap. A pin or a connected tree protects the record here.
                unsafe {
                    ptr.as_ref().wrapper.set(scope, reference);
                    v8::Object::wrap::<NODE_TAG, HeapNode>(scope, wrapper, &ptr);
                }
                arena.bound += 1;
                id
            }
            BridgeHandle::ClassList(id, _) | BridgeHandle::Dataset(id) => {
                let name = match handle {
                    BridgeHandle::ClassList(_, DomTokenListKind::Class) => "moli.dom.classList",
                    BridgeHandle::Dataset(_) => "moli.dom.dataset",
                    _ => {
                        self.fallback.borrow_mut().insert(id);
                        return;
                    }
                };
                if identity.link_view(scope, id, wrapper, name).is_none() {
                    self.fallback.borrow_mut().insert(id);
                    return;
                }
                id
            }
            BridgeHandle::Style(id)
            | BridgeHandle::ComputedStyle(id, _)
            | BridgeHandle::Node(id) => {
                self.fallback.borrow_mut().insert(id);
                return;
            }
            BridgeHandle::Window => return,
        };
        self.pin_member(id);
        entry.wrapper =
            RealmObjectHandle::Traced(v8::Weak::new(scope, wrapper), WrapperLifetime::Detachable);
    }

    fn unlink(&mut self, isolate: &mut v8::Isolate) {
        let arena = self.arena.borrow();
        for (id, removed) in self.removed.drain(..) {
            let Some(ptr) = arena.lookup(id) else {
                continue;
            };
            // SAFETY: No allocations or JS entry during the list splice.
            unsafe {
                let head = &ptr.as_ref().listeners;
                let mut previous: Option<UnsafePtr<Listener>> = None;
                let mut current = UnsafePtr::new(head.get(isolate));
                while let Some(link) = current {
                    let next = UnsafePtr::new(link.as_ref().next.get(isolate));
                    if link.as_ref().id == removed {
                        let edge = previous.as_ref().map_or(head, |p| &p.as_ref().next);
                        if let Some(next) = next {
                            edge.get_mut(isolate).set(&next);
                        } else {
                            edge.get_mut(isolate).set(&Member::<Listener>::empty());
                        }
                        break;
                    }
                    previous = Some(link);
                    current = next;
                }
            }
        }
    }

    fn prepare(&mut self, host: &mut PageScriptHost, isolate: &mut v8::Isolate) -> (usize, usize) {
        let delayed = self.reap(host);
        self.unlink(isolate);
        let mut roots = host.oilpan_roots();
        roots.extend(self.fallback.borrow().iter().copied());
        let mut pins = {
            let mut arena = self.arena.borrow_mut();
            self.roots = roots
                .into_iter()
                .filter_map(|id| arena.lookup(id).map(|p| Persistent::new(&p)))
                .collect();
            std::mem::take(&mut arena.pins)
        };
        let writes = pins.len();
        let mut arena = self.arena.borrow_mut();
        arena.release_pins(&pins, host);
        pins.clear();
        if arena.pins.is_empty() && pins.capacity() <= 8192 {
            arena.pins = pins;
        }
        (writes, delayed)
    }

    fn reap(&mut self, host: &mut PageScriptHost) -> usize {
        let dead = self.arena.borrow_mut().take_dead();
        if dead.is_empty() {
            return 0;
        }
        let identity = &host.bridge.identity;
        let mut cache = identity.default_world_wrapper_cache.borrow_mut();
        cache.wrappers.retain(|_, entry| !entry.collected());
        cache.wrappers.release_unused_capacity();
        drop(cache);
        host.retire_oilpan_listeners(&dead);
        host.dom_host_mut().reap_oilpan_nodes(&dead);
        host.clear_retired_element_layout(&dead);
        dead.len()
    }
}

impl BridgeIdentityStore {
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
        let Some(graph) = &self.oilpan else {
            return false;
        };
        graph.pin_member(id);
        let Some(node) = graph.arena.borrow().lookup(id) else {
            return false;
        };
        // SAFETY: The node is reachable through the connected tree or a pin.
        // Publish the stack-only new link immediately to its traced owner.
        unsafe {
            let head = &node.as_ref().listeners;
            let link = Listener {
                id: key,
                callback: TracedObject::new(scope, callback),
                next: GcCell::new(Member::new(head.get(scope))),
            };
            let ptr = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), link);
            head.get_mut(scope).set(&ptr);
        }
        true
    }

    pub(in crate::native_bridge) fn remove_listener_link(
        &mut self,
        node: DomHandle,
        key: EventCallbackId,
    ) {
        if let Some(graph) = &mut self.oilpan {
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
            self.retain_snapshot_nodes(scope, &[node]);
            return;
        };
        self.singleton_lists
            .push((node, v8::Weak::new(scope, list)));
        graph.pin_member(node);
    }
}

impl PageScriptHost {
    pub(crate) fn install_oilpan(&mut self, isolate: &mut v8::Isolate) {
        if self.bridge.identity.oilpan.is_some() {
            return;
        }
        let Some(heap) = isolate.get_cpp_heap() else {
            return;
        };
        static KEY: AtomicU64 = AtomicU64::new(1);
        let key = KEY.fetch_add(1, Ordering::Relaxed);
        let arena = Rc::new(RefCell::new(Arena {
            heap,
            importing: true,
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
            roots: Vec::new(),
            fallback: RefCell::default(),
            removed: Vec::new(),
        }));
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
        for handles in identity.static_handle_collections.borrow().handles.values() {
            roots.extend(handles.iter().copied());
        }
        roots.extend(identity.live_collections.descriptors.iter().map(|d| d.root));
        roots
    }

    pub(super) fn collect_oilpan_nodes<R>(
        host: &RefCell<Self>,
        isolate: &mut v8::Isolate,
        collect: impl FnOnce(&mut v8::Isolate) -> R,
    ) -> R {
        let started = Instant::now();
        let (mut graph, (writes, delayed)) = {
            let mut owner = host.borrow_mut();
            if !owner.can_collect_detached_elements()
                || owner
                    .bridge
                    .identity
                    .isolated_world_wrapper_caches
                    .is_some()
            {
                drop(owner);
                return collect(isolate);
            }
            owner.install_oilpan(isolate);
            let mut graph = owner.bridge.identity.oilpan.take().unwrap();
            let stats = graph.prepare(&mut owner, isolate);
            (graph, stats)
        };
        let before = Instant::now();
        let result = collect(isolate);
        let after = Instant::now();
        let mut owner = host.borrow_mut();
        let dead = delayed + graph.reap(&mut owner);
        if std::env::var_os("MOLI_DOM_GC_STATS").is_some() {
            let elapsed = after.elapsed().as_micros();
            let mut arena = graph.arena.borrow_mut();
            eprintln!(
                "DOM_GC,{},{},{},{},{},{},{},{}",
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
                "DOM_ALLOC,{},{},{},{}",
                arena.immediate,
                arena.allocated,
                writes,
                arena.blocks.iter().flatten().count()
            );
        }
        owner.bridge.identity.oilpan = Some(graph);
        result
    }

    pub(in crate::native_bridge) fn release_oilpan_graph(&mut self) {
        if let Some(mut graph) = self.bridge.identity.oilpan.take() {
            graph.reap(self);
            self.dom_host_mut().leave_node_heap();
        }
    }
}
