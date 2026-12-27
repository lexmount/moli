//! A live view traces its native owner even if no Node wrapper has ever
//! been materialized. Only cached views also have an edge from that owner.
use super::*;

const VIEW_OWNER_TAG: u16 = 4;

// Allocated only on the first access to each cached view. Keep the
// mutable query cache (including its Rust Rc) off the concurrent trace path.
pub(super) struct CachedView {
    wrapper: TracedObject,
    next: Member<Self>,
}

// SAFETY: Both edges are immutable after publication. Only an owning node
// can install a head, and it does so with a barriered Member write.
unsafe impl GarbageCollected for CachedView {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        visitor.trace(&self.wrapper);
        visitor.trace(&self.next);
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliCachedView"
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
                let edges = &owner.as_ref().edges;
                let list = CachedView {
                    wrapper: TracedObject::new(scope, wrapper),
                    next: Member::new(&edges.lock().views),
                };
                let ptr = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), list);
                edges.lock().views.set(&ptr);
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
        if identity.oilpan.is_some()
            && let Some(entry) = identity
                .default_world_wrapper_cache
                .borrow()
                .live_collection_wrappers
                .get(self)
            && let RealmObjectHandle::Traced(weak, WrapperLifetime::Detachable) = &entry.wrapper
            && *weak == wrapper
        {
            // SAFETY: Only bind_node_view can put this exact wrapper into
            // the cache with this lifetime. Its Local roots the native owner
            // and its tree until the read finishes. Only the scalar ID escapes.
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
