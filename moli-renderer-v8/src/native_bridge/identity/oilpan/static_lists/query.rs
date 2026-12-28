//! querySelectorAll owns a fixed set of nodes, independent of subsequent
//! mutations. Index each group of 32 leaves with another block. Even a
//! full u32 index needs at most six branch reads and one leaf read.
use super::*;
use crate::native_bridge::{
    collections::STATIC_NODE_LIST_PAYLOAD_FIELD, node::RelatedNode, runtime_ptr_from_object,
};

const QUERY_TAG: u16 = 8;
// Static lists leave the live descriptor field unused. The graph's own
// marker here proves both the wrapper type and the canonical world. Field
// three continues to describe all snapshots, including retained documents.
const PRIMARY_QUERY_FIELD: usize = 1;
const BITS: u32 = BLOCK_SIZE.trailing_zeros();
const MASK: usize = BLOCK_SIZE - 1;
const _: () = assert!(BLOCK_SIZE.is_power_of_two());

// A marker belongs to one isolate. It is installed on a fresh template
// only after its exact binding has been published. It is never a JS
// property. It remains useful when a retained document leaves the graph.
struct QueryKeys {
    tree: v8::Global<v8::Symbol>,
    single: v8::Global<v8::Symbol>,
    empty: v8::Global<v8::Symbol>,
}

enum Kind {
    Tree,
    Single,
    Empty,
}

impl QueryKeys {
    fn marker<'s>(scope: &mut v8::PinScope<'s, '_>, len: usize) -> v8::Local<'s, v8::Symbol> {
        fn key(scope: &mut v8::PinScope<'_, '_>) -> v8::Global<v8::Symbol> {
            let marker = v8::Symbol::new(scope, None);
            v8::Global::new(scope, marker)
        }
        if scope.get_slot::<Self>().is_none() {
            let keys = Self {
                tree: key(scope),
                single: key(scope),
                empty: key(scope),
            };
            scope.set_slot(keys);
        }
        let keys = scope.get_slot::<Self>().unwrap();
        v8::Local::new(
            scope,
            match len {
                0 => &keys.empty,
                1 => &keys.single,
                _ => &keys.tree,
            },
        )
    }

    fn kind(scope: &mut v8::PinScope<'_, '_>, wrapper: v8::Local<'_, v8::Object>) -> Option<Kind> {
        let field = wrapper.get_internal_field(scope, STATIC_NODE_LIST_PAYLOAD_FIELD)?;
        let keys = scope.get_slot::<Self>()?;
        if keys.tree == field {
            Some(Kind::Tree)
        } else if keys.single == field {
            Some(Kind::Single)
        } else if keys.empty == field {
            Some(Kind::Empty)
        } else {
            None
        }
    }
}

enum Edges {
    Nodes([Member<HeapNode>; BLOCK_SIZE]),
    Branches([Member<QueryBlock>; BLOCK_SIZE]),
}

struct QueryBlock {
    graph: u64,
    shift: u32,
    edges: Mutex<Edges>,
}

// SAFETY: Every populated edge lives inside this managed block and is
// traced under the construction lock. The published tree is immutable.
unsafe impl GarbageCollected for QueryBlock {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        match &*self.edges.lock() {
            Edges::Nodes(slots) => slots.iter().for_each(|node| visitor.trace(node)),
            Edges::Branches(slots) => slots.iter().for_each(|child| visitor.trace(child)),
        }
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliSelectorNodeList"
    }
}

impl QueryBlock {
    fn allocate(heap: &cppgc::Heap, graph: u64, shift: u32) -> UnsafePtr<Self> {
        let edges = if shift == 0 {
            Edges::Nodes(std::array::from_fn(|_| Member::empty()))
        } else {
            Edges::Branches(std::array::from_fn(|_| Member::empty()))
        };
        let block = Self {
            graph,
            shift,
            edges: Mutex::new(edges),
        };
        // SAFETY: All callers immediately use the result on the owner
        // stack until a traced branch or the result wrapper owns it.
        unsafe { cppgc::make_garbage_collected(heap, block) }
    }

