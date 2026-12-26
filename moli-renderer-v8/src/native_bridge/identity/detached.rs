//! A census for controlled, single-document VM experiments. Absence of a known
//! owner is an upper bound, never authority to retire a native record.
use super::*;
use crate::document_runtime::EventTargetHandle;
use crate::dom::native::{CustomElementState, NodeData};
use std::collections::{BTreeSet, HashSet};

#[derive(Debug)]
pub(in crate::native_bridge) struct SnapshotAudit {
    start: usize,
    document: DomHandle,
    adopted: HashSet<DomHandle>,
    private_lists: HashSet<DomHandle>,
    lists: Vec<(v8::Weak<v8::Object>, Box<[DomHandle]>)>,
}

#[derive(Debug)]
pub(crate) struct DetachedTree {
    pub(crate) root: DomHandle,
    pub(crate) nodes: usize,
    pub(crate) string_bytes: usize,
    pub(crate) reasons: BTreeSet<&'static str>,
    pub(crate) chunks: BTreeSet<(usize, bool)>,
    pub(crate) unregistered: usize,
    pub(crate) isolated_wrappers: usize,
    world: Weak<RefCell<BridgeContextWrapperCache>>,
    ids: Vec<ReflectorId>,
}

impl DetachedTree {
    pub(crate) fn wrappers(&self) -> usize {
        self.ids.len()
    }
}

impl PageScriptHost {
    /// Only consider nodes allocated after diagnostics were enabled. The audit
    /// copies IDs without retaining the backing store or rooting the JS wrapper.
    pub(crate) fn begin_snapshot_audit(&mut self) {
        self.bridge.identity.audit = Some(SnapshotAudit {
            start: self.dom_host().dom().len(),
            document: self.dom_host().document_handle(),
            adopted: HashSet::new(),
            private_lists: HashSet::new(),
            lists: Vec::new(),
        });
    }

    pub(crate) fn observe_adoption(&mut self, nodes: impl Iterator<Item = DomHandle>) {
        if let Some(audit) = &mut self.bridge.identity.audit {
            audit.adopted.extend(nodes);
        }
    }

    // The private BigInt arrays have no enumerable liveness index. Treat even
    // historic exports as a reason to skip this group.
    pub(in crate::native_bridge) fn observe_private_list(&mut self, nodes: &[DomHandle]) {
        if let Some(audit) = &mut self.bridge.identity.audit {
            audit.private_lists.extend(nodes);
        }
    }

    pub(in crate::native_bridge) fn observe_static_snapshot(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        handles: &[DomHandle],
    ) {
        if let Some(audit) = &mut self.bridge.identity.audit
            && !handles.is_empty()
        {
            audit
                .lists
                .push((v8::Weak::new(scope, wrapper), handles.into()));
        }
    }

