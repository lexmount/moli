//! Canonical wrappers from child and isolated realms trace their node. The
//! node traces them back for the lifetime of the creating realm. The shared
//! cache itself holds only weak handles.
use super::collections::{CachedView, VIEW_OWNER_TAG};
use super::*;

impl BridgeIdentityStore {
    pub(in crate::native_bridge::identity) fn is_active_secondary_cache(
        &self,
        context: v8::Local<'_, v8::Context>,
        cache: &Rc<RefCell<BridgeContextWrapperCache>>,
    ) -> bool {
        if crate::util::page_context_is_detached_document(context) {
            return false;
        }
        let Some(world) = crate::native_bridge::isolated_window_world_for_context(context) else {
            // The page and its child windows share one cache. Only the
            // primary realm publishes inline wrappers on the node itself.
            return Rc::ptr_eq(cache, &self.default_world_wrapper_cache)
                && context
                    .get_slot::<crate::util::MainDefaultWindowContext>()
                    .is_none();
        };
        // A world can span related Pages. Its cache and the native node
        // must belong to this exact host.
        self.isolated_world_wrapper_caches
            .as_ref()
            .and_then(|worlds| worlds.get(&world))
            .is_some_and(|entry| entry.as_ptr() == Rc::as_ptr(cache))
    }

    pub(in crate::native_bridge::identity) fn traced_realm_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'_, v8::Context>,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let cache = context.get_slot::<RefCell<BridgeContextWrapperCache>>()?;
        if !self.is_active_secondary_cache(context, &cache) {
            return None;
        }
        let cache = cache.borrow();
        let entry = cache.wrappers.get(&ReflectorId::node(id))?;
        // A sibling sharing this cache may already have retired. Its weak
        // handle alone cannot establish a backlink in the requesting realm.
        if !entry.is_detachable()
            || entry.creation_realm?.get()
                != context
                    .get_slot::<RuntimeObservableContextToken>()?
                    .as_u64()
        {
            return None;
        }
        entry.wrapper.to_local(scope)
    }
}

impl PageScriptHost {
    // The retiring Window already owns its Document. Only a separate
    // ordinary light tree can keep its own backlinks without tying the
    // realm to the active page or to a conservative native pin.
    fn independent_child_tree(
        &self,
        document: DomHandle,
        owner: DomHandle,
        checked: &mut HashMap<DomHandle, bool>,
    ) -> bool {
        let dom = self.dom_host();
        let Some(mut root) = dom.dom().node_ref(owner) else {
            return false;
        };
        if root.flags().connected()
            || root.owner_document().and_then(NodeRef::existing_id) != Some(document)
        {
            return false;
        }
        // Memoize the path as well as the root. Retiring a deep document
        // with a wrapper at each level must not walk every prefix again.
        let mut path = smallvec::SmallVec::<[DomHandle; 8]>::new();
        let independent = loop {
            let Some(id) = root.existing_id() else {
                break false;
            };
            if let Some(&result) = checked.get(&id) {
                break result;
            }
            path.push(id);
            if let Some(parent) = root.parent() {
                root = parent;
                continue;
            }
            break id != document
                && !dom.is_shadow_root(id)
                && std::iter::once(root).chain(root.descendants()).all(|node| {
                    // Unnumbered leaves are ordinary by construction.
                    node.existing_id().is_none_or(|id| {
                        let value = node.value();
                        ordinary(value)
                            && !value.is_html_element_named("template")
                            && (!dom.has_shadow_roots() || dom.shadow_root_handle(id).is_none())
                            && !self.bridge.identity.external_nodes.contains(&id)
                    })
                });
        };
        checked.extend(path.into_iter().map(|id| (id, independent)));
        independent
    }

    pub(in crate::native_bridge::identity) fn retire_realm_views(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        realm: NonZeroU64,
        cache: &mut BridgeContextWrapperCache,
    ) {
        let context = scope.get_current_context();
        let identity = &self.bridge.identity;
        let child_document = if identity.traces_dom_nodes()
            && crate::native_bridge::isolated_window_world_for_context(context).is_none()
        {
            context
                .get_slot::<crate::native_bridge::WindowEnvironmentSettings>()
                .map(|settings| settings.document_handle())
                .filter(|&id| self.is_traced_child_document(id))
        } else {
            None
        };
        // Use the surviving cache entries as the owner index. Keeping a
        // second ID list per realm would grow with every discarded subtree.
        let mut owners = HashSet::new();
        let mut checked = HashMap::new();
        let mut restore = |entry: &mut BridgeCachedWrapper, owner: Option<DomHandle>| {
            // A retained leaf should keep its own tree and document alive
            // without adding every other detached tree to the Window.
            if let (Some(document), Some(owner)) = (child_document, owner)
                && self.independent_child_tree(document, owner, &mut checked)
            {
                return;
            }
            entry.restore_root(scope);
            owners.extend(owner);
        };
        cache.wrappers.retain(|id, entry| {
            if entry.collected() {
                return false;
            }
            if entry.creation_realm == Some(realm) && entry.is_detachable() {
                let owner = match identity.bridge_handle(id) {
                    Some(
                        BridgeHandle::Node(owner)
                        | BridgeHandle::ClassList(owner, _)
                        | BridgeHandle::Style(owner)
                        | BridgeHandle::Dataset(owner),
                    ) => Some(owner),
                    _ => None,
                };
                restore(entry, owner);
            }
            true
        });
        for (view, entry) in &mut cache.live_collection_wrappers {
            if entry.creation_realm == Some(realm) && entry.is_detachable() {
                restore(entry, Some(view.root));
            }
        }
        let Some(graph) = &mut self.bridge.identity.oilpan else {
            return;
        };
        // All roots which need to move are restored before any unlink.
        // This realm may close outside a script turn.
        graph.unlink();
        let arena = graph.arena.borrow();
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
    pub(in crate::native_bridge::identity) fn bind_realm_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: &BridgeHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        match *handle {
            BridgeHandle::Node(id) => self.bind_realm::<NODE_TAG>(scope, id, wrapper),
            BridgeHandle::ClassList(id, _)
            | BridgeHandle::Dataset(id)
            | BridgeHandle::Style(id) => self.bind_realm_view(scope, id, wrapper),
            BridgeHandle::Window | BridgeHandle::ComputedStyle(..) => false,
        }
    }

    pub(in crate::native_bridge::identity) fn bind_realm_view(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        self.bind_realm::<VIEW_OWNER_TAG>(scope, id, wrapper)
    }

    fn bind_realm<const TAG: u16>(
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
