//! The primary child lists have a fixed identity on their owner. Each
//! wrapper traces its list, which traces its owner, with a reverse edge
//! for SameObject. No descriptor ID or weak handle table is needed.
//! The descriptor has no V8 state and can be released during sweeping.
use super::{collections::CachedView, *};
use crate::native_bridge::node::RelatedNode;
use moli_dom::native::oilpan::TracedNode;

const CHILD_LIST_TAG: u16 = 7;

// A private binding marker scoped to the isolate. A retained document
// continues to use its list's descriptor after its native tree is exported.
struct ChildListKey(v8::Global<v8::Symbol>);
type ChildListBinding<'s> = (v8::Local<'s, v8::Object>, v8::Local<'s, v8::Data>);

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
        // SAFETY: Only new_primary_child_list installs this isolate's symbol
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
    /// Retirement must preserve *both* lists, regardless of chain order.
    pub(super) fn visit_child_lists(
        &self,
        mut visit: impl FnMut(&Arc<LiveCollectionDescriptor>, &TracedObject),
    ) {
        let _: Option<()> = self.find_child_list(|descriptor, view| {
            visit(descriptor, view);
            None
        });
    }

    fn find_child_list<T>(
        &self,
        mut find: impl FnMut(&Arc<LiveCollectionDescriptor>, &TracedObject) -> Option<T>,
    ) -> Option<T> {
        // SAFETY: The owner is on the stack throughout this synchronous
        // traversal. No script, allocation, or edge mutation is permitted.
        let mut link = unsafe { UnsafePtr::new(&self.edges.lock().views) };
        while let Some(ptr) = link {
            let view = unsafe { ptr.as_ref() };
            if let Some(list) = &view.child_list
                && let Some(result) = find(&list.descriptor, &view.wrapper)
            {
                return Some(result);
            }
            link = unsafe { UnsafePtr::new(&*view.next.lock()) };
        }
        None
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
        // Each primary owner has at most one list of each kind. A hit
        // needs neither the next link's lock nor any older cached views.
        self.find_child_list(|descriptor, view| {
            if descriptor.query_kind == kind {
                view.get(scope)
            } else {
                None
            }
        })
    }
}

impl PageScriptHost {
    /// Only this factory can publish the special indexed holder. All
    /// preconditions are checked before creating it. A failed candidate
    /// keeps its descriptor for ordinary registration in the caller.
    pub(in crate::native_bridge) fn new_primary_child_list<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: LiveCollectionDescriptor,
    ) -> Result<ChildListBinding<'s>, LiveCollectionDescriptor> {
        if !descriptor.fixed_child_list() {
            return Err(descriptor);
        }
        let identity = &self.bridge.identity;
        let Some(graph) = &identity.oilpan else {
            return Err(descriptor);
        };
        let context = scope.get_current_context();
        if crate::util::active_document_host_from_context_slot(context)
            .is_none_or(|host| !std::ptr::eq(host, self))
        {
            return Err(descriptor);
        }
        let cache = context_wrapper_cache(scope);
        if !Rc::ptr_eq(&cache, &identity.default_world_wrapper_cache) {
            return Err(descriptor);
        }
        let id = descriptor.root;
        graph.pin_member(id);
        let Some(owner) = graph.arena.borrow().lookup(id) else {
            return Err(descriptor);
        };
        // No arena or cache borrow crosses object allocation. This plain
        // ObjectTemplate does not call script or expose the new holder.
        // SAFETY: Only the CHILD_LIST_TAG binding below can be installed
        // on this holder. The holder is private until that step completes.
        let wrapper = unsafe { crate::native_bridge::collections::new_primary_child_holder(scope) };
        assert!(wrapper.is_api_wrapper());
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
            graph: graph.key,
            descriptor: Arc::new(descriptor),
        };
        // SAFETY: We pinned the owner in this graph. Both handles
        // remain on the stack until the traced edges are installed. There
        // is no incumbent binding on this fresh view.
        unsafe {
            let view = CachedView::attach_view(scope, owner.as_ref(), wrapper, None, Some(list));
            v8::Object::wrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper, &view);
        }
        graph.attach_inline_cache(scope, &mut cache.borrow_mut());
        let (word, mask) = bit(id);
        let mut arena = graph.arena.borrow_mut();
        arena.blocks[id.index() / PAGE]
            .as_mut()
            .expect("live owner")
            .child_lists[word] |= mask;
        Ok((wrapper, marker.into()))
    }
}

