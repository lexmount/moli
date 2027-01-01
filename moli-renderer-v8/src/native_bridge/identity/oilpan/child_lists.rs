//! The primary child lists have a fixed identity on their owner. Each
//! wrapper traces its list, which traces its owner, with a reverse edge
//! for SameObject. No descriptor ID or weak handle table is needed.
//! The descriptor has no V8 state and can be released during sweeping.
use super::{collections::CachedView, *};
use crate::native_bridge::node::RelatedNode;
use moli_dom::native::oilpan::TracedNode;

const CHILD_LIST_TAG: u16 = 7;

pub(super) struct ChildList {
    pub(super) owner: Member<HeapNode>,
    graph: u64,
    kind: LiveCollectionQueryKind,
    descriptor: std::sync::OnceLock<Arc<LiveCollectionDescriptor>>,
}

impl ChildList {
    /// The owner and kind suffice for near indices and SameObject hits.
    /// Materialize a shared descriptor only for general operations or
    /// retirement. It owns no V8 state and may be dropped by the sweeper.
    fn descriptor(&self) -> &Arc<LiveCollectionDescriptor> {
        self.descriptor.get_or_init(|| {
            // SAFETY: The holder Local traces this immutable owner edge.
            // Ordinary reads hold no arena or edge lock. Retirement first
            // publishes every wrapped owner, so export cannot allocate there.
            let owner = unsafe { self.owner.get() }.expect("bound child list");
            Arc::new(LiveCollectionDescriptor::for_child_list(
                owner.export_id(),
                self.kind,
            ))
        })
    }

    fn unwrap(
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        field: v8::Local<'_, v8::Data>,
    ) -> Option<UnsafePtr<CachedView>> {
        if !crate::native_bridge::collections::has_child_list_marker(scope, field)
            || !wrapper.is_api_wrapper()
        {
            return None;
        }
        // SAFETY: This marker is confined to primary holders and their
        // unbound sources. A missing CHILD_LIST_TAG binding returns None.
        unsafe { v8::Object::unwrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper) }
    }
}

impl LiveCollectionDescriptor {
    fn child_kind(query_kind: LiveCollectionQueryKind) -> CollectionKind {
        match query_kind {
            LiveCollectionQueryKind::Children => CollectionKind::HtmlCollection,
            LiveCollectionQueryKind::ChildNodes => CollectionKind::NodeList,
            _ => unreachable!("only fixed child lists use a deferred descriptor"),
        }
    }

    fn for_child_list(root: DomHandle, query_kind: LiveCollectionQueryKind) -> Self {
        Self {
            collection_kind: Self::child_kind(query_kind),
            query_kind,
            root,
            query: None,
            include_root: false,
            tag_name_html_document: None,
            resolution_cache: Default::default(),
        }
    }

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
                .descriptor()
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
        if list.graph != graph.key || !std::ptr::eq(self, list.descriptor.get()?.as_ref()) {
            return None;
        }
        unsafe { UnsafePtr::new(&list.owner) }
    }
}

impl HeapNode {
    // A pending primary wrapper may already own children or childNodes.
    // CachedView::attach_view keeps both ahead of all non-child views.
    pub(super) fn has_primary_child_list(&self) -> bool {
        // SAFETY: The mutator is publishing a rooted node. This shared
        // read finishes under the edge lock without script or allocation.
        let edges = self.edges.lock();
        unsafe { edges.views.get() }.is_some_and(|view| view.child_list.is_some())
    }

    /// Retirement must preserve *both* lists, regardless of chain order.
    pub(super) fn visit_child_lists(
        &self,
        mut visit: impl FnMut(&Arc<LiveCollectionDescriptor>, &TracedObject),
    ) {
        self.for_each_child_list(|list, wrapper| visit(list.descriptor(), wrapper));
    }

