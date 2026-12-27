//! A wrapper can own an isolated leaf until the first operation that can
//! publish a native reference. Tree edits pin it before changing any links.
//! Only the owner loop can hand an unlinked leaf back to V8 for collection.
use super::*;
use crate::util::RealmObjectHandle;

impl BridgeCachedWrapper {
    pub(super) fn is_detachable(&self) -> bool {
        match &self.wrapper {
            RealmObjectHandle::Strong(_, lifetime) | RealmObjectHandle::Traced(_, lifetime) => {
                *lifetime == WrapperLifetime::Detachable
            }
        }
    }

    pub(super) fn set_lifetime(&mut self, value: WrapperLifetime) {
        match &mut self.wrapper {
            RealmObjectHandle::Strong(_, lifetime) | RealmObjectHandle::Traced(_, lifetime) => {
                *lifetime = value
            }
        }
    }

    pub(super) fn restore_root(&mut self, isolate: &mut v8::Isolate) {
        if let RealmObjectHandle::Traced(weak, lifetime) = &self.wrapper
            && let Some(root) = weak.to_global(isolate)
        {
            self.wrapper = RealmObjectHandle::Strong(root, *lifetime);
        }
    }
}

impl BridgeIdentityStore {
    // Called before native code can retain a node ID, even when the argument
    // belongs to another realm. Ordinary API calls opt out permanently.
    pub(in crate::native_bridge) fn retain_node_wrapper(
        &self,
        isolate: &mut v8::Isolate,
        id: ReflectorId,
        tree_edit: bool,
    ) {
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        if let Some(entry) = cache.wrappers.get_mut(&id)
            && entry.is_detachable()
        {
            entry.restore_root(isolate);
            if !tree_edit {
                entry.set_lifetime(WrapperLifetime::Realm);
            }
        }
    }

    pub(in crate::native_bridge) fn retain_snapshot_nodes(
        &self,
        isolate: &mut v8::Isolate,
        handles: &[DomHandle],
    ) {
        if self
            .default_world_wrapper_cache
            .borrow()
            .detached_candidates
            .is_empty()
        {
            return;
        }
        for &node in handles {
            if let Some(id) = self.existing_reflector_id(&BridgeHandle::Node(node)) {
                self.retain_node_wrapper(isolate, id, false);
            }
        }
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn track_element_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
        node: DomHandle,
        object: v8::Local<'_, v8::Object>,
    ) {
        let identity = &self.bridge.identity;
        if document != self.dom_host().document_handle()
            || identity.isolated_world_wrapper_caches.is_some()
            || object.get_creation_context(scope) != self.page_default_context(scope)
            || !self.dom_host().is_detached_element_leaf(node)
        {
            return;
        }
        let Some(id) = identity.existing_reflector_id(&BridgeHandle::Node(node)) else {
            return;
        };
        let mut cache = identity.default_world_wrapper_cache.borrow_mut();
        if let Some(entry) = cache.wrappers.get_mut(&id)
            && entry.wrapper.is_strong()
            && !entry.is_detachable()
        {
            entry.set_lifetime(WrapperLifetime::Detachable);
            cache.detached_candidates.push_back(id);
        }
    }

    pub(crate) fn collect_detached_elements<R>(
        host: &RefCell<Self>,
        isolate: &mut v8::Isolate,
        budget: usize,
        collect: impl FnOnce(&mut v8::Isolate) -> R,
    ) -> R {
        let pending = host.borrow().prepare_detached_elements(isolate, budget);
        // The batch holds only IDs, never a registry borrow or a local root.
        let result = collect(isolate);
        if !pending.is_empty() {
            host.borrow_mut().finish_detached_elements(pending);
        }
        result
    }

    fn prepare_detached_elements(
        &self,
        isolate: &mut v8::Isolate,
        budget: usize,
    ) -> Vec<(ReflectorId, DomHandle)> {
        let identity = &self.bridge.identity;
        let cache = &identity.default_world_wrapper_cache;
        let count = cache.borrow().detached_candidates.len().min(budget);
        if count == 0 || !self.can_collect_detached_elements() {
            return Vec::new();
        }

        // An unread static query may name a detached leaf. Bound the walk
        // even when a page has retained many large, overlapping lists. The
        // ordinary GC still runs and may clear their existing finalizers.
        let mut remaining = 65_536;
        let mut roots = self.detached_node_roots();
        for handles in identity.static_handle_collections.borrow().handles.values() {
            if handles.len() > remaining {
                return Vec::new();
            }
            remaining -= handles.len();
            roots.extend(handles.iter().copied());
        }
        let mut pending = Vec::new();
        {
            let mut cache = cache.borrow_mut();
            for _ in 0..count {
                let id = cache
                    .detached_candidates
                    .pop_front()
                    .expect("queued wrapper");
                let Some(entry) = cache.wrappers.get_mut(&id).filter(|e| e.is_detachable()) else {
                    continue;
                };
                let Some(BridgeHandle::Node(node)) = identity.bridge_handle(id) else {
                    unreachable!("only element wrappers are queued")
                };
                // A live tree or a native registry can outlast a GC and
                // release the leaf later without another wrapper lookup.
                if identity.isolated_world_wrapper_caches.is_none()
                    && self.dom_host().owner_document_handle(node)
                        == Some(self.dom_host().document_handle())
                    && (roots.contains(&node) || self.dom_host().dom().parent_node(node).is_some())
                {
                    entry.restore_root(isolate);
                    cache.detached_candidates.push_back(id);
                    continue;
                }
                if identity.isolated_world_wrapper_caches.is_some()
                    || !self.can_release_element(node)
                {
                    entry.restore_root(isolate);
                    entry.set_lifetime(WrapperLifetime::Realm);
                    continue;
                }
                if let RealmObjectHandle::Strong(root, lifetime) = &entry.wrapper {
                    entry.wrapper =
                        RealmObjectHandle::Traced(v8::Weak::new(isolate, root), *lifetime);
                }
                pending.push((id, node));
            }
        }
        pending
    }

    fn finish_detached_elements(&mut self, pending: Vec<(ReflectorId, DomHandle)>) {
        let cache = &self.bridge.identity.default_world_wrapper_cache;
        let mut retired = Vec::new();
        {
            let mut cache = cache.borrow_mut();
            for (id, node) in pending {
                let Some(entry) = cache.wrappers.get(&id).filter(|e| e.is_detachable()) else {
                    continue;
                };
                if matches!(&entry.wrapper, RealmObjectHandle::Traced(weak, _) if weak.is_empty()) {
                    cache.wrappers.remove(id);
                    retired.push(node);
                } else {
                    // Moderate pressure can start an incremental GC. Keep
                    // observing the weak handle until reuse or a later turn.
                    cache.detached_candidates.push_back(id);
                }
            }
        }
        self.retire_detached_elements(&retired);
    }
}
