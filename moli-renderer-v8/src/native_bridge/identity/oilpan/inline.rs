//! The top Document's Node wrappers live on the traced nodes themselves.
//! A private, host-local Symbol in the second template field identifies the
//! binding. It is never exposed as a JS property or shared with another graph.
//! Other realms and wrapper kinds use the ordinary reflector table.
use super::*;

#[derive(Debug, Default)]
pub(in crate::native_bridge::identity) struct InlineWrappers {
    pub(super) owner: Weak<RefCell<Arena>>,
    realm: Option<NonZeroU64>,
}

impl Arena {
    // Some(false) is a live record without an inline wrapper. Keep a
    // discarded ID distinct from a cache miss when a view holds a node.
    pub(super) fn wrapper_state(&self, id: DomHandle) -> Option<bool> {
        let block = self.blocks.get(id.index() / PAGE)?.as_ref()?;
        let (word, mask) = bit(id);
        (block.live[word] & mask != 0).then_some(block.wrapped[word] & mask != 0)
    }

    fn wrapped(&self, id: DomHandle) -> bool {
        self.wrapper_state(id) == Some(true)
    }
}

impl InlineWrappers {
    pub(super) fn get<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let owner = self.owner.upgrade()?;
        let arena = owner.borrow();
        if !arena.wrapped(id) {
            return None;
        }
        let node = arena.lookup(id)?;
        // SAFETY: The stack reference lives until the V8 Local is made.
        // Getting a handle never calls JS or mutates the arena.
        unsafe { node.as_ref() }.edges.lock().wrapper.get(scope)
    }

    #[cfg(test)]
    pub(in crate::native_bridge::identity) fn len(&self) -> usize {
        let Some(owner) = self.owner.upgrade() else {
            return 0;
        };
        let arena = owner.borrow();
        arena
            .blocks
            .iter()
            .flatten()
            .map(|block| {
                let numbered = block
                    .wrapped
                    .iter()
                    .zip(block.live)
                    .map(|(wrapped, live)| (wrapped & live).count_ones() as usize)
                    .sum::<usize>();
                // A pending primary binding has no slot in the wrapper
                // mask yet. Use the same read-only inspection as memory
                // accounting, without pinning or publishing any IDs.
                let mut pending = 0;
                if block.pending_page {
                    block.inspect_records(true, |node, _| {
                        pending += usize::from(node.has_pending_wrapper());
                    });
                }
                numbered + pending
            })
            .sum()
    }

    #[cfg(test)]
    pub(in crate::native_bridge::identity) fn len_for_realm(
        &self,
        realm: RuntimeObservableContextToken,
    ) -> usize {
        if self.realm.map(NonZeroU64::get) == Some(realm.as_u64()) {
            self.len()
        } else {
            0
        }
    }
}

