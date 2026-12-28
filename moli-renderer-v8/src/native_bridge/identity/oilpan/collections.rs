//! A live view traces its native owner even if no Node wrapper has ever
//! been materialized. Only cached views also have an edge from that owner.
use super::*;

pub(super) const VIEW_OWNER_TAG: u16 = 4;

// Allocated only on the first access to each cached view. Keep the
// query cache off the concurrent trace path. A child list also owns a
// traced edge to its root. Other views wrap that root directly.
pub(super) struct CachedView {
    pub(super) wrapper: TracedObject,
    pub(super) child_list: Option<super::child_lists::ChildList>,
    pub(super) next: Mutex<Member<Self>>,
    pub(super) realm: Option<NonZeroU64>,
}

// SAFETY: The wrapper is immutable after publication. Retiring an isolated
// realm splices links under the same lock used by the marker.
unsafe impl GarbageCollected for CachedView {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        visitor.trace(&self.wrapper);
        if let Some(list) = &self.child_list {
            visitor.trace(&list.owner);
        }
        visitor.trace(&*self.next.lock());
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliCachedView"
    }
}

impl CachedView {
    pub(super) fn attach(
        scope: &mut v8::PinScope<'_, '_>,
        owner: &HeapNode,
        wrapper: v8::Local<'_, v8::Object>,
        realm: Option<NonZeroU64>,
    ) {
        Self::attach_view(scope, owner, wrapper, realm, None);
    }

    pub(super) fn attach_view(
        scope: &mut v8::PinScope<'_, '_>,
        owner: &HeapNode,
        wrapper: v8::Local<'_, v8::Object>,
        realm: Option<NonZeroU64>,
        child_list: Option<super::child_lists::ChildList>,
    ) -> UnsafePtr<Self> {
        let view = Self {
            wrapper: TracedObject::new(scope, wrapper),
            child_list,
            next: Mutex::new(Member::new(&owner.edges.lock().views)),
            realm,
        };
        // SAFETY: The wrapper traces the owner and its old head. Only the
        // document thread mutates this chain. No lock crosses allocation.
        let ptr = unsafe { cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), view) };
        owner.edges.lock().views.set(&ptr);
        ptr
    }
}

impl Graph {
    pub(in crate::native_bridge::identity) fn bind_node_view(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        root: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
        cached: bool,
    ) -> bool {
        if !wrapper.is_api_wrapper() {
            return false;
        }
        let Some(owner) = self.arena.borrow().lookup(root) else {
            return false;
        };
        // SAFETY: The caller pinned the owner on this page. The new wrapper
        // is an API object on the same heap. Its dedicated tag identifies
        // a view's owner, distinct from the tag on a Node wrapper.
        // Both UnsafePtrs stay on the stack until published to traced slots.
        unsafe {
            v8::Object::wrap::<VIEW_OWNER_TAG, HeapNode>(scope, wrapper, &owner);
            if cached {
                CachedView::attach(scope, owner.as_ref(), wrapper, None);
            }
        }
        true
    }
}

impl LiveCollectionDescriptor {
    fn owner(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        host: &PageScriptHost,
    ) -> Option<UnsafePtr<HeapNode>> {
        let identity = &host.bridge.identity;
        if let Some(graph) = &identity.oilpan
            && let Some(owner) = self.inline_child_owner(scope, wrapper, graph)
        {
            return Some(owner);
        }
        let bound = |cache: &RefCell<BridgeContextWrapperCache>| {
            let cache = cache.borrow();
            matches!(
                cache.live_collection_wrappers.get(self).map(|entry| &entry.wrapper),
                Some(RealmObjectHandle::Traced(weak, WrapperLifetime::Detachable)) if *weak == wrapper
            )
        };
        if identity.oilpan.is_some()
            && (bound(&identity.default_world_wrapper_cache)
                || wrapper
                    .get_creation_context(scope)
                    .and_then(|context| context.get_slot::<RefCell<BridgeContextWrapperCache>>())
                    .is_some_and(|cache| bound(&cache)))
        {
            // SAFETY: Both view factories bind VIEW_OWNER_TAG before
            // caching the exact traced wrapper. Callers keep the Local
            // alive and use the returned pointer only on the owner stack.
            return unsafe { v8::Object::unwrap::<VIEW_OWNER_TAG, HeapNode>(scope, wrapper) };
        }
        None
    }