    pub(crate) fn detached_trees(&mut self) -> Vec<DetachedTree> {
        let mut owners = self.detached_root_sets();
        let audit = self
            .bridge
            .identity
            .audit
            .as_mut()
            .expect("start the audit before creating nodes");
        let start = audit.start;
        let document = audit.document;
        owners.push(("adopted", audit.adopted.clone()));
        owners.push(("private list", audit.private_lists.clone()));
        let mut snapshots = HashSet::new();
        audit.lists.retain(|(wrapper, handles)| {
            if wrapper.is_empty() {
                return false;
            }
            snapshots.extend(handles.iter().copied());
            true
        });
        owners.push(("snapshot", snapshots));
        let store = &self.bridge.identity;
        owners.push((
            "query descriptor",
            store
                .live_collections
                .descriptors
                .iter()
                .map(|d| d.root)
                .collect(),
        ));
        let related = store
            .reflector_handles
            .iter()
            .filter_map(|key| match key {
                BridgeHandle::ClassList(node, _)
                | BridgeHandle::Style(node)
                | BridgeHandle::Dataset(node)
                | BridgeHandle::ComputedStyle(node, _) => Some(*node),
                BridgeHandle::Node(_) | BridgeHandle::Window => None,
            })
            .collect();
        owners.push(("related object", related));

        let busy = self.detached_audit_busy();
        let isolated = store
            .isolated_world_wrapper_caches
            .iter()
            .flat_map(|caches| caches.values())
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        let cache = store.default_world_wrapper_cache.borrow();
        owners.push((
            "live query",
            cache
                .live_collection_wrappers
                .keys()
                .map(|d| d.root)
                .collect(),
        ));
        let dom = self.dom_host();
        let mut trees = Vec::new();
        for root in dom.dom().nodes().filter(|node| {
            node.id().index() >= start && !node.is_connected() && node.parent_node().is_none()
        }) {
            let mut tree = DetachedTree {
                root: root.id(),
                nodes: 0,
                string_bytes: 0,
                chunks: BTreeSet::new(),
                unregistered: 0,
                isolated_wrappers: 0,
                reasons: BTreeSet::new(),
                world: Rc::downgrade(&store.default_world_wrapper_cache),
                ids: Vec::new(),
            };
            if busy {
                tree.reasons.insert("pending work");
            }
            let mut pending = vec![tree.root];
            while let Some(id) = pending.pop() {
                let node = dom.node(id).expect("live subtree");
                tree.nodes += 1;
                tree.chunks.insert(dom.dom().node_chunk_for_test(id));
                if id.index() < start
                    || document != dom.document_handle()
                    || node.is_connected()
                    || node.owner_document() != Some(document)
                    || dom.shadow_root_handle(id).is_some()
                {
                    tree.reasons.insert("ownership");
                }
                match node.data() {
                    NodeData::Element(e) => {
                        tree.string_bytes += e.local_name().len()
                            + e.attributes()
                                .iter()
                                .map(|a| a.local_name().len() + a.value().len())
                                .sum::<usize>();
                        if e.namespace() != "http://www.w3.org/1999/xhtml"
                            || e.custom_element_state() != CustomElementState::Uncustomized
                            || e.attributes()
                                .iter()
                                .any(|a| a.local_name().starts_with("on"))
                            || !matches!(
                                e.local_name(),
                                "section" | "div" | "span" | "p" | "i" | "b"
                            )
                        {
                            tree.reasons.insert("special element");
                        }
                    }
                    NodeData::Text(t) => tree.string_bytes += t.data().len(),
                    NodeData::Comment(c) => tree.string_bytes += c.data().len(),
                    _ => {
                        tree.reasons.insert("special node");
                    }
                }
                if self.events.contains_target(EventTargetHandle::Node(id)) {
                    tree.reasons.insert("event target");
                }
                for (reason, ids) in &owners {
                    if ids.contains(&id) {
                        tree.reasons.insert(*reason);
                    }
                }
                if let Some(reflector) = store.existing_reflector_id(&BridgeHandle::Node(id)) {
                    tree.isolated_wrappers += isolated
                        .iter()
                        .filter(|world| world.borrow().wrappers.get(&reflector).is_some())
                        .count();
                    match cache.wrappers.get(&reflector) {
                        Some(entry) if entry.wrapper.is_strong() => tree.ids.push(reflector),
                        Some(_) => {
                            tree.reasons.insert("weak wrapper");
                        }
                        None => {
                            tree.reasons.insert("reflector only");
                        }
                    }
                } else {
                    tree.unregistered += 1;
                }
                pending.extend(dom.child_handles(id));
            }
            if !isolated.is_empty() {
                // A different world can also have noncanonical wrapper roots.
                tree.reasons.insert("isolated world");
            }
            trees.push(tree);
        }
        trees
    }
}

// These trials are deliberately synchronous. Nothing can touch the DOM
// between weakening and restoration, even if no collection took place.
use crate::util::RealmObjectHandle;

const GROUP: &str = "__moliDetachedTreeTest";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Retention {
    Strong,
    PrivateArray,
    Cppgc,
}

struct Members(Vec<v8::TracedReference<v8::Object>>);

// SAFETY: Immutable after construction. The only GC edges are the members,
// all of which are traced. No host, DOM or thread-local state is accessed.
unsafe impl v8::cppgc::GarbageCollected for Members {
    fn trace(&self, visitor: &mut v8::cppgc::Visitor) {
        for member in &self.0 {
            visitor.trace(member);
        }
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"DetachedTreeTest"
    }
}

