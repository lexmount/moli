//! The primary child lists have a fixed identity on their owner. Each
//! wrapper traces its list, which traces its owner, with a reverse edge
//! for SameObject. No descriptor ID or weak handle table is needed.
//! The descriptor has no V8 state and can be released during sweeping.
use super::{collections::CachedView, *};

const CHILD_LIST_TAG: u16 = 7;

// A private binding marker scoped to the isolate. A retained document
// continues to use its list's descriptor after its native tree is exported.
struct ChildListKey(v8::Global<v8::Symbol>);

pub(super) struct ChildList {
    pub(super) owner: Member<HeapNode>,
    graph: u64,
    descriptor: Arc<LiveCollectionDescriptor>,
}

impl ChildList {
    fn unwrap(
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        field: v8::Local<'_, v8::Data>,
    ) -> Option<UnsafePtr<CachedView>> {
        if scope.get_slot::<ChildListKey>()?.0 != field || !wrapper.is_api_wrapper() {
            return None;
        }
        // SAFETY: Only bind_child_list installs this isolate's symbol
        // after publishing the matching CHILD_LIST_TAG binding.
        unsafe { v8::Object::unwrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper) }
    }
}

impl LiveCollectionDescriptor {
    fn fixed_child_list(&self) -> bool {
        matches!(
            (self.collection_kind, self.query_kind),
            (
                CollectionKind::HtmlCollection,
                LiveCollectionQueryKind::Children
            ) | (
                CollectionKind::NodeList,
                LiveCollectionQueryKind::ChildNodes
            )
        ) && !self.include_root
            && self.query.is_none()
            && self.tag_name_html_document.is_none()
    }

    pub(in crate::native_bridge) fn from_child_view(
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        field: v8::Local<'_, v8::Data>,
    ) -> Option<Arc<Self>> {
        let view = ChildList::unwrap(scope, wrapper, field)?;
        // SAFETY: The Local keeps this immutable descriptor edge live.
        Some(
            unsafe { view.as_ref() }
                .child_list
                .as_ref()?
                .descriptor
                .clone(),
        )
    }

    pub(super) fn inline_child_owner(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        graph: &Graph,
    ) -> Option<UnsafePtr<HeapNode>> {
        let field = wrapper.get_internal_field(scope, 1)?;
        let view = ChildList::unwrap(scope, wrapper, field)?;
        // SAFETY: Only follow the immutable member of a live wrapper,
        // in the original graph, for this exact child list.
        let list = unsafe { view.as_ref() }.child_list.as_ref()?;
        if list.graph != graph.key || !std::ptr::eq(self, list.descriptor.as_ref()) {
            return None;
        }
        unsafe { UnsafePtr::new(&list.owner) }
    }
}

impl HeapNode {
    pub(super) fn visit_child_lists(
        &self,
        mut visit: impl FnMut(&Arc<LiveCollectionDescriptor>, &TracedObject),
    ) {
        // SAFETY: The owner is on the stack throughout this synchronous
        // traversal. No script, allocation, or edge mutation is permitted.
        let mut link = unsafe { UnsafePtr::new(&self.edges.lock().views) };
        while let Some(ptr) = link {
            let view = unsafe { ptr.as_ref() };
            if let Some(list) = &view.child_list {
                visit(&list.descriptor, &view.wrapper);
            }
            link = unsafe { UnsafePtr::new(&*view.next.lock()) };
        }
    }
}

impl InlineWrappers {
    pub(in crate::native_bridge::identity) fn child<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        descriptor: &LiveCollectionDescriptor,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if !descriptor.fixed_child_list() {
            return None;
        }
        let owner = self.owner.upgrade()?;
        let arena = owner.borrow();
        let root = descriptor.root;
        let block = arena.blocks.get(root.index() / PAGE)?.as_ref()?;
        let (word, mask) = bit(root);
        if block.child_lists[word] & mask == 0 {
            return None;
        }
        let ptr = arena.lookup(root)?;
        // SAFETY: The pointer is used only on this stack during the read.
        unsafe { ptr.as_ref() }.cached_child(scope, descriptor.query_kind)
    }
}

impl HeapNode {
    pub(super) fn cached_child<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        kind: LiveCollectionQueryKind,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let mut result = None;
        self.visit_child_lists(|descriptor, view| {
            if descriptor.query_kind == kind {
                result = view.get(scope);
            }
        });
        result
    }
}

