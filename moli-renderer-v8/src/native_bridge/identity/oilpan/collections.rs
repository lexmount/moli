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
        // Keep the primary children and childNodes at the head of the
        // owner's traced chain. Arbitrary named queries, CSS views and
        // other worlds must not lengthen the path to either fixed list.
        // A primary list always prepends. Other insertions skip at most
        // those two lists and leave the remainder in its existing order.
        let wrapper = TracedObject::new(scope, wrapper);
        let mut previous = None;
        let mut next = Member::new(&owner.edges.lock().views);
        if child_list.is_none() {
            // SAFETY: The caller roots the owner and the entire existing
            // chain. No mutation, script or allocation occurs in this walk.
            while let Some(link) = unsafe { UnsafePtr::new(&next) } {
                let entry = unsafe { link.as_ref() };
                if entry.child_list.is_none() {
                    break;
                }
                next = Member::new(&*entry.next.lock());
                previous = Some(link);
            }
        }
        let view = Self {
            wrapper,
            child_list,
            next: Mutex::new(next),
            realm,
        };
        // SAFETY: The old chain remains traced by the owner through this
        // allocation. Only this document thread can splice it. Keep no
        // slot borrows or locks across allocation and use the write barrier
        // on the exact link whose previous contents were copied above.
        let ptr = unsafe { cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), view) };
        if let Some(link) = previous {
            unsafe { link.as_ref() }.next.lock().set(&ptr);
        } else {
            owner.edges.lock().views.set(&ptr);
        }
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
            debug_assert_eq!(node.issued(), self.root);
            return read(NodeRef::from_traced(node));
        }
        host.dom_host().dom().node_ref(self.root).and_then(read)
    }
}

impl Graph {
    // Both indexOf interceptors compare native records. A round trip through
    // another Page can leave the public needle with its original graph marker
    // and a delegate to a different record in this same graph. In that case
    // let the collection's indexed getter supply the observable identity.
    pub(super) fn index_of_target<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        host: &PageScriptHost,
        needle: v8::Local<'s, v8::Object>,
    ) -> Option<UnsafePtr<HeapNode>> {
        let target = self.inline_receiver(scope, needle)?;
        if crate::native_bridge::node::live_delegate(scope, needle).is_some() {
            return None;
        }
        // SAFETY: The caller holds the verified needle Local throughout
        // the comparison and does not enter JS during the native walk.
        let wrapper = unsafe { target.as_ref() }.primary_wrapper(scope, host)?;
        (wrapper == needle).then_some(target)
    }
}

impl HeapNode {
    // Only the mutator can enter a handle scope or publish this edge.
    // During this read the marker may trace the same shared reference.
    // The caller keeps the record live through a rooted Local.
    #[inline]
    fn primary_local<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        // SAFETY: The owning thread has no edge writer in progress.
        // Get copies the value into a Local without entering JS or running
        // a heap collection. The reference cannot escape this call.
        let wrapper = unsafe { &(*self.edges.data_ptr()).wrapper };
        wrapper.get(scope)
    }

    /// Accessed only on the owner thread in a checked primary world.
    #[inline]
    pub(super) fn primary_wrapper<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        host: &PageScriptHost,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let wrapper = self.primary_local(scope)?;
        (self.in_primary_document(host)
            && !crate::dom_parser::ForeignNodeKey::is_paired(scope, wrapper))
        .then_some(wrapper)
    }

    #[inline]
    pub(super) fn in_primary_document(&self, host: &PageScriptHost) -> bool {
        // SAFETY: This native read cannot reenter JS or edit the tree.
        unsafe { self.edge(Link::Document).get() }
            .is_some_and(|document| document.issued() == host.dom_host().document_handle())
    }
}

impl PageScriptHost {
    /// Only an active main-world collection can consume wrappers from the
    /// ordinary node edges. Check this once for a read-only selector walk.
    pub(in crate::native_bridge) fn can_read_primary_views(
        &self,
        scope: &v8::PinScope<'_, '_>,
    ) -> bool {
        let context = scope.get_current_context();
        self.bridge.identity.oilpan.is_some()
            && self.is_page_default_context(context)
            && !crate::util::page_context_is_detached_document(context)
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
        debug_assert_eq!(node.issued(), id);
        (node.in_primary_document(self)
            && !crate::dom_parser::ForeignNodeKey::is_paired(scope, wrapper))
        .then_some(wrapper)
    }
}
