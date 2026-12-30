//! A static NodeList keeps the original nodes alive, independent of their
//! current tree. Handle-backed lists also store IDs for native reads.
//! Only the wrapper's traced edges determine node liveness.
use super::*;

mod query;

const SINGLETON_TAG: u16 = 5;
const SNAPSHOT_TAG: u16 = 6;
const BLOCK_SIZE: usize = 32;

// Members must live inside the managed heap. Fixed blocks avoid off-heap
// Vec storage and one allocation per element of a large query result.
struct SnapshotBlock(Mutex<SnapshotEdges>);

struct SnapshotEdges {
    nodes: [Member<HeapNode>; BLOCK_SIZE],
    previous: Member<SnapshotBlock>,
}

// SAFETY: All outgoing edges, including the link between blocks, are
// traced. They are filled through barriered writes before JS publication.
unsafe impl GarbageCollected for SnapshotBlock {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        let edges = self.0.lock();
        for node in &edges.nodes {
            visitor.trace(node);
        }
        visitor.trace(&edges.previous);
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliStaticNodeList"
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge) fn bind_static_list(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        nodes: &[DomHandle],
        main_realm: bool,
    ) -> bool {
        let Some(graph) = &self.oilpan else {
            return false;
        };
        if !wrapper.is_api_wrapper() {
            return false;
        }
        let context = scope.get_current_context();
        let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() else {
            return false;
        };
        let active_main = main_realm
            && Rc::ptr_eq(&cache, &self.default_world_wrapper_cache)
            && !crate::util::page_context_is_detached_document(context);
        // A snapshot only has outgoing edges. It cannot retain a realm
        // through an unrelated live node, even in an isolated world.
        if !active_main && !self.is_active_secondary_cache(context, &cache) {
            return false;
        }
        // Pin every disconnected member before the first managed allocation.
        // A query can span multiple, independently detached components.
        {
            let mut arena = graph.arena.borrow_mut();
            for &id in nodes {
                arena.pin(id);
            }
        }
        if let &[id] = nodes {
            let Some(node) = graph.arena.borrow().lookup(id) else {
                return false;
            };
            // SAFETY: This new list has no previous cppgc binding.
            // The Local now holds the node directly, with no extra object.
            unsafe { v8::Object::wrap::<SINGLETON_TAG, HeapNode>(scope, wrapper, &node) }
            return true;
        }

        let mut head = None;
        for chunk in nodes.chunks(BLOCK_SIZE) {
            let value = SnapshotBlock(Mutex::new(SnapshotEdges {
                nodes: std::array::from_fn(|_| Member::empty()),
                previous: Member::empty(),
            }));
            // SAFETY: Both the current and preceding block pointers remain
            // on the owner stack until the new edge is installed. No arena
            // borrow crosses the allocation or JS entry.
            let block =
                unsafe { cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), value) };
            let mut record = unsafe { block.as_ref() }.0.lock();
            if let Some(previous) = head {
                record.previous.set(&previous);
            }
            let arena = graph.arena.borrow();
            for (slot, &id) in record.nodes.iter_mut().zip(chunk) {
                let Some(node) = arena.lookup(id) else {
                    return false;
                };
                slot.set(&node);
            }
            drop(record);
            head = Some(block);
        }
        if let Some(head) = head {
            // SAFETY: Publish the completed immutable chain under its own
            // tag. No registry keeps these blocks or their members alive.
            unsafe { v8::Object::wrap::<SNAPSHOT_TAG, SnapshotBlock>(scope, wrapper, &head) }
        }
        true
    }
}
