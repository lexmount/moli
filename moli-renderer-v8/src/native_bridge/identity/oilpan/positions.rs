//! Range and traversal positions belong to the JS object. Keeping the
//! corresponding node IDs in a native index must not make them GC roots.
use super::*;

const POSITION_TAG: u16 = 9;

// Two Range containers and their child-before anchors. Traversals only
// use the first two slots for the root and current/reference node.
struct Positions(Mutex<[Member<HeapNode>; 4]>);

// SAFETY: All slots are traced under the same lock as the write barriers.
unsafe impl GarbageCollected for Positions {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        for edge in self.0.lock().iter() {
            visitor.trace(edge);
        }
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MoliDOMPositions"
    }
}

#[derive(Debug)]
pub(in crate::native_bridge) struct PositionOwner {
    pub(in crate::native_bridge) wrapper: v8::Weak<v8::Object>,
    links: Option<(Weak<RefCell<Arena>>, cppgc::WeakPersistent<Positions>)>,
}

impl BridgeIdentityStore {
    /// Called once on a new Range, NodeIterator or TreeWalker wrapper.
    pub(in crate::native_bridge) fn bind_positions(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        weak: v8::Weak<v8::Object>,
    ) -> PositionOwner {
        let links = self
            .oilpan
            .as_ref()
            .filter(|_| wrapper.is_api_wrapper())
            .map(|graph| {
                let value = Positions(Mutex::new(std::array::from_fn(|_| Member::empty())));
                // SAFETY: No script runs between allocation and publication.
                // The fresh API wrapper has no other cppgc binding.
                unsafe {
                    let ptr = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), value);
                    v8::Object::wrap::<POSITION_TAG, Positions>(scope, wrapper, &ptr);
                    (
                        Rc::downgrade(&graph.arena),
                        cppgc::WeakPersistent::new(&ptr),
                    )
                }
            });
        PositionOwner {
            wrapper: weak,
            links,
        }
    }
}

impl PositionOwner {
    pub(in crate::native_bridge) fn traced(&self) -> bool {
        self.links.is_some()
    }

    pub(in crate::native_bridge) fn update(&self, nodes: impl IntoIterator<Item = DomHandle>) {
        let Some((arena, links)) = &self.links else {
            return;
        };
        let (Some(arena), Some(links)) = (arena.upgrade(), links.get()) else {
            return;
        };
        // No safepoint or script entry while reading the weak handle.
        // Resolve the current positions before locking the traced slots.
        let arena = arena.borrow();
        let mut nodes = nodes.into_iter();
        let targets: [_; 4] = std::array::from_fn(|_| nodes.next().and_then(|id| arena.lookup(id)));
        debug_assert!(nodes.next().is_none());
        for (slot, target) in links.0.lock().iter_mut().zip(targets) {
            if let Some(node) = target {
                slot.set(&node);
            } else {
                slot.set(&std::ptr::null_mut());
            }
        }
    }
}