fn carrier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mode: Retention,
    objects: &[v8::Local<'s, v8::Object>],
    template: &v8::ObjectTemplate,
) -> v8::Local<'s, v8::Value> {
    match mode {
        Retention::Strong => unreachable!(),
        Retention::PrivateArray => {
            let values: Vec<_> = objects.iter().copied().map(Into::into).collect();
            v8::Array::new_with_elements(scope, &values).into()
        }
        Retention::Cppgc => {
            let wrapper = template.new_instance(scope).unwrap();
            assert!(wrapper.is_api_wrapper());
            let edges = Members(
                objects
                    .iter()
                    .map(|&node| v8::TracedReference::new(scope, node))
                    .collect(),
            );
            // SAFETY: Only this fresh, private API object receives the test tag.
            // Its Local remains live until every private edge has been installed.
            unsafe {
                let handle =
                    v8::cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), edges);
                v8::Object::wrap::<2, Members>(scope, wrapper, &handle);
            }
            wrapper.into()
        }
    }
}

fn replace_root(
    cache: &RefCell<BridgeContextWrapperCache>,
    id: ReflectorId,
    wrapper: RealmObjectHandle,
) {
    let creation_realm = cache.borrow().wrappers.get(&id).unwrap().creation_realm;
    let previous = cache.borrow_mut().wrappers.insert(
        id,
        BridgeCachedWrapper {
            wrapper,
            creation_realm,
        },
    );
    drop(previous);
}

impl DetachedTree {
    pub(crate) fn prepare<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        mode: Retention,
        template: &v8::ObjectTemplate,
    ) {
        assert!(self.reasons.is_empty(), "{self:?}");
        assert!(!self.ids.is_empty());
        let context = scope.get_current_context();
        let cache = context_wrapper_cache(scope);
        assert!(self.world.ptr_eq(&Rc::downgrade(&cache)));
        let key = moli_v8_util::private_key(scope, GROUP).unwrap();
        let objects = self
            .ids
            .iter()
            .map(|id| {
                let object = {
                    let entries = cache.borrow();
                    let entry = entries.wrappers.get(id).unwrap();
                    assert!(entry.wrapper.is_strong());
                    entry.wrapper.to_local(scope).unwrap()
                };
                assert_eq!(object.get_creation_context(scope).unwrap(), context);
                assert_eq!(object.has_private(scope, key), Some(false));
                object
            })
            .collect::<Vec<_>>();
        if mode == Retention::Strong {
            return;
        }
        if objects.len() > 1 {
            let group = carrier(scope, mode, &objects, template);
            for (index, object) in objects.iter().enumerate() {
                if object.set_private(scope, key, group) != Some(true) {
                    for previous in &objects[..index] {
                        assert_eq!(previous.delete_private(scope, key), Some(true));
                    }
                    panic!("cannot attach group");
                }
            }
        }
        for (&id, object) in self.ids.iter().zip(objects) {
            replace_root(&cache, id, RealmObjectHandle::weak(scope, object));
        }
    }

    pub(crate) fn restore(&self, scope: &mut v8::PinScope<'_, '_>, mode: Retention) -> bool {
        let cache = context_wrapper_cache(scope);
        assert!(self.world.ptr_eq(&Rc::downgrade(&cache)));
        let survivors = self
            .ids
            .iter()
            .filter_map(|id| {
                let entries = cache.borrow();
                let entry = entries.wrappers.get(id).unwrap();
                assert_eq!(entry.wrapper.is_strong(), mode == Retention::Strong);
                entry.wrapper.to_local(scope)
            })
            .collect::<Vec<_>>();
        if survivors.is_empty() {
            assert_ne!(mode, Retention::Strong);
            for &id in &self.ids {
                let entry = cache.borrow_mut().wrappers.remove(id).unwrap();
                assert!(!entry.wrapper.is_strong());
            }
            return false;
        }
        assert_eq!(survivors.len(), self.ids.len(), "partially collected group");
        if mode != Retention::Strong {
            for (&id, &object) in self.ids.iter().zip(&survivors) {
                replace_root(
                    &cache,
                    id,
                    RealmObjectHandle::Strong(v8::Global::new(scope, object)),
                );
            }
            if survivors.len() > 1 {
                let key = moli_v8_util::private_key(scope, GROUP).unwrap();
                for object in survivors {
                    assert_eq!(object.delete_private(scope, key), Some(true));
                }
            }
        }
        true
    }
}