impl BridgeContextWrapperCache {
    pub(in crate::native_bridge::identity) fn lookup<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        key: ReflectorId,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if let Some(id) = key.node_id()
            && let Some(wrapper) = self.inline.get(scope, id)
        {
            return Some(wrapper);
        }
        self.wrappers.get(&key)?.wrapper.to_local(scope)
    }

    /// DOM storage leaves cppgc at teardown. First root each still-live
    /// wrapper on the V8 handle stack. Only then build the retiring realm's
    /// JS roots and restore numeric identity for use after the graph is gone.
    pub(in crate::native_bridge::identity) fn retire_inline_wrappers(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        all_entries: bool,
        realm: Option<u64>,
    ) {
        if !all_entries && realm != self.inline.realm.map(NonZeroU64::get) {
            return;
        }
        let Some(owner) = self.inline.owner.upgrade() else {
            return;
        };
        // Numeric cache keys are required once this graph stops tracing
        // the realm. Visit marked paths before taking the shared borrow,
        // while all of the wrapper edges are still intact.
        owner.borrow_mut().export_pending_wrappers();
        let mut wrappers = Vec::new();
        let mut lists = Vec::new();
        {
            let arena = owner.borrow();
            for &page in &arena.active_pages {
                let block = arena.blocks[page].as_ref().expect("active index page");
                for id in members(page, block.child_lists) {
                    if let Some(node) = arena.lookup(id) {
                        // SAFETY: A Local is made before any allocation.
                        unsafe { node.as_ref() }.visit_child_lists(|descriptor, view| {
                            if let Some(wrapper) = view.get(scope) {
                                lists.push((descriptor.clone(), wrapper));
                            }
                        });
                    }
                }
                for id in members(page, block.wrapped) {
                    let Some(node) = arena.lookup(id) else {
                        continue;
                    };
                    // SAFETY: Synchronous read under the same lock as the
                    // tracer. No managed allocation until all Locals exist.
                    if let Some(wrapper) = unsafe { node.as_ref() }.edges.lock().wrapper.get(scope)
                    {
                        wrappers.push((id, wrapper));
                    }
                }
            }
        }
        let creation_realm = std::mem::take(&mut self.inline).realm;
        for (descriptor, wrapper) in lists {
            let entry = BridgeCachedWrapper {
                wrapper: RealmObjectHandle::new(scope, wrapper),
                creation_realm,
            };
            self.cache_live_collection(descriptor, entry);
        }
        for (id, wrapper) in wrappers {
            let key = ReflectorId::node(id);
            assert!(wrapper.set_internal_field(1, v8::Number::new(scope, key.raw() as f64).into()));
            let entry = BridgeCachedWrapper {
                wrapper: RealmObjectHandle::new(scope, wrapper),
                creation_realm,
            };
            self.wrappers.insert(key, entry);
        }
    }
}

impl Graph {
    // Run only at teardown, after clearing dead weak slots. Preserve IDs
    // already registered by another realm, including on the same page.
    pub(super) fn restore_inline_reflectors(&self, registered: &mut Vec<u64>) {
        let arena = self.arena.borrow();
        for &page in &arena.active_pages {
            let block = arena.blocks[page].as_ref().expect("active index page");
            for (word, &wrapped) in block.wrapped.iter().enumerate() {
                let survivors = wrapped & block.live[word];
                if survivors == 0 {
                    continue;
                }
                let offset = page * block.wrapped.len() + word;
                if registered.len() <= offset {
                    registered.resize(offset + 1, 0);
                }
                registered[offset] |= survivors;
            }
        }
    }

    pub(super) fn bind_record(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        node: &UnsafePtr<HeapNode>,
    ) {
        let reference = TracedObject::new(scope, wrapper);
        // SAFETY: Both objects belong to this heap. A pin, connected tree
        // or traced view holds the node. No edge lock spans a V8 allocation.
        unsafe {
            node.as_ref().edges.lock().wrapper = reference;
            v8::Object::wrap::<NODE_TAG, HeapNode>(scope, wrapper, node);
        }
        count_access!(bind_wrapper);
        self.arena.borrow_mut().bound += 1;
    }

    pub(super) fn attach_inline_cache(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        cache: &mut BridgeContextWrapperCache,
    ) {
        if cache.inline.owner.strong_count() == 0 {
            cache.inline = InlineWrappers {
                owner: Rc::downgrade(&self.arena),
                realm: scope
                    .get_current_context()
                    .get_slot::<RuntimeObservableContextToken>()
                    .and_then(|token| NonZeroU64::new(token.as_u64())),
            };
        }
    }

