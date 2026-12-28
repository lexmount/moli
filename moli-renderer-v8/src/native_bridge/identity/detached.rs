//! Only the document owner can hand a detached component to V8 for
//! collection. Every operation that can change its membership or publish a
//! native handle first recovers the strong roots of the old component.
mod link;

use super::*;
use crate::util::RealmObjectHandle;
use std::collections::HashSet;

impl BridgeCachedWrapper {
    fn lifetime(&self) -> WrapperLifetime {
        match &self.wrapper {
            RealmObjectHandle::Strong(_, lifetime) | RealmObjectHandle::Traced(_, lifetime) => {
                *lifetime
            }
        }
    }

    pub(super) fn is_detachable(&self) -> bool {
        self.lifetime() != WrapperLifetime::Realm
    }

    pub(super) fn collected(&self) -> bool {
        matches!(&self.wrapper, RealmObjectHandle::Traced(weak, _) if weak.is_empty())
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
    pub(in crate::native_bridge) fn tracks_detached_candidates(&self) -> bool {
        self.oilpan.is_none() && self.isolated_world_wrapper_caches.is_none()
    }

    pub(in crate::native_bridge) fn track_candidate(&self, id: ReflectorId) {
        if !self.tracks_detached_candidates() {
            return;
        }
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        if let Some(entry) = cache.wrappers.get_mut(&id)
            && entry.wrapper.is_strong()
            && !entry.is_detachable()
        {
            entry.set_lifetime(WrapperLifetime::Detachable);
            cache.detached_candidates.push_back(id);
        }
    }

    // Called before native code can retain a node ID, even when the argument
    // belongs to another realm. Ordinary API calls opt out permanently.
    pub(in crate::native_bridge) fn retain_node_wrapper(
        &self,
        isolate: &mut v8::Isolate,
        id: ReflectorId,
        tree_edit: bool,
    ) {
        if let Some(graph) = &self.oilpan {
            if let Some(
                BridgeHandle::Node(node)
                | BridgeHandle::ClassList(node, _)
                | BridgeHandle::Dataset(node),
            ) = self.bridge_handle(id)
            {
                graph.pin_member(node);
            }
            return;
        }
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        cache.pin_group(isolate, id);
        if !tree_edit
            && let Some(entry) = cache.wrappers.get_mut(&id)
            && entry.is_detachable()
        {
            entry.set_lifetime(WrapperLifetime::Realm);
        }
    }

    pub(in crate::native_bridge) fn pin_detached_candidates(&self, isolate: &mut v8::Isolate) {
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        while let Some(id) = cache.detached_candidates.pop_front() {
            cache.pin_group(isolate, id);
            if let Some(entry) = cache.wrappers.get_mut(&id) {
                entry.set_lifetime(WrapperLifetime::Realm);
            }
        }
    }

    pub(in crate::native_bridge) fn retain_snapshot_nodes(
        &mut self,
        isolate: &mut v8::Isolate,
        handles: &[DomHandle],
    ) {
        self.external_nodes.extend(handles.iter().copied());
        for &node in handles {
            if let Some(graph) = &mut self.oilpan {
                graph.pin_member(node);
            }
            // A compact singleton or detached snapshot may expose an ID
            // before the first wrapper exists. Reserve it now so the first
            // materialization cannot enroll it as a fresh parser element.
            let (id, inserted) = self.intern_reflector(&BridgeHandle::Node(node));
            if !inserted {
                self.retain_node_wrapper(isolate, id, false);
            }
        }
    }
}

#[derive(Default)]
struct Pending {
    leaves: Vec<(ReflectorId, DomHandle)>,
    trees: Vec<Subtree>,
}

struct Subtree {
    nodes: Vec<DomHandle>,
    wrappers: Vec<ReflectorId>,
}

// Bound both the walk up to a detached root and the work required to pin a
// published group synchronously. An oversized tree keeps its strong roots.
const MAX_SUBTREE: usize = 256;

impl PageScriptHost {
    pub(in crate::native_bridge) fn track_element_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
        node: DomHandle,
        object: v8::Local<'_, v8::Object>,
    ) {
        let identity = &self.bridge.identity;
        // Only the legacy weak-cache collector needs leaf enrollment.
        if identity.traces_dom_nodes()
            || document != self.dom_host().document_handle()
            || object.get_creation_context(scope) != self.page_default_context(scope)
            || !self.dom_host().is_detached_element_leaf(node)
        {
            return;
        }
        let Some(id) = identity.existing_reflector_id(&BridgeHandle::Node(node)) else {
            return;
        };
        identity.track_candidate(id);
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
        if isolate.get_cpp_heap().is_some() {
            return Self::collect_oilpan_nodes(host, isolate, trigger, collect);
        }
        let budget = match trigger {
            DomGcTrigger::Explicit => usize::MAX,
            DomGcTrigger::Scheduled { budget } => budget,
        };
        let pending = host.borrow().prepare_detached_elements(isolate, budget);
        // The batch holds only IDs, never a registry borrow or a local root.
        let result = collect(isolate);
        if !pending.leaves.is_empty() || !pending.trees.is_empty() {
            host.borrow_mut().finish_detached_elements(pending);
        }
        result
    }

