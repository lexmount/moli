//! Native traversal borrows the tree. Only IDs may survive a mutation.
use super::oilpan::Link;
use super::{Element, NativeDom, NativeNodeId as Id, Node, NodeData, NodeFlags};

/// Internal implementation of a borrowed reference on the renderer heap.
/// The owner guarantees a stable graph for the duration of the DOM borrow.
#[doc(hidden)]
pub trait TracedNode: std::any::Any {
    fn id(&self) -> Id;
    fn existing_id(&self) -> Option<Id>;
    fn data(&self) -> &NodeData;
    fn flags(&self) -> &NodeFlags;
    fn value(&self) -> &Node;
    fn follow(&self, link: Link) -> Option<&dyn TracedNode>;
    /// Seek a matching element in preorder within the borrowed light tree.
    fn find_next_element(
        &self,
        root: &dyn TracedNode,
        matches: &mut dyn FnMut(&Element) -> bool,
    ) -> Option<&dyn TracedNode>;
}

#[derive(Clone, Copy)]
enum Location<'dom> {
    Local(&'dom NativeDom, &'dom Node),
    Heap(&'dom dyn TracedNode),
}

/// A read-only position in one DOM. Following an edge does not go back to the
/// ID index on the traced heap. This position cannot escape onto another
/// thread, overlap a mutable DOM borrow or enter a snapshot.
#[derive(Clone, Copy)]
pub struct NodeRef<'dom>(Location<'dom>);

impl<'dom> NodeRef<'dom> {
    /// Start a walk at a node already held by the renderer, e.g. the
    /// receiver of a DOM getter. The borrow ends before JS can run again.
    #[doc(hidden)]
    #[inline]
    pub fn from_traced(node: &'dom dyn TracedNode) -> Self {
        Self(Location::Heap(node))
    }