impl Graph {
    pub(in crate::native_bridge::identity) fn bind_child_list<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: &Arc<LiveCollectionDescriptor>,
        wrapper: v8::Local<'_, v8::Object>,
        cache: &RefCell<BridgeContextWrapperCache>,
    ) -> Option<v8::Local<'s, v8::Symbol>> {
        if !descriptor.fixed_child_list() || !wrapper.is_api_wrapper() {
            return None;
        }
        let id = descriptor.root;
        let owner = self.arena.borrow().lookup(id)?;
        let marker = if let Some(key) = scope.get_slot::<ChildListKey>() {
            v8::Local::new(scope, &key.0)
        } else {
            let key = v8::Symbol::new(scope, None);
            let global = v8::Global::new(scope, key);
            scope.set_slot(ChildListKey(global));
            key
        };
        let list = ChildList {
            owner: Member::new(&owner),
            graph: self.key,
            descriptor: descriptor.clone(),
        };
        // SAFETY: The caller pinned the owner in this graph. Both handles
        // remain on the stack until the traced edges are installed. There
        // is no incumbent binding on this fresh view.
        unsafe {
            let view = CachedView::attach_view(scope, owner.as_ref(), wrapper, None, Some(list));
            v8::Object::wrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper, &view);
        }
        self.attach_inline_cache(scope, &mut cache.borrow_mut());
        let (word, mask) = bit(id);
        let mut arena = self.arena.borrow_mut();
        arena.blocks[id.index() / PAGE]
            .as_mut()
            .expect("live owner")
            .child_lists[word] |= mask;
        Some(marker)
    }
}

impl PageScriptHost {
    /// Read a short child list in its own active realm. Use the descriptor
    /// and owner from one binding. The returned Local or handle is independent
    /// of the borrowed list and can be consumed after the native walk.
    pub(in crate::native_bridge) fn primary_child_member<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        mut index: usize,
    ) -> Option<(*mut Self, crate::native_bridge::node::RelatedNode<'s>)> {
        use crate::native_bridge::node::RelatedNode;
        const MAX_LINKS: usize = 8;
        if index >= MAX_LINKS {
            return None;
        }
        let field = wrapper.get_internal_field(scope, 1)?;
        let view = ChildList::unwrap(scope, wrapper, field)?;
        let context = scope.get_current_context();
        let runtime = crate::util::context_host_ptr_from_context_slot(context)?;
        // SAFETY: The collection's creation context has been entered by the
        // caller. The host must still be active in that realm. The wrapper
        // keeps the list and its immutable owner edge alive until we return.
        let host = unsafe { &*runtime };
        let list = unsafe { view.as_ref() }.child_list.as_ref()?;
        if list.graph != host.bridge.identity.oilpan.as_ref()?.key
            || !host.can_read_primary_views(scope)
        {
            return None;
        }
        let elements_only = list.descriptor.query_kind == LiveCollectionQueryKind::Children;
        // SAFETY: The active graph and the view both trace this owner.
        let root = NodeRef::from_traced(unsafe { list.owner.get()? });
        debug_assert_eq!(root.id(), list.descriptor.root);
        for (steps, child) in root.children().enumerate() {
            if steps == MAX_LINKS {
                return None;
            }
            if elements_only && !child.value().is_element() {
                continue;
            }
            if index == 0 {
                return Some((
                    runtime,
                    match host.primary_member(scope, child) {
                        Some(wrapper) => RelatedNode::Wrapper(wrapper),
                        None => RelatedNode::Handle(child.id()),
                    },
                ));
            }
            index -= 1;
        }
        Some((runtime, RelatedNode::Null))
    }

    pub(in crate::native_bridge) fn cached_child_list<'s>(
        scope: &v8::PinScope<'s, '_>,
        owner: NodeRef<'_>,
        kind: LiveCollectionQueryKind,
    ) -> Option<v8::Local<'s, v8::Object>> {
        owner.traced::<HeapNode>()?.cached_child(scope, kind)
    }
}

#[cfg(test)]
impl PageScriptHost {
    pub(crate) fn registered_live_collections_for_test(&self) -> (usize, usize) {
        let identity = &self.bridge.identity;
        (
            identity.live_collections.descriptors.len(),
            identity
                .default_world_wrapper_cache
                .borrow()
                .live_collection_wrappers
                .len(),
        )
    }
}
