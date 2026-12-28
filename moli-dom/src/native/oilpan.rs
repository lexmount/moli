//! The live owner can replace value storage with a traced heap. No pointer to
//! that heap is carried into a cloned DOM or an individual cloned node.
use super::Element;
pub use super::access::{Splice, SpliceChanges, TracedNode, TreeWriter};
use super::{NATIVE_DOM_NODE_CHUNK_CAPACITY as PAGE, NativeNodeId as Id, Node, NodeRef};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum Link {
    Parent,
    First,
    Last,
    Previous,
    Next,
    Document,
}

pub const LINKS: [Link; 6] = [
    Link::Parent,
    Link::First,
    Link::Last,
    Link::Previous,
    Link::Next,
    Link::Document,
];

/// A synchronous, read-only preflight. Both borrows end before any link is
/// changed and cannot be returned or saved by the caller.
#[doc(hidden)]
pub type AppendCheck<'a> = dyn for<'dom> Fn(NodeRef<'dom>, NodeRef<'dom>) -> bool + 'a;

/// The renderer implements these operations against its thread-local owner.
/// Only scalar IDs and function pointers can escape into ordinary DOM values.
pub struct NodeHeap {
    pub lookup: fn(u64, Id) -> *mut Node,
    pub insert: fn(u64, Node),
    pub append_new: fn(u64, Id, Node) -> SpliceChanges,
    pub links: fn(u64, Id) -> [Option<Id>; 6],
    pub copy_page: fn(u64, usize, &mut dyn FnMut(Node)),
    pub inspect_elements: fn(u64, &mut dyn FnMut(Id, &Element)),
    pub has_page: fn(u64, usize) -> bool,
    pub read: fn(u64, Id, Link) -> Option<Id>,
    pub write: fn(u64, Id, Link, Option<Id>),
    pub changed_scope: fn(u64, Id),
    pub discard: fn(u64, Id),
    pub resolve: fn(u64, Id) -> Option<*const dyn TracedNode>,
    pub splice: fn(u64, Id, Id, Splice) -> SpliceChanges,
    pub try_append: fn(u64, Id, Id, &AppendCheck<'_>) -> Option<SpliceChanges>,
    pub edit: fn(u64, &mut dyn FnMut()),
}

#[derive(Clone, Copy)]
pub struct Owner {
    key: u64,
    api: &'static NodeHeap,
}

impl std::fmt::Debug for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Owner").field(&self.key).finish()
    }
}

impl Owner {
    /// # Safety
    /// The key must identify one owner on this thread for the entire lifetime
    /// of the live store. Lookup must return either null or the stable, pinned
    /// address of that ID's unique payload. It may be invalidated only with
    /// exclusive access to the store. Foreign threads must reject access.
    /// Resolve must protect the starting record for the whole DOM borrow.
    /// Strong edges keep the reachable records stable until the next edit.
    /// Append_new allocates a fresh, unlinked node, then performs a tail
    /// splice. No payload borrow or edge lock may span the allocation.
    /// Append_new, splice and try_append must not reenter the DOM or invoke script.
    /// The latter must run the check before changing any link, and may
    /// commit only if it returns true. Edit must execute
    /// its argument once, synchronously, without retaining any handles.
    pub unsafe fn new(key: u64, api: &'static NodeHeap) -> Self {
        Self { key, api }
    }

    pub(super) fn resolve(&self, id: Id) -> Option<&dyn TracedNode> {
        let ptr = (self.api.resolve)(self.key, id)?;
        // SAFETY: Only the live store calls this with a shared borrow of the
        // owner. The entire reachable path remains traced until it ends.
        Some(unsafe { &*ptr })
    }

    pub(super) fn splice(self, parent: Id, child: Id, change: Splice) -> SpliceChanges {
        (self.api.splice)(self.key, parent, child, change)
    }

    pub(super) fn try_append(
        self,
        parent: Id,
        child: Id,
        check: &AppendCheck<'_>,
    ) -> Option<SpliceChanges> {
        (self.api.try_append)(self.key, parent, child, check)
    }