    fn for_each_child_list(&self, mut visit: impl FnMut(&ChildList, &TracedObject)) {
        // SAFETY: The owner is on the stack throughout this synchronous
        // traversal. No script, managed allocation or edge mutation is permitted.
        let mut link = unsafe { UnsafePtr::new(&self.edges.lock().views) };
        while let Some(ptr) = link {
            let view = unsafe { ptr.as_ref() };
            if let Some(list) = &view.child_list {
                visit(list, &view.wrapper);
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
    #[inline]
    pub(super) fn cached_child<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        kind: LiveCollectionQueryKind,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // SAFETY: As for HeapNode::edge, the sole mutator holds the
        // owner live and cannot enter script or splice a view during
        // this read. The concurrent visitor reads these strong Members
        // by shared reference. All writes and marking still take locks.
        // Do not extend this protocol to weak slots or a mutable JS edge.
        let mut slot = unsafe { &(*self.edges.data_ptr()).views };
        while let Some(view) = unsafe { slot.get() } {
            // attach_view puts every primary child list before all other
            // views. Removing a realm only unlinks non-primary entries.
            let list = view.child_list.as_ref()?;
            if list.kind == kind
                && let Some(wrapper) = view.wrapper.get(scope)
            {
                return Some(wrapper);
            }
            slot = unsafe { &*view.next.data_ptr() };
        }
        None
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
    ) -> Result<(v8::Local<'s, v8::Object>, bool), LiveCollectionDescriptor> {
        if !descriptor.fixed_child_list() {
            return Err(descriptor);
        }
        let identity = &self.bridge.identity;
        let Some(graph) = &identity.oilpan else {
            return Err(descriptor);
        };
        let context = scope.get_current_context();
        if crate::util::active_document_host(scope, context)
            .is_none_or(|host| !std::ptr::eq(host, self))
        {
            return Err(descriptor);
        }
        let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() else {
            return Err(descriptor);
        };
        if !Rc::ptr_eq(&cache, &identity.default_world_wrapper_cache) {
            return Err(descriptor);
        }
        let id = descriptor.root;
        graph.pin_member(id);
        let Some(owner) = graph.arena.borrow().lookup(id) else {
            return Err(descriptor);
        };
        // SAFETY: The arena pin covers the allocation in this graph.
        Ok(unsafe {
            graph.bind_primary_child(scope, context, owner, descriptor.query_kind, &cache)
        })
    }
}

impl Graph {
    /// # Safety
    /// The owner must belong to this graph and be kept alive by a pin or
    /// a strong Local throughout allocation. The cache is its primary world.
    unsafe fn bind_primary_child<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
        owner: UnsafePtr<HeapNode>,
        kind: LiveCollectionQueryKind,
        cache: &RefCell<BridgeContextWrapperCache>,
    ) -> (v8::Local<'s, v8::Object>, bool) {
        // No arena or cache borrow crosses object allocation. This plain
        // ObjectTemplate does not call script or expose the new holder.
        // SAFETY: Only the CHILD_LIST_TAG binding below can be installed
        // on this holder. The holder is private until that step completes.
        let (wrapper, linked) = unsafe {
            crate::native_bridge::collections::new_primary_child_holder(scope, context, kind)
        };
        assert!(wrapper.is_api_wrapper());
        let list = ChildList {
            owner: Member::new(&owner),
            graph: self.key,
            kind,
            descriptor: Default::default(),
        };
        // SAFETY: The caller roots this exact owner. Both handles stay on
        // the stack until all traced edges have been installed.
        unsafe {
            let view = CachedView::attach_view(scope, owner.as_ref(), wrapper, None, Some(list));
            v8::Object::wrap::<CHILD_LIST_TAG, CachedView>(scope, wrapper, &view);
        }
        // SAFETY: The new holder now traces the same owner. Only a
        // previously bound inline target may have no number. Its cache
        // is already attached and export_child will set both masks.
        let record = unsafe { owner.as_ref() };
        if let Some(id) = record.id.get() {
            self.attach_inline_cache(scope, &mut cache.borrow_mut());
            let (word, mask) = bit(id);
            self.arena.borrow_mut().blocks[id.index() / PAGE]
                .as_mut()
                .expect("live owner")
                .child_lists[word] |= mask;
        } else {
            debug_assert!(record.has_pending_wrapper());
        }
        (wrapper, linked)
    }
}

enum Nearby<'s> {
    Ready(RelatedNode<'s>),
    Cold(UnsafePtr<HeapNode>),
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
    ) -> Option<Nearby<'s>> {
        const MAX_LINKS: usize = 8;
        if index >= MAX_LINKS {
            return None;
        }
        let elements_only = self.kind == LiveCollectionQueryKind::Children;
        // SAFETY: The validated wrapper traces the list and its owner.
        // The DOM is borrowed for this synchronous walk, with no mutation
        // or script entry. On a cold read, copy only the incoming strong
        // edge, protected by the list Local until wrapper publication.
        let root = unsafe { self.owner.get()? };
        let mut edge = unsafe { root.edge(Link::First) };
        for _ in 0..MAX_LINKS {
            // SAFETY: The owner retains the whole sibling chain.
            let Some(child) = (unsafe { edge.get() }) else {
                return Some(Nearby::Ready(RelatedNode::Null));
            };
            if !elements_only || child.data().as_element().is_some() {
                if index == 0 {
                    return Some(if let Some(wrapper) = child.primary_wrapper(scope, host) {
                        Nearby::Ready(RelatedNode::Wrapper(wrapper))
                    } else {
                        // SAFETY: This nonempty edge is the very slot
                        // from which the current child was just read.
                        Nearby::Cold(unsafe { UnsafePtr::new(edge)? })
                    });
                }
                index -= 1;
            }
            // SAFETY: Same live owner and DOM borrow as above.
            edge = unsafe { child.edge(Link::Next) };
        }
        // SAFETY: The final sibling slot is still protected by the owner.
        unsafe { edge.get() }
            .is_none()
            .then_some(Nearby::Ready(RelatedNode::Null))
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
            None => RelatedNode::Handle(self.export_id()),
        }
    }
}