impl ChildList {
    /// Bound the walk by physical siblings, including text and comments.
    /// Stop on the requested record before fetching its successor. None
    /// selects the versioned cache for distant or sparse positions.
    #[inline]
    fn nearby_member<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        host: &PageScriptHost,
        mut index: usize,
    ) -> Option<RelatedNode<'s>> {
        const MAX_LINKS: usize = 8;
        if index >= MAX_LINKS {
            return None;
        }
        let elements_only = self.descriptor.query_kind == LiveCollectionQueryKind::Children;
        // SAFETY: The validated wrapper traces the list and its owner.
        // The DOM is borrowed for this synchronous walk, with no mutation
        // or script entry until only a Local or node ID remains.
        let root = unsafe { self.owner.get()? };
        debug_assert_eq!(root.id, self.descriptor.root);
        let mut next = unsafe { root.edge(Link::First).get() };
        for _ in 0..MAX_LINKS {
            let Some(child) = next else {
                return Some(RelatedNode::Null);
            };
            if !elements_only || child.value().is_element() {
                if index == 0 {
                    return Some(child.primary_child_value(scope, host));
                }
                index -= 1;
            }
            // SAFETY: Same live owner and DOM borrow as above.
            next = unsafe { child.edge(Link::Next).get() };
        }
        next.is_none().then_some(RelatedNode::Null)
    }
}

impl HeapNode {
    #[inline]
    fn primary_child_value<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        host: &PageScriptHost,
    ) -> RelatedNode<'s> {
        match self.primary_wrapper(scope, host) {
            Some(wrapper) => RelatedNode::Wrapper(wrapper),
            None => RelatedNode::Handle(self.id),
        }
    }
}

impl PageScriptHost {
    /// Resolve the immutable binding once in its active creation realm.
    /// A short walk and a versioned lookup use the same primary wrapper
    /// rule. Only a Local or an ID crosses subsequent wrapper creation.
    pub(in crate::native_bridge) fn primary_child_member<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        index: usize,
    ) -> Option<(*mut Self, RelatedNode<'s>)> {
        let field = wrapper.get_internal_field(scope, 1)?;
        let view = ChildList::unwrap(scope, wrapper, field)?;
        Self::read_child_view(scope, wrapper, view, index)
    }

    /// # Safety
    /// Only the indexed getter of a primary child holder may call this.
    /// The argument must be the actual V8 interceptor holder, never the
    /// receiver of an inherited or borrowed operation.
    #[inline]
    pub(in crate::native_bridge) unsafe fn primary_child_from_holder<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        index: usize,
    ) -> Option<(*mut Self, RelatedNode<'s>)> {
        // SAFETY: new_primary_child_list installs this exact binding
        // before publishing the holder. Retirement keeps the binding
        // intact and invalidates the context and graph checks below.
        let view = unsafe { v8::Object::unwrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper)? };
        Self::read_child_view(scope, wrapper, view, index)
    }

    #[inline]
    fn read_child_view<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        view: UnsafePtr<CachedView>,
        index: usize,
    ) -> Option<(*mut Self, RelatedNode<'s>)> {
        let context = scope.get_current_context();
        let runtime = crate::util::active_document_host_from_context_slot(context)?;
        // SAFETY: The caller entered the collection's creation context.
        // The host is live and the wrapper traces this exact view.
        let host = unsafe { &*runtime };
        let list = unsafe { view.as_ref() }.child_list.as_ref()?;
        let graph = host.bridge.identity.oilpan.as_ref()?;
        if list.graph != graph.key || !host.is_primary_view_realm(scope, context) {
            return None;
        }
        if let Some(member) = list.nearby_member(scope, host, index) {
            return Some((runtime, member));
        }
        // Preserve the existing single-index / full snapshot promotion
        // rule and query-version invalidation. No descriptor re-resolution,
        // cache lookup by realm or JS-wrapper unwrap on a distant hit.
        let Some(id) = list.descriptor.item(scope, wrapper, host, index) else {
            return Some((runtime, RelatedNode::Null));
        };
        let node = graph.arena.borrow().lookup(id)?;
        // SAFETY: The current-version result is a child of the traced
        // owner. No JS call or allocation occurs during this read.
        let child = unsafe { node.as_ref() };
        debug_assert_eq!(child.id, id);
        Some((runtime, child.primary_child_value(scope, host)))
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