    pub(super) fn get(&self, id: Id) -> *mut Node {
        (self.api.lookup)(self.key, id)
    }

    pub(super) fn insert(&self, node: Node) {
        (self.api.insert)(self.key, node);
    }

    pub(super) fn append_new(self, parent: Id, node: Node) -> SpliceChanges {
        (self.api.append_new)(self.key, parent, node)
    }

    pub(super) fn links(self, id: Id) -> [Option<Id>; 6] {
        (self.api.links)(self.key, id)
    }

    pub(super) fn inspect_elements(self, visit: &mut dyn FnMut(Id, &Element)) {
        (self.api.inspect_elements)(self.key, visit);
    }

    pub(super) fn has_page(self, page: usize) -> bool {
        (self.api.has_page)(self.key, page)
    }

    pub(super) fn read(self, id: Id, link: Link) -> Option<Id> {
        (self.api.read)(self.key, id, link)
    }

    pub(super) fn write(self, id: Id, link: Link, target: Option<Id>) {
        (self.api.write)(self.key, id, link, target);
    }

    pub(super) fn discard(self, id: Id) {
        (self.api.discard)(self.key, id);
    }

    pub(super) fn changed_scope(self, id: Id) {
        (self.api.changed_scope)(self.key, id);
    }
}

impl super::NativeDom {
    pub(super) fn edit_owner(&self) -> Option<Owner> {
        self.nodes.live.as_ref().map(|live| live.owner)
    }
}

// Internal only. Return owned effects, never a borrowed node or a GC handle.
pub(super) fn edit<R>(owner: Option<Owner>, operation: impl FnOnce() -> R) -> R {
    let Some(owner) = owner else {
        return operation();
    };
    let mut task = Some(operation);
    let mut result = None;
    (owner.api.edit)(owner.key, &mut || {
        result = Some(task.take().expect("one synchronous edit")());
    });
    result.expect("owner must execute the edit")
}

type Chunks = Arc<Vec<Option<Arc<Vec<Node>>>>>;

#[derive(Debug)]
pub(super) struct Live {
    pub(super) owner: Owner,
    // Lazily export value-only snapshots. A mutation invalidates just its
    // chunk. A snapshot retained across a mutation owns the old values.
    snapshot: parking_lot::Mutex<(Chunks, bool)>,
}

impl Live {
    pub(super) fn new(owner: Owner) -> Self {
        Self {
            owner,
            snapshot: Default::default(),
        }
    }

    pub(super) fn changed(&mut self, index: usize) {
        let (chunks, valid) = self.snapshot.get_mut();
        *valid = false;
        let page = index / PAGE;
        if chunks.get(page).is_some_and(Option::is_some) {
            Arc::make_mut(chunks)[page] = None;
        }
    }

    pub(super) fn snapshot(&self, len: usize) -> Chunks {
        let mut state = self.snapshot.lock();
        let (cached, valid) = &mut *state;
        if *valid {
            return cached.clone();
        }
        let pages = len.div_ceil(PAGE);
        if cached.len() < pages {
            Arc::make_mut(cached).resize_with(pages, || None);
        }
        for page in 0..pages {
            if cached[page].is_some() {
                continue;
            }
            let start = page * PAGE;
            let end = (start + PAGE).min(len);
            let mut values = Vec::new();
            (self.owner.api.copy_page)(self.owner.key, page, &mut |node| {
                if values.is_empty() {
                    values.reserve_exact(end - start);
                }
                while values.len() < node.id().index() - start {
                    values.push(Node::tombstone(Id::new(start + values.len())));
                }
                values.push(node);
            });
            if !values.is_empty() || end - start < PAGE {
                while values.len() < end - start {
                    values.push(Node::tombstone(Id::new(start + values.len())));
                }
                Arc::make_mut(cached)[page] = Some(Arc::new(values));
            }
        }
        *valid = true;
        cached.clone()
    }
}