    /// Recover a renderer's own record while this position is borrowed.
    /// Never reinterpret the payload of a local DOM or another backend.
    #[doc(hidden)]
    #[inline]
    pub fn traced<T: TracedNode>(self) -> Option<&'dom T> {
        let Location::Heap(node) = self.0 else {
            return None;
        };
        (node as &dyn std::any::Any).downcast_ref()
    }

    /// Return a previously assigned ID, never requesting a new one.
    #[inline]
    pub fn existing_id(self) -> Option<Id> {
        match self.0 {
            Location::Local(_, node) => Some(node.id()),
            Location::Heap(node) => node.existing_id(),
        }
    }

    /// Read-only payload without exposing stable handle operations.
    #[inline]
    pub fn data(self) -> &'dom NodeData {
        match self.0 {
            Location::Local(_, node) => node.data(),
            Location::Heap(node) => node.data(),
        }
    }

    #[inline]
    pub fn flags(self) -> &'dom NodeFlags {
        match self.0 {
            Location::Local(_, node) => node.flags(),
            Location::Heap(node) => node.flags(),
        }
    }

    /// Compare the metadata a move would install without publishing
    /// stable handles for nodes that need no writes.
    pub(super) fn has_tree_state(self, owner: Option<Id>, connected: bool, in_tree: bool) -> bool {
        let flags = self.flags();
        flags.connected() == connected
            && flags.in_document_tree() == in_tree
            && match self.0 {
                Location::Local(_, node) => node.owner_document() == owner,
                Location::Heap(_) => self.owner_document().map(Self::id) == owner,
            }
    }

    #[inline]
    pub fn is_element(self) -> bool {
        self.data().as_element().is_some()
    }

    #[inline]
    pub fn is_text(self) -> bool {
        self.data().as_text().is_some()
    }

    #[inline]
    pub fn can_have_children(self) -> bool {
        self.data().can_have_children()
    }

    /// Request a Node with stable identity for legacy handle operations.
    #[inline]
    pub fn value(self) -> &'dom Node {
        match self.0 {
            Location::Local(_, node) => node,
            Location::Heap(node) => node.value(),
        }
    }

    #[inline]
    pub fn id(self) -> Id {
        match self.0 {
            Location::Local(_, node) => node.id(),
            Location::Heap(node) => node.id(),
        }
    }

    /// Identity for Stylo's opaque keys while this tree is borrowed. Assigning
    /// an ID leaves the node in place. Treat this as a token only: it cannot
    /// be dereferenced, kept across a mutation or used to distinguish shared
    /// pages belonging to different DOM snapshots.
    #[doc(hidden)]
    #[inline]
    pub fn opaque_identity(self) -> std::ptr::NonNull<()> {
        match self.0 {
            Location::Local(_, node) => std::ptr::NonNull::from(node).cast(),
            Location::Heap(node) => std::ptr::NonNull::from(node).cast(),
        }
    }

    /// Compare two positions while both borrows keep their trees stable.
    /// Distinct local snapshots can still share individual COW pages.
    #[inline]
    pub fn same_node(self, other: NodeRef<'_>) -> bool {
        match (self.0, other.0) {
            (Location::Local(a, left), Location::Local(b, right)) => {
                std::ptr::eq(a, b) && std::ptr::eq(left, right)
            }
            (Location::Heap(left), Location::Heap(right)) => std::ptr::addr_eq(left, right),
            _ => false,
        }
    }

    #[inline]
    fn follow(self, link: Link) -> Option<Self> {
        match self.0 {
            Location::Local(dom, node) => {
                Some(Self(Location::Local(dom, dom.node(node.link(link)?)?)))
            }
            Location::Heap(node) => Some(Self(Location::Heap(node.follow(link)?))),
        }
    }

    #[inline]
    pub fn parent(self) -> Option<Self> {
        self.follow(Link::Parent)
    }
    #[inline]
    pub fn owner_document(self) -> Option<Self> {
        self.follow(Link::Document)
    }
    #[inline]
    pub fn node_document(self) -> Option<Self> {
        if self.data().as_document().is_some() {
            Some(self)
        } else {
            self.owner_document()
        }
    }
    #[inline]
    pub fn first_child(self) -> Option<Self> {
        self.follow(Link::First)
    }
    #[inline]
    pub fn last_child(self) -> Option<Self> {
        self.follow(Link::Last)
    }
    #[inline]
    pub fn previous_sibling(self) -> Option<Self> {
        self.follow(Link::Previous)
    }
    #[inline]
    pub fn next_sibling(self) -> Option<Self> {
        self.follow(Link::Next)
    }

    #[inline]
    pub fn children(self) -> impl Iterator<Item = Self> {
        std::iter::successors(self.first_child(), |node| node.next_sibling())
    }

    #[inline]
    pub fn element_children(self) -> impl Iterator<Item = Self> {
        self.children().filter(|node| node.is_element())
    }

    #[inline]
    fn find_element(mut cursor: Option<Self>, step: Link) -> Option<Self> {
        while let Some(node) = cursor {
            if node.is_element() {
                return Some(node);
            }
            cursor = node.follow(step);
        }
        None
    }

    #[inline]
    pub fn first_element_child(self) -> Option<Self> {
        Self::find_element(self.first_child(), Link::Next)
    }

    #[inline]
    pub fn last_element_child(self) -> Option<Self> {
        Self::find_element(self.last_child(), Link::Previous)
    }

    #[inline]
    pub fn next_element_sibling(self) -> Option<Self> {
        Self::find_element(self.next_sibling(), Link::Next)
    }

    #[inline]
    pub fn previous_element_sibling(self) -> Option<Self> {
        Self::find_element(self.previous_sibling(), Link::Previous)
    }

    /// Match descendant elements in preorder. On the renderer heap, stay in
    /// the backend between matches so skipping a node needs no erased
    /// cursor or virtual call for each edge. Stop as soon as requested.
    pub fn matching_elements(
        self,
        mut matches: impl FnMut(&Element) -> bool + 'dom,
    ) -> impl Iterator<Item = Self> + 'dom {
        if let Location::Heap(root) = self.0 {
            let mut cursor = Some(root);
            return Walk::Heap(std::iter::from_fn(move || {
                cursor = cursor?.find_next_element(root, &mut matches);
                cursor.map(Self::from_traced)
            }));
        }
        Walk::Local(
            self.descendants()
                .filter(move |node| node.data().as_element().is_some_and(&mut matches)),
        )
    }

    /// Preorder traversal bounded by this node's light tree. The cursor
    /// keeps the actual node across steps, including on the way back up.
    pub fn descendants(self) -> impl Iterator<Item = Self> {
        std::iter::successors(self.first_child(), move |&node| {
            next_in_subtree(node, |n| n.same_node(self), Self::follow)
        })
    }
}