    fn attach(&self, slot: usize, child: &UnsafePtr<Self>) {
        let Edges::Branches(children) = &mut *self.edges.lock() else {
            unreachable!("only a branch can point to another block");
        };
        children[slot].set(child);
    }

    fn append_leaf(&self, heap: &cppgc::Heap, index: usize, leaf: &UnsafePtr<Self>) {
        let slot = (index >> self.shift) & MASK;
        if self.shift == BITS {
            self.attach(slot, leaf);
            return;
        }
        let child = {
            let Edges::Branches(children) = &*self.edges.lock() else {
                unreachable!("inserting a leaf below another leaf");
            };
            // SAFETY: The root and leaf stay on the stack. The parent
            // traces this slot, and construction never removes an edge.
            unsafe { UnsafePtr::new(&children[slot]) }
        };
        // No block lock may span a managed allocation.
        let child = child.unwrap_or_else(|| {
            let child = Self::allocate(heap, self.graph, self.shift - BITS);
            self.attach(slot, &child);
            child
        });
        // SAFETY: The parent already owns this branch.
        unsafe { child.as_ref() }.append_leaf(heap, index, leaf);
    }

    /// # Safety
    /// Only read a published tree. Its wrapper must stay rooted through
    /// every access to the returned slice, including uses of its members.
    #[inline]
    unsafe fn published_leaf(&self, index: usize) -> Option<&[Member<HeapNode>; BLOCK_SIZE]> {
        if index >> self.shift >= BLOCK_SIZE {
            return None;
        }
        let mut block = self;
        loop {
            // SAFETY: No writes or weak edges after publication. Tracing
            // only reads these members, as for HeapNode::edge.
            unsafe {
                match &*block.edges.data_ptr() {
                    Edges::Nodes(nodes) => return Some(nodes),
                    Edges::Branches(children) => {
                        block = children[(index >> block.shift) & MASK].get()?;
                    }
                }
            }
        }
    }

    /// # Safety
    /// Same rooting requirement as published_leaf.
    unsafe fn published_item(&self, index: usize) -> Option<UnsafePtr<HeapNode>> {
        // SAFETY: The caller retains the wrapper. Empty slots in a partial
        // final leaf produce None, just like an index beyond the last leaf.
        unsafe { UnsafePtr::new(&self.published_leaf(index)?[index & MASK]) }
    }

    /// # Safety
    /// The containing snapshot and target must stay rooted throughout this
    /// read of the immutable published edges.
    unsafe fn find_published(&self, target: &HeapNode, range: std::ops::Range<u32>) -> Option<u32> {
        // SAFETY: No writer exists after publication. The range is bounded by
        // the actual snapshot size, with no empty nodes between its endpoints.
        unsafe {
            let mut base = range.start;
            while base < range.end {
                let nodes = self.published_leaf(base as usize)?;
                let offset = base as usize & MASK;
                let count = (BLOCK_SIZE - offset).min((range.end - base) as usize);
                for (i, member) in nodes[offset..offset + count].iter().enumerate() {
                    if std::ptr::eq(member.get()?, target) {
                        return Some(base + i as u32);
                    }
                }
                base += count as u32;
            }
        }
        None
    }

    // Inspection requests numeric identities for the entire snapshot.
    // Publishing a deferred ID can allocate a cppgc index page. Read only
    // immutable slots and never hold the construction lock across export.
    fn append_ids(&self, length: usize, ids: &mut Vec<DomHandle>) {
        for base in (0..length).step_by(BLOCK_SIZE) {
            // SAFETY: The inspector holds the list Local throughout. It
            // reads the private length, so the entire prefix is populated.
            let nodes = unsafe { self.published_leaf(base) }.expect("published query leaf");
            for slot in &nodes[..(length - base).min(BLOCK_SIZE)] {
                // SAFETY: The same holder traces the node through export.
                ids.push(unsafe { slot.get() }.expect("published match").export_id());
            }
        }
    }
}

// Stack only. A selector holds a shared DOM borrow and the receiver roots
// the queried tree. Native resolution pins any detached root until the
// next exclusive publish. No managed pointer enters an off-heap vector.
#[derive(Default)]
struct Matches {
    root: Option<UnsafePtr<QueryBlock>>,
    pending: [Option<UnsafePtr<HeapNode>>; BLOCK_SIZE],
    len: usize,
}

