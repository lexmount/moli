//! Native traversal borrows the tree. Only IDs may survive a mutation.
use super::oilpan::Link;
use super::{NativeDom, NativeNodeId as Id, Node};

/// Internal implementation of a borrowed reference on the renderer heap.
/// The owner guarantees a stable graph for the duration of the DOM borrow.
#[doc(hidden)]
pub trait TracedNode {
    fn id(&self) -> Id;
    fn value(&self) -> &Node;
    fn follow(&self, link: Link) -> Option<&dyn TracedNode>;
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

#[inline]
fn next_in_subtree<T: Copy>(
    mut current: T,
    root: Id,
    id: impl Fn(T) -> Id,
    follow: impl Fn(T, Link) -> Option<T>,
) -> Option<T> {
    if let Some(child) = follow(current, Link::First) {
        return Some(child);
    }
    while id(current) != root {
        if let Some(next) = follow(current, Link::Next) {
            return Some(next);
        }
        current = follow(current, Link::Parent)?;
    }
    None
}

impl NativeDom {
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

    pub(super) fn light_subtree_nodes(
        &self,
        root: Id,
        include_root: bool,
    ) -> impl Iterator<Item = &Node> {
        if let Some(live) = &self.nodes.live {
            let mut first = live.owner.resolve(root);
            if !include_root {
                first = first.and_then(|node| node.follow(Link::First));
            }
            return Walk::Heap(
                std::iter::successors(first, move |&node| {
                    next_in_subtree(node, root, TracedNode::id, |n, link| n.follow(link))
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
            next_in_subtree(node, root, Node::id, |n, link| local(n.link(link)?))
        }))
    }

    pub fn node_ref(&self, id: Id) -> Option<NodeRef<'_>> {
        match &self.nodes.live {
            Some(live) => Some(NodeRef(Location::Heap(live.owner.resolve(id)?))),
            None => Some(NodeRef(Location::Local(self, self.node(id)?))),
        }
    }

    pub(super) fn splice(&mut self, parent: Id, child: Id, change: Splice) {
        if let Some(live) = &mut self.nodes.live {
            let touched = live.owner.splice(parent, child, change);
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
        } else {
            change.apply(&mut LocalTree(self), parent, child);
        }
    }
}

/// Only for an already validated single-child edit. No script, callbacks,
/// allocation on the traced heap or observer delivery while editing links.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Splice {
    InsertBefore(Option<Id>),
    MoveBefore { from: Id, anchor: Option<Id> },
    Remove,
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

impl Splice {
    pub fn apply<W: TreeWriter>(self, tree: &mut W, parent: Id, child: Id) -> SpliceChanges {
        let parent = tree.resolve(parent);
        let child = tree.resolve(child);
        let (anchor, old) = match self {
            Self::Remove => {
                let ends = Self::unlink(tree, &parent, &child);
                tree.reparent(&child, None, None, None);
                return SpliceChanges { ends, old: None };
            }
            Self::MoveBefore { from, anchor } => {
                let from = tree.resolve(from);
                (anchor, Some(Self::unlink(tree, &from, &child)))
            }
            Self::InsertBefore(anchor) => (anchor, None),
        };
        // Resolve the insertion gap *after* joining the old neighbours.
        // In particular, the anchor may have been the child's next sibling.
        let next = anchor.map(|id| tree.resolve(id));
        let prev = match &next {
            Some(next) => tree.follow(next, Link::Previous),
            None => tree.follow(&parent, Link::Last),
        };
        tree.reparent(&child, Some(&parent), prev.as_ref(), next.as_ref());
        let ends = Self::connect(tree, &parent, prev.as_ref(), next.as_ref(), Some(&child));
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
        between: Option<&W::Handle>,
    ) -> [Id; 2] {
        let forward = between.or(next);
        let backward = between.or(prev);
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