    pub(in crate::native_bridge::identity) fn publish_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        id: DomHandle,
        cache: &RefCell<BridgeContextWrapperCache>,
    ) {
        let marker = self.inline_marker(scope, cache);
        assert!(wrapper.set_internal_field(1, marker.into()));
        self.mark_wrapped(id);
    }

    fn mark_wrapped(&self, id: DomHandle) {
        let mut arena = self.arena.borrow_mut();
        let block = arena.blocks[id.index() / PAGE].as_mut().unwrap();
        let (word, mask) = bit(id);
        block.wrapped[word] |= mask;
    }

    fn inline_marker<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        cache: &RefCell<BridgeContextWrapperCache>,
    ) -> v8::Local<'s, v8::Symbol> {
        // The first symbol allocation may trigger GC. End the cache
        // borrow before touching the V8 heap, even for a single wrapper.
        self.attach_inline_cache(scope, &mut cache.borrow_mut());
        let key = self
            .wrapper_key
            .get_or_init(|| v8::Global::new(scope, v8::Symbol::new(scope, None)));
        v8::Local::new(scope, key)
    }

    fn allocate_inline_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'_, v8::Context>,
        host: &PageScriptHost,
        bindings: &crate::native_bridge::bindings::NativeBridgeTemplates,
        marker: v8::Local<'s, v8::Symbol>,
        node: &UnsafePtr<HeapNode>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let template = {
            // SAFETY: A pin, list or receiver Local retains the record.
            // Only the template leaves this borrow.
            let root = NodeRef::from_traced(unsafe { node.as_ref() });
            bindings.inline_node_template(host, root)?
        };
        let wrapper = bindings.allocate_primary_node(scope, context, template);
        assert!(wrapper.is_api_wrapper());
        self.bind_record(scope, wrapper, node);
        assert!(wrapper.set_internal_field(1, marker.into()));
        // SAFETY: The wrapper now traces this very node. Re-read identity
        // after allocation, without retaining a native payload borrow.
        let record = unsafe { node.as_ref() };
        if let Some(id) = record.id.get() {
            self.mark_wrapped(id);
        } else {
            // This node has no numeric alias. Its traced wrapper and the
            // graph's brand suffice until a caller exports a handle.
            record.note_pending_wrapper();
        }
        Some(wrapper)
    }

    /// The caller validated the graph, active primary realm and document
    /// lifetime. A batch is local to one uninterrupted read of that graph.
    #[inline]
    pub(super) fn members<'a, 's, 'c>(
        &'a self,
        context: v8::Local<'c, v8::Context>,
        host: &'a PageScriptHost,
    ) -> PrimaryMembers<'a, 's, 'c> {
        PrimaryMembers {
            graph: self,
            host,
            context,
            marker: None,
        }
    }

    #[inline]
    pub(super) fn member_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'_, v8::Context>,
        host: &PageScriptHost,
        node: &UnsafePtr<HeapNode>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.members(context, host).get(scope, node)
    }

    /// The caller already established that the record has no inline
    /// wrapper. No allocation, script or mutation may intervene.
    #[inline]
    pub(super) fn fresh_member_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'_, v8::Context>,
        host: &PageScriptHost,
        node: &UnsafePtr<HeapNode>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.members(context, host).fresh(scope, node)
    }

    /// Materialize a handle only at an ID-based native boundary. The
    /// source Local keeps the record live until the graph can protect it
    /// for use outside the borrowed walk, including across reentry.
    #[inline]
    pub(super) fn export_handle(&self, node: &UnsafePtr<HeapNode>) -> DomHandle {
        // SAFETY: Only a traced member or a verified receiver in this
        // graph may be exported. The handle is immutable while live.
        let id = unsafe { node.as_ref() }.export_id();
        self.pin_member(id);
        id
    }

    pub(super) fn inline_receiver(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        receiver: v8::Local<'_, v8::Object>,
    ) -> Option<UnsafePtr<HeapNode>> {
        let key = self.wrapper_key.get()?;
        if *key != receiver.get_internal_field(scope, 1)? || !receiver.is_api_wrapper() {
            return None;
        }
        count_access!(receiver);
        // SAFETY: Only a successful main-world NODE_TAG binding can install
        // this graph's private key. The caller uses the pointer on the stack
        // while the receiver is a strong Local.
        unsafe { v8::Object::unwrap::<NODE_TAG, HeapNode>(scope, receiver) }
    }
}