// Choose the representation at the start of a walk. Local sibling
// iterators carry just an ID. A live walk resolves its root only once.
enum Walk<L, H> {
    Local(L),
    Heap(H),
}

impl<T, L: Iterator<Item = T>, H: Iterator<Item = T>> Iterator for Walk<L, H> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<T> {
        match self {
            Self::Local(inner) => inner.next(),
            Self::Heap(inner) => inner.next(),
        }
    }
}

/// Advance along light-tree edges, never following the root's sibling.
#[doc(hidden)]
#[inline]
pub fn next_in_subtree<T: Copy>(
    mut current: T,
    at_root: impl Fn(T) -> bool,
    follow: impl Fn(T, Link) -> Option<T>,
) -> Option<T> {
    if let Some(child) = follow(current, Link::First) {
        return Some(child);
    }
    while !at_root(current) {
        if let Some(next) = follow(current, Link::Next) {
            return Some(next);
        }
        current = follow(current, Link::Parent)?;
    }
    None
}

impl NativeDom {
    /// Account for the splice even when the payload has no ID yet.
    pub(super) fn record_fragment_append(&mut self, root: Id, first: usize) {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        debug_assert!(root.index() < first && first <= self.nodes.len());
        self.nodes.write_revision = self.nodes.write_revision.wrapping_add(3);
        self.nodes
            .live
            .as_mut()
            .expect("live fragment owner")
            .changed_fragment(root, first);
    }

    /// Roots inserted from a fragment are consecutive siblings both before
    /// and after the splice. Keep the caller's exact list authoritative for
    /// independent or nonconsecutive roots.
    pub fn root_refs<'a>(&'a self, roots: &'a [Id]) -> impl Iterator<Item = NodeRef<'a>> {
        let mut previous = None;
        roots.iter().filter_map(move |&id| {
            previous = previous
                .and_then(NodeRef::next_sibling)
                .filter(|node| node.existing_id() == Some(id))
                .or_else(|| self.node_ref(id));
            previous
        })
    }