impl Matches {
    fn push(&mut self, heap: &cppgc::Heap, graph: &Graph, node: NodeRef<'_>) {
        // A NodeRef names the Rust payload, not cppgc's object header.
        // Copy a traced incoming edge, never reconstruct a header pointer.
        // The snapshot owns this node directly, even after it is moved.
        // A numeric identity is only needed if no traced edge is available.
        let record = node
            .traced::<HeapNode>()
            // SAFETY: The receiver protects the read-only selector walk
            // through the publication of this match in the traced list.
            .and_then(|record| unsafe { record.incoming() })
            .unwrap_or_else(|| {
                // A scope root need not have an incoming tree edge.
                // Finish any publication before borrowing the arena.
                let id = node.id();
                graph
                    .arena
                    .borrow_mut()
                    .resolve(id)
                    .expect("live selector match")
            });
        // SAFETY: The match is held by the current read-only tree walk.
        debug_assert_eq!(unsafe { record.as_ref() }.id.get(), node.existing_id());
        self.pending[self.len & MASK] = Some(record);
        self.len += 1;
        if self.len & MASK == 0 {
            self.flush(heap, graph.key);
        }
    }

    fn flush(&mut self, heap: &cppgc::Heap, graph: u64) {
        let index = (self.len - 1) & !MASK;
        let leaf = QueryBlock::allocate(heap, graph, 0);
        {
            // SAFETY: The stack holds the fresh leaf. Install each traced
            // member at its final location with the cppgc write barrier.
            let Edges::Nodes(nodes) = &mut *unsafe { leaf.as_ref() }.edges.lock() else {
                unreachable!("fresh leaf");
            };
            for (slot, pending) in nodes.iter_mut().zip(&mut self.pending[..self.len - index]) {
                slot.set(&pending.take().expect("contiguous query matches"));
            }
        }
        let Some(root) = &self.root else {
            self.root = Some(leaf);
            return;
        };
        // SAFETY: Old root and fresh leaf remain on the owner stack through
        // any intervening allocations, including root expansion.
        let shift = unsafe { root.as_ref() }.shift;
        if index >> shift >= BLOCK_SIZE {
            let branch = QueryBlock::allocate(heap, graph, shift + BITS);
            unsafe { branch.as_ref() }.attach(0, root);
            self.root = Some(branch);
        }
        let root = self.root.as_ref().unwrap();
        unsafe { root.as_ref() }.append_leaf(heap, index, &leaf);
    }
}