// A primary query may need hundreds of wrappers in one native callback.
// Validate its cache only on the first cold member, and use one scoped
// copy of the graph's private marker. This holds neither a cache borrow
// nor a native payload across allocation. Discard before any JS fallback.
pub(super) struct PrimaryMembers<'a, 's, 'c> {
    graph: &'a Graph,
    host: &'a PageScriptHost,
    context: v8::Local<'c, v8::Context>,
    marker: Option<v8::Local<'s, v8::Symbol>>,
}

impl<'s> PrimaryMembers<'_, 's, '_> {
    pub(super) fn get(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        node: &UnsafePtr<HeapNode>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        debug_assert_eq!(self.context, scope.get_current_context());
        // SAFETY: A local list or receiver traces the member throughout.
        let record = unsafe { node.as_ref() };
        let wrapped = match record.id.get() {
            Some(id) => self.graph.arena.borrow().wrapper_state(id)?,
            None => record.has_pending_wrapper(),
        };
        if wrapped {
            return record.primary_wrapper(scope, self.host);
        }
        self.fresh(scope, node)
    }

    fn fresh(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        node: &UnsafePtr<HeapNode>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // SAFETY: The caller's Local traces the record through allocation.
        let record = unsafe { node.as_ref() };
        let identity = &self.host.bridge.identity;
        if record
            .id
            .get()
            .is_some_and(|id| identity.has_numeric_reflector(id))
            || !record.in_primary_document(self.host)
        {
            return None;
        }
        let marker = if let Some(key) = self.marker {
            key
        } else {
            let cache = self.host.primary_wrapper_cache(self.context);
            let key = self.graph.inline_marker(scope, cache);
            self.marker = Some(key);
            key
        };
        self.graph.allocate_inline_wrapper(
            scope,
            self.context,
            self.host,
            &self.host.bridge.bindings,
            marker,
            node,
        )
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge::identity) fn has_inline_reflector(&self, id: DomHandle) -> bool {
        self.oilpan.as_ref().is_some_and(|graph| {
            let arena = graph.arena.borrow();
            // A weak slot can be cleared before the next batch reap.
            arena.wrapped(id) && arena.lookup(id).is_some()
        })
    }

    /// Reuse the same protected record on a hit and a miss. A numeric
    /// registration may refer to an earlier wrapper in any shared realm,
    /// so let the full cache path resolve it before creating another.
    pub(in crate::native_bridge) fn inline_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        runtime: *mut PageScriptHost,
        bindings: &crate::native_bridge::bindings::NativeBridgeTemplates,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let graph = self.oilpan.as_ref()?;
        if self.has_numeric_reflector(id) {
            return None;
        }
        let context = scope.get_current_context();
        let cache = context.get_slot::<RefCell<BridgeContextWrapperCache>>()?;
        if !Rc::ptr_eq(&cache, &self.default_world_wrapper_cache)
            || crate::util::page_context_is_detached_document(context)
        {
            return None;
        }
        let (node, wrapped) = {
            let mut arena = graph.arena.borrow_mut();
            (arena.resolve(id)?, arena.wrapped(id))
        };
        if wrapped {
            // SAFETY: resolve protects the record. Get a Local before
            // releasing the edge lock. No JS entry or arena borrow here.
            return unsafe { node.as_ref() }.edges.lock().wrapper.get(scope);
        }
        // Child realms can reuse an inline wrapper from the shared cache,
        // but only the page's default context may create one.
        if Some(context) != unsafe { &*runtime }.page_default_context(scope) {
            return None;
        }
        let marker = graph.inline_marker(scope, &cache);
        // SAFETY: The caller checked the current owning context.
        graph.allocate_inline_wrapper(
            scope,
            context,
            unsafe { &*runtime },
            bindings,
            marker,
            &node,
        )
    }

    pub(in crate::native_bridge) fn inline_node_id(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        receiver: v8::Local<'_, v8::Object>,
    ) -> Option<DomHandle> {
        let graph = self.oilpan.as_ref()?;
        let node = graph.inline_receiver(scope, receiver)?;
        Some(graph.export_handle(&node))
    }
}