    #[inline]
    pub(super) fn children_in_order(
        &self,
        parent: Id,
        start: Link,
        step: Link,
    ) -> impl Iterator<Item = Id> + '_ {
        if let Some(live) = &self.nodes.live {
            let first = live
                .owner
                .resolve(parent)
                .and_then(|node| node.follow(start));
            return Walk::Heap(
                std::iter::successors(first, move |node| node.follow(step)).map(TracedNode::id),
            );
        }
        let first = self
            .nodes
            .get_local(parent.index())
            .and_then(|node| node.link(start));
        Walk::Local(std::iter::successors(first, move |id| {
            self.nodes.get_local(id.index())?.link(step)
        }))
    }

    pub(super) fn light_subtree_refs(
        &self,
        root: Id,
        include_root: bool,
    ) -> impl Iterator<Item = NodeRef<'_>> {
        self.node_ref(root).into_iter().flat_map(move |root| {
            include_root
                .then_some(root)
                .into_iter()
                .chain(root.descendants())
        })
    }

    pub(super) fn light_subtree_nodes(
        &self,
        root: Id,
        include_root: bool,
    ) -> impl Iterator<Item = &Node> {
        if let Some(live) = &self.nodes.live {
            let boundary = live.owner.resolve(root);
            let first = if include_root {
                boundary
            } else {
                boundary.and_then(|node| node.follow(Link::First))
            };
            return Walk::Heap(
                std::iter::successors(first, move |&node| {
                    let root = boundary?;
                    next_in_subtree(
                        node,
                        |n| std::ptr::addr_eq(n, root),
                        |n, link| n.follow(link),
                    )
                })
                .map(TracedNode::value),
            );
        }
        let local = |id: Id| self.nodes.get_local(id.index());
        let mut first = local(root);
        if !include_root {
            first = first.and_then(Node::first_child).and_then(local);
        }
        Walk::Local(std::iter::successors(first, move |&node| {
            next_in_subtree(node, |n| n.id() == root, |n, link| local(n.link(link)?))
        }))
    }

    pub fn node_ref(&self, id: Id) -> Option<NodeRef<'_>> {
        match &self.nodes.live {
            Some(live) => Some(NodeRef(Location::Heap(live.owner.resolve(id)?))),
            None => Some(NodeRef(Location::Local(self, self.node(id)?))),
        }
    }

    /// Move the complete, validated child chain out of a detached fragment.
    /// The preflight IDs are only needed for invalidating exported pages.
    pub(super) fn splice_fragment(
        &mut self,
        parent: Id,
        fragment: Id,
        roots: &[Id],
        anchor: Option<Id>,
    ) {
        debug_assert!(!roots.is_empty());
        self.splice(parent, fragment, Splice::FragmentBefore(anchor));
        self.record_changed_roots(roots);
    }

    /// The caller validated the entire chain in order. The first child is
    /// the splice endpoint. Every other child also loses its three links.
    pub(super) fn unlink_all_children(&mut self, parent: Id, roots: &[Id]) {
        let (&first, remaining) = roots.split_first().expect("nonempty child chain");
        self.splice(parent, first, Splice::RemoveAll { remaining });
        self.record_changed_roots(remaining);
    }

    fn record_changed_roots(&mut self, roots: &[Id]) {
        if let Some(live) = &mut self.nodes.live {
            self.nodes.write_revision = self.nodes.write_revision.wrapping_add(roots.len() as u64);
            for id in roots {
                live.changed(id.index());
            }
        }
    }

    pub(super) fn splice(&mut self, parent: Id, child: Id, change: Splice<'_>) {
        if let Some(owner) = self.edit_owner() {
            self.record_live_splice(child, owner.splice(parent, child, change));
        } else {
            change.apply(&mut LocalTree(self), parent, child);
        }
    }

    pub(super) fn record_live_splice(&mut self, child: Id, touched: SpliceChanges) {
        let live = self.nodes.live.as_mut().expect("live splice owner");
        // One write to the child and two per pair of adjacent ends,
        // including both old and new ends for a move.
        let writes = if touched.old.is_some() { 5 } else { 3 };
        self.nodes.write_revision = self.nodes.write_revision.wrapping_add(writes);
        live.changed(child.index());
        for id in touched
            .ends
            .into_iter()
            .chain(touched.old.into_iter().flatten())
        {
            live.changed(id.index());
        }
    }
}

/// Only for an already validated edit. No script, callbacks,
/// allocation on the traced heap or observer delivery while editing links.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Splice<'a> {
    InsertBefore(Option<Id>),
    FragmentBefore(Option<Id>),
    MoveBefore { from: Id, anchor: Option<Id> },
    Remove,
    RemoveAll { remaining: &'a [Id] },
}

#[doc(hidden)]
pub struct SpliceChanges {
    ends: [Id; 2],
    old: Option<[Id; 2]>,
}

/// The same splice algorithm works on COW IDs and stack-local GC handles.
/// A COW write may relocate a chunk, so local handles always remain IDs.
#[doc(hidden)]
pub trait TreeWriter {
    type Handle;
    fn resolve(&mut self, id: Id) -> Self::Handle;
    fn follow(&self, from: &Self::Handle, link: Link) -> Option<Self::Handle>;
    fn set(&mut self, from: &Self::Handle, link: Link, to: Option<&Self::Handle>) -> Id;
    fn reparent(
        &mut self,
        child: &Self::Handle,
        parent: Option<&Self::Handle>,
        prev: Option<&Self::Handle>,
        next: Option<&Self::Handle>,
    );
}

