//! Only canonical element wrappers in the default world may own a link.
//! Every object in a detached light tree can reach every other through DOM
//! navigation. A cycle among just the materialized wrappers represents this
//! relation even when a common ancestor has no JS representation.
use super::*;
use v8::cppgc;

// Tag 1 belongs to NativeValue. The reflector and Web IDL brand use separate
// internal fields. Only this module touches the cppgc slot on a Node wrapper.
const LINK_TAG: u16 = 2;

struct Link {
    next_id: ReflectorId,
    next: v8::TracedReference<v8::Object>,
}

// SAFETY: Each link is immutable from publication until GC. Tracing never
// accesses the owner, a JS context, or the mutable native DOM.
unsafe impl cppgc::GarbageCollected for Link {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        visitor.trace(&self.next);
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"DetachedElementLink"
    }
}

impl BridgeCachedWrapper {
    fn linked(&self) -> bool {
        self.lifetime() == WrapperLifetime::Linked
    }

    pub(in crate::native_bridge::identity) fn clear_link(&mut self, isolate: &mut v8::Isolate) {
        if let RealmObjectHandle::Strong(root, WrapperLifetime::Linked) = &self.wrapper {
            v8::scope!(let scope, isolate);
            let wrapper = v8::Local::new(scope, root);
            // SAFETY: Clear our own slot via V8's pointer write barrier. No
            // traced reference is mutated while a GC worker might read it.
            unsafe {
                v8::Object::wrap::<LINK_TAG, Link>(scope, wrapper, &cppgc::Member::empty());
            }
            self.set_lifetime(WrapperLifetime::Detachable);
        }
    }
}

impl BridgeContextWrapperCache {
    pub(super) fn publish_links(&mut self, isolate: &mut v8::Isolate, ids: &[ReflectorId]) {
        v8::scope!(let scope, isolate);
        let mut wrappers = Vec::with_capacity(ids.len());
        for &id in ids {
            let entry = self.wrappers.get(&id).expect("validated member");
            let RealmObjectHandle::Strong(root, _) = &entry.wrapper else {
                return;
            };
            let object = v8::Local::new(scope, root);
            if !object.is_api_wrapper() {
                return;
            }
            wrappers.push((id, object));
        }

        // Publish the complete cycle before dropping even the first root.
        for (i, &(_, object)) in wrappers.iter().enumerate() {
            let (next_id, next) = wrappers[(i + 1) % wrappers.len()];
            let link = Link {
                next_id,
                next: v8::TracedReference::new(scope, next),
            };
            // SAFETY: Each wrapper is an unlinked canonical API object in
            // this isolate. The pointer stays on the stack until installed.
            unsafe {
                let pointer = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), link);
                v8::Object::wrap::<LINK_TAG, Link>(scope, object, &pointer);
            }
        }
        for (id, object) in wrappers {
            self.wrappers.get_mut(&id).unwrap().wrapper =
                RealmObjectHandle::Traced(v8::Weak::new(scope, object), WrapperLifetime::Linked);
        }
    }

    pub(super) fn pin_group(&mut self, isolate: &mut v8::Isolate, start: ReflectorId) {
        let Some(entry) = self.wrappers.get_mut(&start) else {
            return;
        };
        if !entry.linked() {
            if entry.is_detachable() {
                entry.restore_root(isolate);
            }
            return;
        }

        // A receiver or argument pins one member. Recover all the other
        // roots via the old cycle before allowing any operation to split it.
        v8::scope!(let scope, isolate);
        let mut members = Vec::new();
        let mut id = start;
        loop {
            let entry = self.wrappers.get_mut(&id).expect("linked wrapper");
            entry.restore_root(scope);
            let RealmObjectHandle::Strong(root, WrapperLifetime::Linked) = &entry.wrapper else {
                // An empty weak handle can be observed while retiring a world.
                debug_assert!(members.is_empty());
                return;
            };
            let object = v8::Local::new(scope, root);
            members.push(id);
            // SAFETY: The Linked state is set only by publish_links on this
            // exact cached wrapper. The strong handle roots the immutable
            // link throughout this read. No managed borrow escapes.
            id = unsafe {
                v8::Object::unwrap::<LINK_TAG, Link>(scope, object)
                    .expect("linked wrapper has a cppgc edge")
                    .as_ref()
                    .next_id
            };
            if id == start {
                break;
            }
        }
        for member in members {
            self.wrappers.get_mut(&member).unwrap().clear_link(scope);
        }
    }
}