#[cfg(test)]
impl PageScriptHost {
    pub(crate) fn node_reflector_status_for_test(&self, id: DomHandle) -> (bool, bool) {
        let store = &self.bridge.identity;
        (
            store.has_numeric_reflector(id),
            store.bridge_handle(ReflectorId::node(id)) == Some(BridgeHandle::Node(id)),
        )
    }
}

impl PageScriptHost {
    /// Only after checking this host's page default Context. Bootstrap
    /// installs this cache before publishing that Context, and the realm
    /// cannot change worlds. No script entry is allowed between the two.
    #[inline]
    pub(super) fn primary_wrapper_cache(
        &self,
        context: v8::Local<'_, v8::Context>,
    ) -> &RefCell<BridgeContextWrapperCache> {
        let cache = &self.bridge.identity.default_world_wrapper_cache;
        debug_assert!(self.is_page_default_context(context));
        debug_assert!(
            context
                .get_slot::<RefCell<BridgeContextWrapperCache>>()
                .is_some_and(|slot| Rc::ptr_eq(&slot, cache))
        );
        cache
    }

    /// Open a synchronous view of the branded arguments after Web IDL
    /// conversion. A forwarded facade, proxy or different graph goes through
    /// the full argument and adoption machinery. Only pinned identities
    /// survive the borrow and the subsequent custom element reaction scope.
    pub(in crate::native_bridge) fn inline_tree_insertion<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
        child: v8::Local<'s, v8::Object>,
        before: Option<v8::Local<'s, v8::Object>>,
        accepts: impl FnOnce(NodeRef<'_>, NodeRef<'_>, Option<NodeRef<'_>>) -> bool,
    ) -> Option<(DomHandle, Option<DomHandle>)> {
        let graph = self.bridge.identity.oilpan.as_ref()?;
        let mut resolve = |object: v8::Local<'s, v8::Object>| {
            if object.is_proxy()
                || crate::native_bridge::node::live_delegate(scope, object).is_some()
            {
                return None;
            }
            let context = object.get_creation_context(scope)?;
            let owner = crate::util::context_host_ptr_from_context_slot(context)?;
            if !std::ptr::eq(owner, self) {
                return None;
            }
            graph.inline_receiver(scope, object)
        };
        let parent = resolve(receiver)?;
        let child = resolve(child)?;
        let before = match before {
            Some(value) => Some(resolve(value)?),
            None => None,
        };
        // SAFETY: The Local arguments root their unwrapped records in this
        // live host. No further V8 access occurs until all borrows have ended.
        let accepted = unsafe {
            accepts(
                NodeRef::from_traced(parent.as_ref()),
                NodeRef::from_traced(child.as_ref()),
                before
                    .as_ref()
                    .map(|node| NodeRef::from_traced(node.as_ref())),
            )
        };
        if !accepted {
            return None;
        }
        Some((
            graph.export_handle(&child),
            before.as_ref().map(|node| graph.export_handle(node)),
        ))
    }

    /// Only a direct node in its original graph qualifies. A forwarded
    /// facade can have a marker of its own, so check its delegate first.
    /// The caller must keep the target Local alive and the native pointer
    /// on the stack until the read or traced binding is complete.
    #[inline]
    pub(super) fn inline_node_target<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        active_only: bool,
    ) -> Option<(*mut Self, v8::Local<'s, v8::Context>, UnsafePtr<HeapNode>)> {
        if crate::native_bridge::node::live_delegate(scope, target).is_some() {
            return None;
        }
        let context = target.get_creation_context(scope)?;
        let runtime = if active_only {
            crate::util::active_document_host(scope, context)?
        } else {
            crate::util::live_context_host(scope, context)?
        };
        // SAFETY: the context slot verifies that the host is still live.
        let graph = unsafe { &*runtime }.bridge.identity.oilpan.as_ref()?;
        Some((runtime, context, graph.inline_receiver(scope, target)?))
    }

    /// A successful graph marker check implies a Node, independently of
    /// the JavaScript prototype. Never look through an author Proxy.
    #[inline]
    pub(in crate::native_bridge) fn inline_text_content<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
    ) -> Option<Option<v8::Local<'s, v8::String>>> {
        if receiver.is_proxy() {
            return None;
        }
        let (runtime, _, ptr) = Self::inline_node_target(scope, receiver, true)?;
        // SAFETY: The active context and graph have just been checked.
        // The receiver Local traces the node throughout the synchronous
        // string copy. No native reference escapes or enters script.
        let host = unsafe { &*runtime };
        use moli_dom::native::NodeData;
        use moli_dom::native::oilpan::TracedNode;
        let owner = unsafe { ptr.as_ref() };
        // A parsed, unnumbered Text has never had an out-of-line UTF-16
        // override. A single child accounts for the entire descendant text.
        // SAFETY: The receiver roots these strong links across the string
        // copy. This callback cannot enter script or mutate the links.
        if matches!(owner.data(), NodeData::Element(_))
            && let Some(text) = unsafe { owner.edge(Link::First).get() }
            && text.id.get().is_none()
            && let NodeData::Text(run) = text.data()
            && unsafe { text.edge(Link::Next).get() }.is_none()
            && run.data().is_ascii()
        {
            return Some(v8::String::new_from_one_byte(
                scope,
                run.data().as_bytes(),
                v8::NewStringType::Normal,
            ));
        }
        Some(host.text_content_string(scope, NodeRef::from_traced(owner)))
    }

    /// Read a branded, unwrapped receiver. A V8 Local roots the native
    /// node for this synchronous read, including V8 string allocation.
    /// The callback cannot return a borrowed node or run author script.
    /// Mutations and conversions that may reenter JS keep using a pin.
    pub(in crate::native_bridge) fn read_node_target<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        read: impl FnOnce(
            &Self,
            &v8::PinScope<'s, '_>,
            NodeRef<'_>,
            Option<v8::Local<'s, v8::Context>>,
        ) -> R,
    ) -> anyhow::Result<(*mut Self, Option<R>)> {
        Self::read_node_target_in_context(scope, target, false, read)
    }

    /// A relation may return a cached JS wrapper only for an active
    /// Document. Check that state together with the host lookup, keeping
    /// retained Documents on the ordinary receiver path.
    pub(super) fn read_node_target_in_context<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        active_only: bool,
        read: impl FnOnce(
            &Self,
            &v8::PinScope<'s, '_>,
            NodeRef<'_>,
            Option<v8::Local<'s, v8::Context>>,
        ) -> R,
    ) -> anyhow::Result<(*mut Self, Option<R>)> {
        use crate::native_bridge::node;
        if let Some((runtime, context, ptr)) = Self::inline_node_target(scope, target, active_only)
        {
            // SAFETY: The context owns a live host and the marker proves
            // the wrapper traces exactly this graph's HeapNode.
            let node = NodeRef::from_traced(unsafe { ptr.as_ref() });
            let host = unsafe { &*runtime };
            return Ok((runtime, Some(read(host, scope, node, Some(context)))));
        }
        let (runtime, id) = node::node_runtime_and_handle_from_target_or_detached(scope, target)?;
        let host = unsafe { &*runtime };
        let value = host
            .dom_host()
            .dom()
            .node_ref(id)
            .map(|node| read(host, scope, node, None));
        Ok((runtime, value))
    }
}