impl Splice<'_> {
    pub fn apply<W: TreeWriter>(self, tree: &mut W, parent: Id, child: Id) -> SpliceChanges {
        let parent = tree.resolve(parent);
        let child = tree.resolve(child);
        self.apply_resolved(tree, parent, child)
    }

    pub fn apply_resolved<W: TreeWriter>(
        self,
        tree: &mut W,
        parent: W::Handle,
        child: W::Handle,
    ) -> SpliceChanges {
        let (anchor, old) = match self {
            Self::Remove => {
                let ends = Self::unlink(tree, &parent, &child);
                tree.reparent(&child, None, None, None);
                return SpliceChanges { ends, old: None };
            }
            Self::RemoveAll { .. } => {
                // No sibling survives, so there are no gaps to reconnect.
                let mut cursor = Some(child);
                while let Some(root) = cursor {
                    cursor = tree.follow(&root, Link::Next);
                    tree.reparent(&root, None, None, None);
                }
                let ends = Self::connect(tree, &parent, None, None, None);
                return SpliceChanges { ends, old: None };
            }
            Self::MoveBefore { from, anchor } => {
                let from = tree.resolve(from);
                (anchor, Some(Self::unlink(tree, &from, &child)))
            }
            Self::InsertBefore(anchor) | Self::FragmentBefore(anchor) => (anchor, None),
        };
        // Resolve the insertion gap *after* joining the old neighbours.
        // In particular, the anchor may have been the child's next sibling.
        let next = anchor.map(|id| tree.resolve(id));
        let prev = match &next {
            Some(next) => tree.follow(next, Link::Previous),
            None => tree.follow(&parent, Link::Last),
        };
        let ends = if matches!(self, Self::FragmentBefore(_)) {
            // Resolve the fragment's ends once. Leave interior sibling links
            // intact, including during the walk, to avoid redundant barriers.
            let first = tree.follow(&child, Link::First).expect("nonempty fragment");
            let last = tree.follow(&child, Link::Last).expect("nonempty fragment");
            tree.set(&first, Link::Parent, Some(&parent));
            let mut cursor = tree.follow(&first, Link::Next);
            while let Some(root) = cursor {
                tree.set(&root, Link::Parent, Some(&parent));
                cursor = tree.follow(&root, Link::Next);
            }
            tree.set(&child, Link::First, None);
            tree.set(&child, Link::Last, None);
            if prev.is_some() {
                tree.set(&first, Link::Previous, prev.as_ref());
            }
            if next.is_some() {
                tree.set(&last, Link::Next, next.as_ref());
            }
            Self::connect(
                tree,
                &parent,
                prev.as_ref(),
                next.as_ref(),
                Some((&first, &last)),
            )
        } else {
            tree.reparent(&child, Some(&parent), prev.as_ref(), next.as_ref());
            Self::connect(
                tree,
                &parent,
                prev.as_ref(),
                next.as_ref(),
                Some((&child, &child)),
            )
        };
        SpliceChanges { ends, old }
    }

    fn unlink<W: TreeWriter>(tree: &mut W, parent: &W::Handle, child: &W::Handle) -> [Id; 2] {
        let prev = tree.follow(child, Link::Previous);
        let next = tree.follow(child, Link::Next);
        Self::connect(tree, parent, prev.as_ref(), next.as_ref(), None)
    }

    fn connect<W: TreeWriter>(
        tree: &mut W,
        parent: &W::Handle,
        prev: Option<&W::Handle>,
        next: Option<&W::Handle>,
        between: Option<(&W::Handle, &W::Handle)>,
    ) -> [Id; 2] {
        let (forward, backward) = match between {
            Some((first, last)) => (Some(first), Some(last)),
            None => (next, prev),
        };
        let left = match prev {
            Some(prev) => tree.set(prev, Link::Next, forward),
            None => tree.set(parent, Link::First, forward),
        };
        let right = match next {
            Some(next) => tree.set(next, Link::Previous, backward),
            None => tree.set(parent, Link::Last, backward),
        };
        [left, right]
    }
}

struct LocalTree<'a>(&'a mut NativeDom);

impl TreeWriter for LocalTree<'_> {
    type Handle = Id;
    fn resolve(&mut self, id: Id) -> Id {
        id
    }
    fn follow(&self, from: &Id, link: Link) -> Option<Id> {
        self.0.node(*from)?.link(link)
    }
    fn set(&mut self, from: &Id, link: Link, to: Option<&Id>) -> Id {
        self.0
            .node_mut(*from)
            .expect("validated splice endpoint")
            .set_link(link, to.copied());
        *from
    }
    fn reparent(&mut self, child: &Id, parent: Option<&Id>, prev: Option<&Id>, next: Option<&Id>) {
        let node = self.0.node_mut(*child).expect("validated child");
        if let Some(parent) = parent {
            node.adopt_into(*parent, prev.copied(), next.copied());
        } else {
            node.clear_tree_links();
        }
    }
}