    /// Resolve short child walks directly from the live owner. Cap the
    /// number of links (including text and comments) so sparse elements
    /// and long indexed walks still use the versioned snapshot cache.
    pub(in crate::native_bridge) fn nearby_child<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        host: &PageScriptHost,
        mut index: usize,
    ) -> Option<crate::native_bridge::node::RelatedNode<'s>> {
        use crate::native_bridge::node::RelatedNode;
        const MAX_LINKS: usize = 8;
        let elements_only = match self.query_kind {
            LiveCollectionQueryKind::Children => true,
            LiveCollectionQueryKind::ChildNodes => false,
            _ => return None,
        };
        if index >= MAX_LINKS || !host.can_read_primary_views(scope) {
            return None;
        }
        let owner = self.owner(scope, wrapper, host)?;
        // SAFETY: The live view traces the owner until all Locals are made.
        let root = NodeRef::from_traced(unsafe { owner.as_ref() });
        debug_assert_eq!(self.root, root.id());
        for (steps, child) in root.children().enumerate() {
            if steps == MAX_LINKS {
                return None;
            }
            if elements_only && !child.value().is_element() {
                continue;
            }
            if index == 0 {
                return Some(match host.primary_member(scope, child) {
                    Some(wrapper) => RelatedNode::Wrapper(wrapper),
                    None => RelatedNode::Handle(child.id()),
                });
            }
            index -= 1;
        }
        Some(RelatedNode::Null)
    }

    pub(in crate::native_bridge::identity) fn child_at(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        host: &PageScriptHost,
        index: usize,
    ) -> Option<DomHandle> {
        let read = |node: moli_dom::native::NodeRef<'_>| {
            match self.query_kind {
                LiveCollectionQueryKind::Children => node.element_children().nth(index),
                LiveCollectionQueryKind::ChildNodes => node.children().nth(index),
                _ => unreachable!("only child lists use direct sibling traversal"),
            }
            .map(|child| child.id())
        };
        if let Some(owner) = self.owner(scope, wrapper, host) {
            // SAFETY: The wrapper roots the native owner for this walk.
            let node = unsafe { owner.as_ref() };
            debug_assert_eq!(node.id, self.root);
            return read(NodeRef::from_traced(node));
        }
        host.dom_host().dom().node_ref(self.root).and_then(read)
    }
}

impl PageScriptHost {
    /// Only an active main-world collection can consume wrappers from the
    /// ordinary node edges. Check this once for a read-only selector walk.
    pub(in crate::native_bridge) fn can_read_primary_views(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        let context = scope.get_current_context();
        self.bridge.identity.oilpan.is_some()
            && !crate::dom_parser::ForeignNodeKey::exists(scope)
            && self.page_default_context(scope) == Some(context)
            && !crate::util::page_context_is_detached_document(context)
    }

    /// Use only within the primary context checked above. No V8 call that
    /// can reenter JS may intervene between validating the walk and taking
    /// its Locals. Misses are handled after the query's native borrow ends.
    pub(in crate::native_bridge) fn primary_member<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        node: NodeRef<'_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let record = node.traced::<HeapNode>()?;
        let wrapper = record.edges.lock().wrapper.get(scope)?;
        (node.owner_document()?.id() == self.dom_host().document_handle()).then_some(wrapper)
    }

    /// A live member can already have a canonical wrapper in this realm.
    /// Recover it without materializing a new reflector or pinning an
    /// otherwise short-lived component. A missing or foreign object still
    /// goes through the usual wrapper and detached-document pairing path.
    pub(in crate::native_bridge) fn cached_collection_member<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if !self.can_read_primary_views(scope) {
            return None;
        }
        let identity = &self.bridge.identity;
        let wrapper = identity
            .default_world_wrapper_cache
            .borrow()
            .inline
            .get(scope, id)?;
        let owner = identity.oilpan.as_ref()?.inline_receiver(scope, wrapper)?;
        // SAFETY: The active main-world wrapper roots this exact node.
        let node = unsafe { owner.as_ref() };
        debug_assert_eq!(node.id, id);
        if NodeRef::from_traced(node).owner_document()?.id() != self.dom_host().document_handle() {
            return None;
        }
        Some(wrapper)
    }
}
