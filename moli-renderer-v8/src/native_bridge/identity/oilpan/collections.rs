//! A live view traces its native owner even if no Node wrapper has ever
//! been materialized. Only cached views also have an edge from that owner.
use super::*;

pub(super) const VIEW_OWNER_TAG: u16 = 4;

// Allocated only on the first access to each cached view. Keep the
// mutable query cache (including its Rust Rc) off the concurrent trace path.
pub(super) struct CachedView {
    wrapper: TracedObject,
    pub(super) next: Mutex<Member<Self>>,
    pub(super) realm: Option<NonZeroU64>,
}

// SAFETY: The wrapper is immutable after publication. Retiring an isolated
// realm splices links under the same lock used by the marker.
unsafe impl GarbageCollected for CachedView {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        visitor.trace(&self.wrapper);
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
        let view = Self {
            wrapper: TracedObject::new(scope, wrapper),
            next: Mutex::new(Member::new(&owner.edges.lock().views)),
            realm,
        };
        // SAFETY: The wrapper traces the owner and its old head. Only the
        // document thread mutates this chain. No lock crosses allocation.
        let ptr = unsafe { cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), view) };
        owner.edges.lock().views.set(&ptr);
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
        let identity = &host.bridge.identity;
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
            // SAFETY: bind_node_view and bind_isolated_view both install
            // VIEW_OWNER_TAG before caching this exact traced wrapper.
            // Its Local roots the native owner and tree until the read
            // finishes. Only the scalar ID escapes.
            if let Some(owner) =
                unsafe { v8::Object::unwrap::<VIEW_OWNER_TAG, HeapNode>(scope, wrapper) }
            {
                let node = unsafe { owner.as_ref() };
                debug_assert_eq!(node.id, self.root);
                return read(moli_dom::native::NodeRef::from_traced(node));
            }
        }
        host.dom_host().dom().node_ref(self.root).and_then(read)
    }
}

impl PageScriptHost {
    /// A live member can already have a canonical wrapper in this realm.
    /// Recover it without materializing a new reflector or pinning an
    /// otherwise short-lived component. A missing or foreign object still
    /// goes through the usual wrapper and detached-document pairing path.
    pub(in crate::native_bridge) fn cached_collection_member<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // A foreign alias may belong to the document or the node itself.
        if crate::dom_parser::ForeignNodeKey::exists(scope) {
            return None;
        }
        let identity = &self.bridge.identity;
        identity.oilpan.as_ref()?;
        let reflector = identity.existing_reflector_id(&BridgeHandle::Node(id))?;
        let wrapper = {
            let cache = identity.default_world_wrapper_cache.borrow();
            let entry = cache.wrappers.get(&reflector)?;
            let RealmObjectHandle::Traced(weak, WrapperLifetime::Detachable) = &entry.wrapper
            else {
                return None;
            };
            weak.to_local(scope)?
        };
        let context = scope.get_current_context();
        if wrapper.get_creation_context(scope) != Some(context)
            || self.page_default_context(scope) != Some(context)
            || crate::util::page_context_is_detached_document(context)
        {
            return None;
        }
        // SAFETY: Only Graph::bind publishes a detachable canonical Node
        // under this reflector in the main world. Its Local roots the node.
        let owner = unsafe { v8::Object::unwrap::<NODE_TAG, HeapNode>(scope, wrapper) }?;
        let node = unsafe { owner.as_ref() };
        debug_assert_eq!(node.id, id);
        if NodeRef::from_traced(node).owner_document()?.id() != self.dom_host().document_handle() {
            return None;
        }
        Some(wrapper)
    }
}
