use std::{iter::FlatMap, slice, sync::Arc};

use super::{NativeNodeId, Node};

// Immutable snapshots share chunks. Stable IDs address chunks directly, while
// chunks with holes keep only their surviving nodes.
const CHUNK_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub(super) struct NativeNodeStorage {
    chunks: Arc<Vec<Option<Arc<NodeChunk>>>>,
    next_index: usize,
    len: usize,
}

#[derive(Debug, Clone, Default)]
struct NodeChunk {
    nodes: Vec<Node>,
    sparse: bool,
}

impl NodeChunk {
    fn position(&self, index: usize) -> Option<usize> {
        if self.sparse {
            self.nodes
                .binary_search_by_key(&index, |node| node.id().index())
                .ok()
        } else {
            let position = index % CHUNK_CAPACITY;
            (position < self.nodes.len()).then_some(position)
        }
    }
}

impl NativeNodeStorage {
    pub(super) fn from_node(node: Node) -> Self {
        Self {
            chunks: Arc::new(vec![Some(Arc::new(NodeChunk {
                nodes: vec![node],
                sparse: false,
            }))]),
            next_index: 1,
            len: 1,
        }
    }

    #[cfg(test)]
    pub(super) fn snapshot_ref_count(&self) -> usize {
        Arc::strong_count(&self.chunks)
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn next_index(&self) -> usize {
        self.next_index
    }

    pub(super) fn get(&self, index: usize) -> Option<&Node> {
        let chunk = self.chunks.get(index / CHUNK_CAPACITY)?.as_ref()?;
        chunk.nodes.get(chunk.position(index)?)
    }

    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut Node> {
        let chunks = Arc::make_mut(&mut self.chunks);
        let chunk = chunks.get_mut(index / CHUNK_CAPACITY)?.as_mut()?;
        let position = chunk.position(index)?;
        Arc::make_mut(chunk).nodes.get_mut(position)
    }

    pub(super) fn push(&mut self, node: Node) {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let chunks = Arc::make_mut(&mut self.chunks);
        let chunk_index = self.next_index / CHUNK_CAPACITY;
        let offset = self.next_index % CHUNK_CAPACITY;
        if offset == 0 {
            chunks.push(None);
        }
        let chunk = chunks[chunk_index].get_or_insert_with(|| {
            Arc::new(NodeChunk {
                sparse: offset != 0,
                ..NodeChunk::default()
            })
        });
        Arc::make_mut(chunk).nodes.push(node);
        self.next_index += 1;
        self.len += 1;
    }

    pub(super) fn remove_sorted(&mut self, handles: &[NativeNodeId]) {
        if handles.is_empty() {
            return;
        }
        let chunks = Arc::make_mut(&mut self.chunks);
        for handles in
            handles.chunk_by(|a, b| a.index() / CHUNK_CAPACITY == b.index() / CHUNK_CAPACITY)
        {
            let slot = &mut chunks[handles[0].index() / CHUNK_CAPACITY];
            let Some(chunk) = slot else { continue };
            if handles.len() == chunk.nodes.len() {
                debug_assert!(handles.iter().copied().eq(chunk.nodes.iter().map(Node::id)));
                self.len -= handles.len();
                *slot = None;
                continue;
            }

            let chunk = Arc::make_mut(chunk);
            let before = chunk.nodes.len();
            chunk.nodes.retain(|node| {
                handles
                    .binary_search_by_key(&node.id().index(), |handle| handle.index())
                    .is_err()
            });
            self.len -= before - chunk.nodes.len();
            chunk.sparse = true;
            if chunk.nodes.capacity() > chunk.nodes.len().saturating_mul(2) {
                chunk.nodes.shrink_to_fit();
            }
        }
    }

    pub(super) fn iter(&self) -> NativeDomNodes<'_> {
        NativeDomNodes {
            nodes: self.chunks.iter().flat_map(|chunk| {
                chunk
                    .as_ref()
                    .map_or_else(|| [].iter(), |chunk| chunk.nodes.iter())
            }),
            remaining: self.len,
        }
    }
}