    fn prepare_detached_elements(&self, isolate: &mut v8::Isolate, budget: usize) -> Pending {
        let identity = &self.bridge.identity;
        let cache = &identity.default_world_wrapper_cache;
        let count = cache.borrow().detached_candidates.len().min(budget);
        if count == 0 || !self.can_collect_detached_elements() {
            return Pending::default();
        }

        // An unread static query may name a detached leaf. Bound the walk
        // even when a page has retained many large, overlapping lists. The
        // ordinary GC still runs and may clear their existing finalizers.
        let mut remaining = 65_536;
        let mut roots = self.detached_node_roots();
        for handles in identity.static_handle_collections.borrow().handles.values() {
            if handles.len() > remaining {
                return Pending::default();
            }
            remaining -= handles.len();
            roots.extend(handles.iter().copied());
        }
        let mut pending = Pending::default();
        let mut cache = cache.borrow_mut();
        let mut visited = HashSet::new();
        let mut work = budget;
        for _ in 0..count {
            // Leave untouched candidates at the front for the next turn.
            // Sparse trees can exhaust the traversal budget long before
            // the wrapper budget, even when the queue itself is short.
            if work == 0 {
                break;
            }
            let id = cache
                .detached_candidates
                .pop_front()
                .expect("queued wrapper");
            if !cache
                .wrappers
                .get(&id)
                .is_some_and(BridgeCachedWrapper::is_detachable)
            {
                continue;
            };
            let Some(BridgeHandle::Node(node)) = identity.bridge_handle(id) else {
                unreachable!("only element wrappers are queued")
            };
            let dom = self.dom_host();
            let Some(record) = dom.node(node) else {
                continue;
            };
            if identity.isolated_world_wrapper_caches.is_some()
                || record.owner_document() != Some(dom.document_handle())
            {
                cache.pin_group(isolate, id);
                cache
                    .wrappers
                    .get_mut(&id)
                    .unwrap()
                    .set_lifetime(WrapperLifetime::Realm);
                continue;
            }
            if record.is_connected() || roots.contains(&node) {
                cache.pin_group(isolate, id);
                cache.detached_candidates.push_back(id);
                continue;
            }
            if record.parent_node().is_some() || record.has_child_nodes() {
                cache.detached_candidates.push_back(id);
                if !visited.contains(&node) {
                    if let Some(tree) = self.prepare_subtree(
                        isolate,
                        &mut cache,
                        node,
                        &roots,
                        &mut visited,
                        &mut work,
                    ) {
                        pending.trees.push(tree);
                    } else {
                        // A newly observed native root can be an unwrapped
                        // descendant. Cancel the whole previous publication.
                        cache.pin_group(isolate, id);
                    }
                }
                continue;
            }
            // Parser elements participate only as members of a subtree.
            if record.flags().parser_created() {
                cache.detached_candidates.push_back(id);
                continue;
            }
            let entry = cache.wrappers.get_mut(&id).unwrap();
            if !self.can_release_element(node) {
                entry.restore_root(isolate);
                entry.set_lifetime(WrapperLifetime::Realm);
                continue;
            }
            if let RealmObjectHandle::Strong(root, lifetime) = &entry.wrapper {
                entry.wrapper = RealmObjectHandle::Traced(v8::Weak::new(isolate, root), *lifetime);
            }
            pending.leaves.push((id, node));
        }
        pending
    }

