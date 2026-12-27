//! Canonical isolated wrappers trace their node. The node traces them back
//! for the lifetime of the creating realm. The cache itself holds only weak
//! handles, so an unreachable component can die while its world is active.
use super::collections::{CachedView, VIEW_OWNER_TAG};
use super::*;

impl BridgeIdentityStore {
    pub(in crate::native_bridge::identity) fn is_active_isolated_cache(
        &self,
        context: v8::Local<'_, v8::Context>,
        cache: &Rc<RefCell<BridgeContextWrapperCache>>,
    ) -> bool {
        let Some(world) = crate::native_bridge::isolated_window_world_for_context(context) else {
            return false;
        };
        // A world can span related Pages. Its cache and the native node
        // must belong to this exact host.
        !crate::util::page_context_is_detached_document(context)
            && self
                .isolated_world_wrapper_caches
                .as_ref()
                .and_then(|worlds| worlds.get(&world))
                .is_some_and(|entry| entry.as_ptr() == Rc::as_ptr(cache))
    }

    pub(in crate::native_bridge::identity) fn retire_isolated_views(
        &mut self,
        realm: NonZeroU64,
        cache: &mut BridgeContextWrapperCache,
    ) {
        let Some(graph) = &mut self.oilpan else {
            return;
        };
        // This realm may close outside a script turn. Unlink its retired
        // listeners here while the isolate is entered and roots are restored.
        graph.unlink();
        let arena = graph.arena.clone();
        // Use the surviving cache entries as the owner index. Keeping a
        // second ID list per realm would grow with every discarded subtree.
        let mut owners = HashSet::new();
        cache.wrappers.retain(|id, entry| {
            if entry.collected() {
                return false;
            }
            if entry.creation_realm == Some(realm)
                && entry.is_detachable()
                && let Some(
                    BridgeHandle::Node(owner)
                    | BridgeHandle::ClassList(owner, _)
                    | BridgeHandle::Style(owner)
                    | BridgeHandle::Dataset(owner),
                ) = self.bridge_handle(id)
            {
                owners.insert(owner);
            }
            true
        });
        for (view, entry) in &cache.live_collection_wrappers {
            if entry.creation_realm == Some(realm) && entry.is_detachable() {
                owners.insert(view.root);
            }
        }
        let arena = arena.borrow();
        for owner in owners {
            if let Some(node) = arena.lookup(owner) {
                // SAFETY: Teardown has restored the JS roots before
                // unlinking. No managed allocation or JS entry in the walk.
                unsafe { node.as_ref() }.remove_realm_views(realm);
            }
        }
    }
}

impl Graph {
    pub(in crate::native_bridge::identity) fn bind_isolated_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: &BridgeHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        match *handle {
            BridgeHandle::Node(id) => self.bind_isolated::<NODE_TAG>(scope, id, wrapper),
            BridgeHandle::ClassList(id, _)
            | BridgeHandle::Dataset(id)
            | BridgeHandle::Style(id) => self.bind_isolated_view(scope, id, wrapper),
            BridgeHandle::Window | BridgeHandle::ComputedStyle(..) => false,
        }
    }

    pub(in crate::native_bridge::identity) fn bind_isolated_view(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        self.bind_isolated::<VIEW_OWNER_TAG>(scope, id, wrapper)
    }

    fn bind_isolated<const TAG: u16>(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        if !wrapper.is_api_wrapper() {
            return false;
        }
        let Some(realm) = scope
            .get_current_context()
            .get_slot::<RuntimeObservableContextToken>()
            .and_then(|token| NonZeroU64::new(token.as_u64()))
        else {
            return false;
        };
        let Some(owner) = self.arena.borrow_mut().resolve(id) else {
            return false;
        };
        // SAFETY: Only a new API wrapper from this host reaches here.
        // Its Local and the resolved node survive the backlink allocation.
        unsafe {
            v8::Object::wrap::<TAG, HeapNode>(scope, wrapper, &owner);
            CachedView::attach(scope, owner.as_ref(), wrapper, Some(realm));
        }
        true
    }
}

impl HeapNode {
    fn remove_realm_views(&self, realm: NonZeroU64) {
        // SAFETY: Sole owner-thread mutation, no safepoints or V8 calls.
        // The marker takes the same locks and each splice uses a barrier.
        unsafe {
            let mut previous: Option<UnsafePtr<CachedView>> = None;
            let mut current = UnsafePtr::new(&self.edges.lock().views);
            while let Some(link) = current {
                let view = link.as_ref();
                let next = UnsafePtr::new(&*view.next.lock());
                if view.realm == Some(realm) {
                    let splice = |slot: &mut Member<CachedView>| match &next {
                        Some(next) => slot.set(next),
                        None => slot.set(&std::ptr::null_mut()),
                    };
                    if let Some(previous) = &previous {
                        splice(&mut previous.as_ref().next.lock());
                    } else {
                        splice(&mut self.edges.lock().views);
                    }
                } else {
                    previous = Some(link);
                }
                current = next;
            }
        }
    }
}