impl PageScriptHost {
    /// querySelector has the same member identity rules as a static query,
    /// but its match is consumed immediately, without constructing a list.
    /// The caller resolves the receiver again after DOMString conversion.
    pub(in crate::native_bridge) fn query_selector_result<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
        root: DomHandle,
        selector: &str,
    ) -> Result<RelatedNode<'s>, moli_selector::SelectorError> {
        enum Hit {
            Member(UnsafePtr<HeapNode>),
            Handle(DomHandle),
        }

        let context = scope.get_current_context();
        if self.is_primary_view_realm(scope, context)
            && let Some(graph) = &self.bridge.identity.oilpan
            && let Some((runtime, realm, owner)) = Self::inline_node_target(scope, receiver, true)
            && std::ptr::eq(runtime, self)
            && realm == context
            // SAFETY: This exact Local traces the active graph's bound node.
            && unsafe { owner.as_ref() }.id.get() == Some(root)
        {
            let hit = self.map_query_selector(Some(root), selector, |match_node| {
                if let Some(node) = match_node.traced::<HeapNode>()
                    // SAFETY: Only light-tree descendants can match. The
                    // receiver Local retains this path through publication.
                    && let Some(member) = unsafe { node.incoming() }
                {
                    return Hit::Member(member);
                }
                Hit::Handle(match_node.id())
            })?;
            // No selector or native payload borrow survives into allocation.
            return Ok(match hit {
                None => RelatedNode::Null,
                Some(Hit::Handle(id)) => RelatedNode::Handle(id),
                Some(Hit::Member(member)) => graph
                    .member_wrapper(scope, context, self, &member)
                    .filter(|wrapper| wrapper.get_creation_context(scope) == Some(context))
                    .map_or_else(
                        || RelatedNode::Handle(graph.export_handle(&member)),
                        RelatedNode::Wrapper,
                    ),
            });
        }

        // Preserve receiver-realm wrapping and private pairings for isolated
        // worlds, retained documents, proxies and cross-Page adoption.
        Ok(self
            .query_selector(Some(root), selector)?
            .map_or(RelatedNode::Null, RelatedNode::Handle))
    }

    pub(in crate::native_bridge) fn can_trace_static_query(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        let identity = &self.bridge.identity;
        let context = scope.get_current_context();
        if identity.oilpan.is_none()
            || crate::util::page_context_is_detached_document(context)
            || crate::dom_parser::ForeignNodeKey::exists(scope)
        {
            return false;
        }
        let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() else {
            return false;
        };
        (Rc::ptr_eq(&cache, &identity.default_world_wrapper_cache)
            && self.page_default_context(scope) == Some(context))
            || identity.is_active_isolated_cache(context, &cache)
    }

    /// Called on the fresh static template, in the receiver's own active
    /// context. Only cppgc allocation can interrupt the native traversal.
    pub(in crate::native_bridge) fn bind_static_query<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        holder: &mut v8::Local<'s, v8::Object>,
        root: DomHandle,
        selector: &str,
    ) -> Result<(usize, v8::Local<'s, v8::Symbol>), moli_selector::SelectorError> {
        let graph = self
            .bridge
            .identity
            .oilpan
            .as_ref()
            .expect("live query graph");
        let heap = scope.get_cpp_heap().expect("installed node heap");
        let mut matches = Matches::default();
        self.visit_selector_all(Some(root), selector, &mut |node| {
            matches.push(heap, graph, node)
        })?;
        if matches.len > 1 && matches.len & MASK != 0 {
            matches.flush(heap, graph.key);
        }
        // V8 requires a fast JSArray from the bulk conversion callback.
        // Bound its temporary handle count by the result size, independent
        // of the page's allocation history or the number of issued IDs.
        // Use the plain indexed template for oversized results. This never
        // runs script, and matches remains on the stack until publication.
        const MAX_BULK_MEMBERS: usize = 1 << 16;
        if matches.len > MAX_BULK_MEMBERS {
            *holder = self.bridge.bindings.new_static_node_list(scope);
        }
        let wrapper = *holder;
        // SAFETY: The fresh API wrapper has no prior binding. It takes over
        // the stack root before any script can observe this result. The
        // private marker installed next identifies the exact tag.
        unsafe {
            if let Some(tree) = &matches.root {
                v8::Object::wrap::<QUERY_TAG, QueryBlock>(scope, wrapper, tree);
            } else if let Some(single) = &matches.pending[0] {
                v8::Object::wrap::<SINGLETON_TAG, HeapNode>(scope, wrapper, single);
            }
        }
        if matches.root.is_some() {
            let context = scope.get_current_context();
            if self.is_page_default_context(context) {
                let key = graph.primary_query_key.get_or_init(|| PrimaryQueryKey {
                    symbol: v8::Global::new(scope, v8::Symbol::new(scope, None)),
                    realm: v8::Weak::new(scope, context),
                });
                if key.realm == context {
                    assert!(wrapper.set_internal_field(
                        PRIMARY_QUERY_FIELD,
                        v8::Local::new(scope, &key.symbol).into()
                    ));
                }
            }
        }
        Ok((matches.len, QueryKeys::marker(scope, matches.len)))
    }

    // Only a Local to the holder can keep all the nodes rooted. Keep the
    // unwrapped tree inside this call and return handles or owned results.
    #[inline]
    fn with_primary_query<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        visit: impl FnOnce(
            &mut v8::PinScope<'s, '_>,
            v8::Local<'s, v8::Context>,
            *mut Self,
            &Self,
            &Graph,
            &QueryBlock,
        ) -> R,
    ) -> Option<R> {
        let context = scope.get_current_context();
        let runtime = crate::util::active_document_host_from_context_slot(context)?;
        // SAFETY: The current active context keeps this host alive. There
        // is no script entry or mutation during marker and member checks.
        let host = unsafe { &*runtime };
        let graph = host.bridge.identity.oilpan.as_ref()?;
        let key = graph.primary_query_key.get()?;
        if key.realm != context
            || key.symbol != wrapper.get_internal_field(scope, PRIMARY_QUERY_FIELD)?
            || !host.is_primary_view_realm(scope, context)
        {
            return None;
        }
        // SAFETY: Only bind_static_query installs this graph-local key,
        // exclusively after binding QUERY_TAG on a primary API wrapper.
        // The holder Local roots its immutable tree and traced nodes.
        let tree = unsafe { v8::Object::unwrap::<QUERY_TAG, QueryBlock>(scope, wrapper)? };
        let tree = unsafe { tree.as_ref() };
        if tree.graph != graph.key {
            return None;
        }
        Some(visit(scope, context, runtime, host, graph, tree))
    }

    /// Resolve both initial publication and repeat reads from the immutable
    /// snapshot. The generic wrapper factory only needs an ID when a member
    /// requires a different binding or is registered in another realm.
    #[inline]
    pub(in crate::native_bridge) fn primary_query_member<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        index: usize,
    ) -> Option<(*mut Self, RelatedNode<'s>)> {
        Self::with_primary_query(
            scope,
            wrapper,
            |scope, context, runtime, host, graph, tree| {
                // SAFETY: The holder roots the published snapshot.
                let result = match unsafe { tree.published_item(index) } {
                    None => RelatedNode::Null,
                    Some(node) => match graph.member_wrapper(scope, context, host, &node) {
                        Some(wrapper) => RelatedNode::Wrapper(wrapper),
                        // SAFETY: The holder retains the record through this copy.
                        None => RelatedNode::Handle(unsafe { node.as_ref().export_id() }),
                    },
                };
                (runtime, result)
            },
        )
    }

    /// Fill a prefix without resolving the holder, context or tree for
    /// every element. Stop at the first special binding. Only the caller
    /// may enter script through the usual indexed fallback.
    pub(in crate::native_bridge) fn append_primary_query_values<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        length: usize,
        entries: &mut Vec<v8::Local<'s, v8::Value>>,
    ) {
        Self::with_primary_query(scope, wrapper, |scope, context, _, host, graph, tree| {
            let mut wrappers = graph.members(context, host);
            for base in (0..length).step_by(BLOCK_SIZE) {
                // SAFETY: The holder Local roots these immutable edges
                // throughout allocation and publication of each wrapper.
                let Some(leaf) = (unsafe { tree.published_leaf(base) }) else {
                    return;
                };
                for member in &leaf[..(length - base).min(BLOCK_SIZE)] {
                    // SAFETY: The published leaf is rooted by the same holder.
                    let Some(node) = (unsafe { UnsafePtr::new(member) }) else {
                        return;
                    };
                    let Some(item) = wrappers.get(scope, &node) else {
                        return;
                    };
                    entries.push(item.into());
                }
            }
        });
    }

    pub(in crate::native_bridge) fn query_snapshot_ids<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
    ) -> Option<Arc<[DomHandle]>> {
        let snapshot = Snapshot::open(scope, wrapper)?;
        // SAFETY: The wrapper Local holds this tree until the ID copy ends.
        unsafe {
            match snapshot {
                Snapshot::Empty => Some(Arc::from([])),
                Snapshot::Single(node) => Some(Arc::from([node.as_ref().export_id()])),
                Snapshot::Tree(root) => {
                    let length =
                        crate::native_bridge::collections::static_node_list_length(scope, wrapper);
                    let mut ids = Vec::with_capacity(length);
                    root.as_ref().append_ids(length, &mut ids);
                    debug_assert_eq!(ids.len(), length);
                    Some(ids.into())
                }
            }
        }
    }

    pub(in crate::native_bridge) fn static_query_index_of<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        holder: v8::Local<'s, v8::Object>,
        needle: v8::Local<'s, v8::Object>,
        range: std::ops::Range<u32>,
    ) -> Option<u32> {
        if holder.get_creation_context(scope)? != scope.get_current_context() {
            return None;
        }
        let Snapshot::Tree(snapshot) = Snapshot::open(scope, holder)? else {
            return None;
        };
        let runtime = runtime_ptr_from_object(scope, holder).ok()?;
        // SAFETY: The holder roots its immutable query and the needle
        // roots its node. No callback, payload borrow or allocation while
        // comparing native identities. Do not use a different world's cache.
        unsafe {
            let host = &*runtime;
            let graph = host.bridge.identity.oilpan.as_ref()?;
            let root = snapshot.as_ref();
            if root.graph != graph.key || !host.can_read_primary_views(scope) {
                return None;
            }
            let target = graph.inline_receiver(scope, needle)?;
            let node = target.as_ref();
            let wrapper = node.primary_wrapper(scope, host)?;
            if wrapper != needle {
                return None;
            }
            Some(root.find_published(node, range).unwrap_or(u32::MAX))
        }
    }

    pub(in crate::native_bridge) fn query_snapshot_item<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        index: usize,
    ) -> Option<(*mut Self, RelatedNode<'s>)> {
        let snapshot = Snapshot::open(scope, wrapper)?;
        // SAFETY: The list Local roots its immutable entries through
        // lookup and any direct wrapper allocation. Keep only a cppgc
        // handle on the stack. Never carry a node payload across either.
        let (member, source) = unsafe {
            match snapshot {
                Snapshot::Empty => (None, None),
                Snapshot::Single(node) if index == 0 => {
                    // A singleton has no query block. An unnumbered node
                    // still identifies the graph which owns its payload.
                    // It cannot have a mutable borrow before publication.
                    let record = node.as_ref();
                    let graph = record
                        .id
                        .get()
                        .is_none()
                        .then(|| (*record.payload.get()).unissued_owner());
                    (Some(node), graph)
                }
                Snapshot::Single(_) => (None, None),
                Snapshot::Tree(root) => {
                    let root = root.as_ref();
                    (root.published_item(index), Some(root.graph))
                }
            }
        };
        if let (Some(node), Some(key)) = (&member, source) {
            let context = scope.get_current_context();
            if let Some(runtime) = crate::util::active_document_host_from_context_slot(context) {
                // SAFETY: The context owns this live host. A graph key is
                // unique to one installation, including across navigation.
                let host = unsafe { &*runtime };
                if let Some(graph) = &host.bridge.identity.oilpan
                    && graph.key == key
                    && host.is_primary_view_realm(scope, context)
                    && let Some(wrapper) = graph.member_wrapper(scope, context, host, node)
                {
                    return Some((runtime, RelatedNode::Wrapper(wrapper)));
                }
            }
        }
        // Numeric singletons and foreign or retired contexts still need
        // the holder's original host for identity and adoption pairing.
        let runtime = runtime_ptr_from_object(scope, wrapper).ok()?;
        let item = member.map_or(RelatedNode::Null, |node| {
            // SAFETY: The holder traces its node. Retirement publishes
            // all surviving IDs before the graph leaves the native heap.
            RelatedNode::Handle(unsafe { node.as_ref().export_id() })
        });
        Some((runtime, item))
    }
}

enum Snapshot {
    Empty,
    Single(UnsafePtr<HeapNode>),
    Tree(UnsafePtr<QueryBlock>),
}

impl Snapshot {
    fn open(scope: &mut v8::PinScope<'_, '_>, wrapper: v8::Local<'_, v8::Object>) -> Option<Self> {
        let kind = QueryKeys::kind(scope, wrapper)?;
        if !wrapper.is_api_wrapper() {
            return None;
        }
        // SAFETY: The exact holder carries a private symbol set only by
        // bind_static_query after publication. Neither script nor the
        // caller can supply the tag, and no public length is consulted.
        unsafe {
            Some(match kind {
                Kind::Empty => Self::Empty,
                Kind::Single => Self::Single(v8::Object::unwrap::<SINGLETON_TAG, HeapNode>(
                    scope, wrapper,
                )?),
                Kind::Tree => {
                    Self::Tree(v8::Object::unwrap::<QUERY_TAG, QueryBlock>(scope, wrapper)?)
                }
            })
        }
    }
}