impl PageScriptHost {
    /// Resolve the immutable binding once in its active creation realm.
    /// A short walk and a versioned lookup use the same primary wrapper
    /// rule. A cold short walk transfers a protected member after all
    /// payload and sibling slot borrows have ended.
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
        let runtime = crate::util::active_document_host(scope, context)?;
        // SAFETY: The caller entered the collection's creation context.
        // The host is live and the wrapper traces this exact view.
        let host = unsafe { &*runtime };
        let list = unsafe { view.as_ref() }.child_list.as_ref()?;
        let graph = host.bridge.identity.oilpan.as_ref()?;
        if list.graph != graph.key || !host.is_page_default_context(context) {
            return None;
        }
        if let Some(member) = list.nearby_member(scope, host, index) {
            let item = match member {
                Nearby::Ready(item) => item,
                Nearby::Cold(node) => graph
                    .member_wrapper(scope, context, host, &node)
                    .map_or_else(
                        || RelatedNode::Handle(graph.export_handle(&node)),
                        RelatedNode::Wrapper,
                    ),
            };
            return Some((runtime, item));
        }
        // Preserve the existing single-index / full snapshot promotion
        // rule and query-version invalidation. No descriptor re-resolution,
        // cache lookup by realm or JS-wrapper unwrap on a distant hit.
        let Some(id) = list.descriptor().item(scope, wrapper, host, index) else {
            return Some((runtime, RelatedNode::Null));
        };
        let node = graph.arena.borrow().lookup(id)?;
        // SAFETY: The current-version result is a child of the traced
        // owner. No JS call or allocation occurs during this read.
        let child = unsafe { node.as_ref() };
        debug_assert_eq!(child.issued(), id);
        Some((runtime, child.primary_child_value(scope, host)))
    }

    /// Search only actual virtual indices. A hole begins the potentially
    /// observable prototype tail, which remains V8's responsibility.
    pub(in crate::native_bridge) fn primary_child_index_of<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        holder: v8::Local<'s, v8::Object>,
        needle: v8::Local<'s, v8::Object>,
        range: std::ops::Range<u32>,
    ) -> Option<(u32, u32)> {
        let context = scope.get_current_context();
        if holder.get_creation_context(scope)? != context {
            return None;
        }
        let runtime = crate::util::active_document_host(scope, context)?;
        // SAFETY: The active context owns this host for the entire native
        // comparison. The holder's private binding traces the list and root.
        let host = unsafe { &*runtime };
        let graph = host.bridge.identity.oilpan.as_ref()?;
        if !host.is_page_default_context(context) {
            return None;
        }
        let field = holder.get_internal_field(scope, 1)?;
        let view = ChildList::unwrap(scope, holder, field)?;
        let list = unsafe { view.as_ref() }.child_list.as_ref()?;
        if list.graph != graph.key {
            return None;
        }
        let target = graph.index_of_target(scope, host, needle)?;
        // SAFETY: The target has canonical JS identity. No
        // author code, heap allocation, coercion or mutation during the walk.
        // The holder retains the light tree and the needle roots the target.
        let target = unsafe { target.as_ref() };
        let elements_only = list.kind == LiveCollectionQueryKind::Children;
        let mut position = 0;
        let owner = unsafe { list.owner.get()? };
        let mut edge = unsafe { owner.edge(Link::First) };
        while position < range.end {
            let Some(child) = (unsafe { edge.get() }) else {
                break;
            };
            if !elements_only || child.data().as_element().is_some() {
                if position >= range.start && std::ptr::eq(child, target) {
                    return Some((position, position + 1));
                }
                position += 1;
            }
            edge = unsafe { child.edge(Link::Next) };
        }
        Some((u32::MAX, position.max(range.start)))
    }

    /// Only a direct Element in the active primary world can resolve
    /// its child here. Other realms and adopted facades need wrapper pairing.
    pub(in crate::native_bridge) fn primary_element_child<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        first: bool,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let (runtime, context, owner) = Self::inline_node_target(scope, target, true)?;
        // SAFETY: The context slot validates the host. The target Local
        // retains the owner and all light-tree edges throughout this walk.
        let host = unsafe { &*runtime };
        if context != scope.get_current_context() || !host.is_page_default_context(context) {
            return None;
        }
        let node = NodeRef::from_traced(unsafe { owner.as_ref() });
        node.data().as_element()?;
        let child = if first {
            node.first_element_child()
        } else {
            node.last_element_child()
        };
        let Some(child) = child else {
            return Some(None);
        };
        // SAFETY: The selected child belongs to the rooted light tree.
        // Transfer just the stack handle across wrapper allocation.
        let ptr = unsafe { child.traced::<HeapNode>()?.incoming()? };
        let graph = host.bridge.identity.oilpan.as_ref()?;
        let wrapper = graph.member_wrapper(scope, context, host, &ptr)?;
        (wrapper.get_creation_context(scope) == Some(context)).then_some(Some(wrapper))
    }

    /// Reuse the owner's direct binding for a same-realm property read.
    /// The target Local traces the node, including through a GC during
    /// holder creation. No native borrow crosses prototype installation.
    pub(in crate::native_bridge) fn primary_child_for_target<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        kind: LiveCollectionQueryKind,
        require_element: bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (runtime, context, owner) = Self::inline_node_target(scope, target, true)?;
        // SAFETY: The Local roots the validated target for this read.
        let node = unsafe { owner.as_ref() };
        if require_element {
            node.data().as_element()?;
        } else if kind == LiveCollectionQueryKind::Children && !node.data().can_have_children() {
            return None;
        }
        if let Some(wrapper) = node.cached_child(scope, kind) {
            return Some(wrapper);
        }
        // SAFETY: The target's context slot validated this host above.
        let host = unsafe { &*runtime };
        if context != scope.get_current_context() || !host.is_page_default_context(context) {
            return None;
        }
        let identity = &host.bridge.identity;
        let cache = host.primary_wrapper_cache(context);
        // A descriptor in another binding requires an existing number.
        // An unnumbered owner can only have the inline views checked above.
        if let Some(root) = node.id.get() {
            let cache = cache.borrow();
            if !cache.live_collection_wrappers.is_empty()
                && cache
                    .live_collection_wrappers
                    .contains_key(&LiveCollectionDescriptor::for_child_list(root, kind))
            {
                return None;
            }
        }
        let graph = identity.oilpan.as_ref()?;
        // SAFETY: The canonical target Local traces this exact HeapNode.
        // No operation above can call script or replace its graph.
        let (wrapper, linked) =
            unsafe { graph.bind_primary_child(scope, context, owner, kind, cache) };
        if !linked {
            crate::native_bridge::collections::finish_primary_child_list(
                scope,
                wrapper,
                LiveCollectionDescriptor::child_kind(kind),
            );
        }
        Some(wrapper)
    }
}

#[cfg(test)]
impl PageScriptHost {
    pub(crate) fn child_view_counts_for_test(&self, root: DomHandle) -> (usize, usize) {
        let graph = self.bridge.identity.oilpan.as_ref().unwrap();
        let owner = graph.arena.borrow().lookup(root).unwrap();
        let mut counts = (0, 0);
        // SAFETY: the test holds the root in JS throughout this read.
        unsafe { owner.as_ref() }.for_each_child_list(|list, _| {
            counts.0 += 1;
            counts.1 += usize::from(list.descriptor.get().is_some());
        });
        counts
    }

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