type ChunkNodes<'a> = FlatMap<
    slice::Iter<'a, Option<Arc<NodeChunk>>>,
    slice::Iter<'a, Node>,
    fn(&'a Option<Arc<NodeChunk>>) -> slice::Iter<'a, Node>,
>;

#[derive(Clone)]
pub struct NativeDomNodes<'a> {
    nodes: ChunkNodes<'a>,
    remaining: usize,
}

impl<'a> NativeDomNodes<'a> {
    pub fn iter(&self) -> Self {
        self.clone()
    }
}

impl<'a> Iterator for NativeDomNodes<'a> {
    type Item = &'a Node;

    fn next(&mut self) -> Option<Self::Item> {
        let node = self.nodes.next()?;
        self.remaining -= 1;
        Some(node)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl DoubleEndedIterator for NativeDomNodes<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let node = self.nodes.next_back()?;
        self.remaining -= 1;
        Some(node)
    }
}

impl ExactSizeIterator for NativeDomNodes<'_> {}
impl std::iter::FusedIterator for NativeDomNodes<'_> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::NativeDom;

    fn test_url() -> url::Url {
        url::Url::parse("https://example.test/").unwrap()
    }

    #[test]
    fn reclaim_detached_node_chunks_keep_live_ids_and_snapshots() {
        let mut dom = NativeDom::new_html(test_url());
        let created: Vec<_> = (1..CHUNK_CAPACITY * 3)
            .map(|_| dom.create_element("span"))
            .collect();
        let snapshot = dom.clone();
        let kept = created[CHUNK_CAPACITY * 2 + 5];
        let dead: Vec<_> = created
            .iter()
            .copied()
            .filter(|&handle| handle != kept)
            .collect();
        dom.nodes.remove_sorted(&dead);

        assert_eq!(dom.len(), 2);
        assert!(dom.nodes.chunks[1].is_none());
        assert_eq!(dom.nodes.chunks[2].as_ref().unwrap().nodes.capacity(), 1);
        assert_eq!(
            dom.nodes().rev().map(Node::id).collect::<Vec<_>>(),
            [kept, dom.document_node_id()]
        );
        assert!(dom.node(dead[0]).is_none());
        assert!(snapshot.node(dead[0]).is_some());
        assert_eq!(snapshot.len(), CHUNK_CAPACITY * 3);
        assert!(dom.set_attribute(kept, "id", "retained"));
        assert_eq!(snapshot.get_attribute(kept, "id"), None);
        let fresh = dom.create_element("span");
        assert_eq!(fresh.index(), CHUNK_CAPACITY * 3);

        dom.nodes.remove_sorted(&[fresh]);
        assert_eq!(dom.create_element("div").index(), CHUNK_CAPACITY * 3 + 1);
        assert!(dom.node(fresh).is_none());
        assert_eq!(dom.nodes().len(), 3);
    }

    #[test]
    fn cloned_dom_detaches_only_the_mutated_node_chunk() {
        let mut dom = NativeDom::new_html(test_url());
        let mut handles = Vec::new();
        for index in 0..(CHUNK_CAPACITY * 2) {
            handles.push(dom.create_element(&format!("x-{index}")));
        }
        let snapshot = dom.clone();
        assert!(Arc::ptr_eq(&dom.nodes.chunks, &snapshot.nodes.chunks));

        let changed = handles[CHUNK_CAPACITY + 7];
        let changed_chunk = changed.index() / CHUNK_CAPACITY;
        assert!(dom.set_attribute(changed, "data-state", "changed"));

        assert!(!Arc::ptr_eq(&dom.nodes.chunks, &snapshot.nodes.chunks));
        for (index, (live, frozen)) in dom
            .nodes
            .chunks
            .iter()
            .zip(snapshot.nodes.chunks.iter())
            .enumerate()
        {
            assert_eq!(
                Arc::ptr_eq(live.as_ref().unwrap(), frozen.as_ref().unwrap()),
                index != changed_chunk,
                "only the chunk containing the changed node should detach"
            );
        }
        assert_eq!(
            dom.get_attribute(changed, "data-state").as_deref(),
            Some("changed")
        );
        assert_eq!(snapshot.get_attribute(changed, "data-state"), None);
    }
}