    fn prepare_subtree(
        &self,
        isolate: &mut v8::Isolate,
        cache: &mut BridgeContextWrapperCache,
        start: DomHandle,
        roots: &HashSet<DomHandle>,
        visited: &mut HashSet<DomHandle>,
        work: &mut usize,
    ) -> Option<Subtree> {
        let host = self.dom_host();
        let mut root = start;
        let mut depth = 1;
        while let Some(parent) = host.dom().parent_node(root) {
            if depth >= MAX_SUBTREE || *work == 0 || visited.contains(&parent) {
                return None;
            }
            *work -= 1;
            root = parent;
            depth += 1;
        }
        let mut nodes = vec![root];
        let mut wrappers = Vec::new();
        let mut cursor = 0;
        while cursor < nodes.len() {
            let node = nodes[cursor];
            cursor += 1;
            if *work == 0 || !visited.insert(node) {
                return None;
            }
            *work -= 1;
            if roots.contains(&node) || !self.can_release_element(node) {
                return None;
            }
            match self
                .bridge
                .identity
                .existing_reflector_id(&BridgeHandle::Node(node))
            {
                Some(id) => {
                    let entry = cache.wrappers.get(&id)?;
                    if !entry.is_detachable() {
                        return None;
                    }
                    wrappers.push(id);
                }
                None if host.node(node)?.flags().parser_created() => {}
                None => return None,
            }
            for child in host.dom().child_ids(node) {
                if nodes.len() == MAX_SUBTREE {
                    return None;
                }
                nodes.push(child);
            }
        }
        if wrappers.len() < 2 {
            return None;
        }
        if wrappers
            .iter()
            .all(|id| cache.wrappers.get(id).unwrap().wrapper.is_strong())
        {
            cache.publish_links(isolate, &wrappers);
        }
        Some(Subtree { nodes, wrappers })
    }

    fn finish_detached_elements(&mut self, pending: Pending) {
        let mut retired = Vec::new();
        {
            let mut cache = self
                .bridge
                .identity
                .default_world_wrapper_cache
                .borrow_mut();
            for (id, node) in pending.leaves {
                let Some(entry) = cache.wrappers.get(&id).filter(|e| e.is_detachable()) else {
                    continue;
                };
                if entry.collected() {
                    cache.wrappers.remove(id);
                    retired.push(node);
                } else {
                    // A moderate notification can start an incremental GC.
                    cache.detached_candidates.push_back(id);
                }
            }
        }
        self.retire_detached_elements(&retired);
        for tree in pending.trees {
            let mut cache = self
                .bridge
                .identity
                .default_world_wrapper_cache
                .borrow_mut();
            if tree.wrappers.iter().all(|id| {
                cache.wrappers.get(id).is_some_and(|entry| {
                    entry.lifetime() == WrapperLifetime::Linked && entry.collected()
                })
            }) {
                for id in tree.wrappers {
                    cache.wrappers.remove(id);
                }
                drop(cache);
                self.retire_detached_subtree(&tree.nodes);
            }
        }
    }
}
