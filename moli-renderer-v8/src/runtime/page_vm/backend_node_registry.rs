use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
    sync::{Arc, Weak},
};

use crate::document_runtime::DomHandle;
use crate::frame_owner_model::DocumentId;
use moli_page_types::DocumentNodeInspectorIdentity;
use parking_lot::Mutex;

// Backend ids also identify BiDi shared nodes. New Page registries must not
// reuse ids exported by a previous Page or another browsing context.
static NEXT_BACKEND_NODE_ID: AtomicU32 =
    AtomicU32::new(moli_page_types::RENDERER_BACKEND_NODE_ID_START);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RendererBackendNodeKey {
    pub(crate) document_id: DocumentId,
    pub(crate) handle: DomHandle,
    pub(crate) inspector_identity: Option<DocumentNodeInspectorIdentity>,
}

#[derive(Clone, Copy, Debug)]
struct RendererBackendNodeRecord {
    key: RendererBackendNodeKey,
    detached_document: Option<(DomHandle, DomHandle)>,
}

/// The registry keeps one copy. Each in-flight activation holds another
/// until it is discarded or delivered. A subscriber supplies a weak token
/// so closing the session releases every unanswered chooser at once.
#[derive(Debug, Clone, Default)]
pub(crate) struct FileChooserLease(Arc<Mutex<Vec<Weak<()>>>>);

impl PartialEq for FileChooserLease {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FileChooserLease {}

impl FileChooserLease {
    pub(crate) fn delivered_to(&self, subscription: &Arc<()>) {
        let subscription = Arc::downgrade(subscription);
        let mut subscriptions = self.0.lock();
        subscriptions.retain(|owner| owner.strong_count() != 0);
        if !subscriptions
            .iter()
            .any(|owner| owner.ptr_eq(&subscription))
        {
            subscriptions.push(subscription);
        }
    }

    fn is_pending(&self) -> bool {
        Arc::strong_count(&self.0) > 1
            || self.0.lock().iter().any(|owner| owner.strong_count() != 0)
    }
}

#[derive(Default)]
pub(crate) struct RendererBackendNodeRegistry {
    node_ids: HashMap<RendererBackendNodeKey, u32>,
    nodes: HashMap<u32, RendererBackendNodeRecord>,
    // An emitted file chooser can outlive the document generation that
    // produced it. Ordinary inspector IDs are lookups, never owners.
    pending_file_choosers: HashMap<u32, (DomHandle, FileChooserLease)>,
    objects: HashMap<u32, (DocumentId, v8::Weak<v8::Object>)>,
}

pub(crate) type SharedRendererBackendNodeRegistry = Rc<RefCell<RendererBackendNodeRegistry>>;

pub(crate) fn new_shared_renderer_backend_node_registry() -> SharedRendererBackendNodeRegistry {
    Rc::new(RefCell::new(RendererBackendNodeRegistry::default()))
}

fn next_backend_node_id() -> u32 {
    NEXT_BACKEND_NODE_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("renderer backend node id namespace exhausted")
}

/// Attr has no DOM arena handle. Store the backend identity on the shared
/// Attr state so it survives changes of wrapper world without rooting it.
pub(crate) fn backend_node_id_for_object<'s>(
    registry: &SharedRendererBackendNodeRegistry,
    scope: &mut v8::PinScope<'s, '_>,
    document: DocumentId,
    state: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    let key = moli_v8_util::private_key(scope, "__moliInspectorObjectNodeId")?;
    if let Some(id) = state
        .get_private(scope, key)
        .and_then(|value| value.uint32_value(scope))
        && registry
            .borrow()
            .objects
            .get(&id)
            .is_some_and(|entry| entry.0 == document)
    {
        return Some(id);
    }
    let id = next_backend_node_id();
    let value = v8::Integer::new_from_unsigned(scope, id);
    (state.set_private(scope, key, value.into()) == Some(true)).then_some(())?;
    let owner = Rc::downgrade(registry);
    let reference = v8::Weak::with_finalizer(
        scope,
        state,
        Box::new(move |_| {
            if let Some(owner) = owner.upgrade() {
                owner.borrow_mut().objects.remove(&id);
            }
        }),
    );
    registry
        .borrow_mut()
        .objects
        .insert(id, (document, reference));
    Some(id)
}

impl RendererBackendNodeRegistry {
    pub(crate) fn extend_detached_node_roots(
        &mut self,
        roots: &mut std::collections::HashSet<DomHandle>,
    ) {
        self.pending_file_choosers.retain(|_, (node, lease)| {
            if !lease.is_pending() {
                return false;
            }
            roots.insert(*node);
            true
        });
    }

    /// Pseudo-elements and generated shadow nodes share their host's
    /// lifetime. Remove both directions of every alias after weak clearing.
    pub(crate) fn retire_nodes(&mut self, dead: &moli_dom::native::oilpan::RetiredNodes) {
        if self.node_ids.is_empty() {
            return;
        }
        self.node_ids.retain(|key, id| {
            if !dead.contains(key.handle) {
                return true;
            }
            self.nodes.remove(id);
            self.pending_file_choosers.remove(id);
            false
        });
        if self.node_ids.capacity() > 1024 && self.node_ids.len() < self.node_ids.capacity() / 4 {
            self.node_ids.shrink_to_fit();
            self.nodes.shrink_to_fit();
        }
    }

    pub(crate) fn id_for_node(&mut self, document_id: DocumentId, handle: DomHandle) -> u32 {
        let key = RendererBackendNodeKey {
            document_id,
            handle,
            inspector_identity: None,
        };
        self.id_for_key(key)
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn id_for_inspector_node(
        &mut self,
        document_id: DocumentId,
        host: DomHandle,
        inspector_identity: DocumentNodeInspectorIdentity,
    ) -> u32 {
        self.id_for_key(RendererBackendNodeKey {
            document_id,
            handle: host,
            inspector_identity: Some(inspector_identity),
        })
    }

    pub(super) fn existing_id_for_key(&self, key: RendererBackendNodeKey) -> Option<u32> {
        self.node_ids.get(&key).copied()
    }

    fn id_for_key(&mut self, key: RendererBackendNodeKey) -> u32 {
        if let Some(backend_node_id) = self.existing_id_for_key(key) {
            return backend_node_id;
        }

        let backend_node_id = next_backend_node_id();
        self.node_ids.insert(key, backend_node_id);
        self.nodes.insert(
            backend_node_id,
            RendererBackendNodeRecord {
                key,
                detached_document: None,
            },
        );
        backend_node_id
    }

    pub(crate) fn key_for_id(&self, backend_node_id: u32) -> Option<RendererBackendNodeKey> {
        Some(self.nodes.get(&backend_node_id)?.key)
    }

    pub(crate) fn id_for_detached_document_node(
        &mut self,
        document_id: DocumentId,
        handle: DomHandle,
        detached_document: DomHandle,
        creator_document: DomHandle,
    ) -> u32 {
        let id = self.id_for_node(document_id, handle);
        self.nodes
            .get_mut(&id)
            .expect("assigned backend ID")
            .detached_document = Some((detached_document, creator_document));
        id
    }

    pub(crate) fn detached_document_for_id(&self, id: u32) -> Option<(DomHandle, DomHandle)> {
        self.nodes.get(&id)?.detached_document
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn object_for_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        backend_node_id: u32,
    ) -> Option<(DocumentId, v8::Local<'s, v8::Object>)> {
        let (document, reference) = self.objects.get(&backend_node_id)?;
        Some((*document, reference.to_local(scope)?))
    }

    /// Keeps an event-exposed node id resolvable after its Document detaches
    /// the node without destroying the underlying DOM object.
    ///
    /// Blink freezes the input node's DOMNodeId synchronously when
    /// `Page.fileChooserOpened` is emitted. If the same script then calls
    /// `document.open()`, the event id still resolves to that detached input.
    /// This exception is per chooser. Ordinary ids keep the stricter
    /// Document-generation validation used elsewhere in Lightmount.
    pub(crate) fn retain_detached_resolution(
        &mut self,
        backend_node_id: u32,
    ) -> Option<FileChooserLease> {
        let handle = self.nodes.get(&backend_node_id)?.key.handle;
        let (_, lease) = self
            .pending_file_choosers
            .entry(backend_node_id)
            .or_insert_with(|| (handle, FileChooserLease::default()));
        Some(lease.clone())
    }

    pub(crate) fn resolves_while_detached(&self, backend_node_id: u32) -> bool {
        self.pending_file_choosers
            .get(&backend_node_id)
            .is_some_and(|(_, lease)| lease.is_pending())
    }

    pub(crate) fn finish_file_chooser(&mut self, handle: DomHandle) {
        self.pending_file_choosers
            .retain(|_, (node, _)| *node != handle);
    }

    pub(crate) fn remove_stale_id(&mut self, backend_node_id: u32, key: RendererBackendNodeKey) {
        self.nodes.remove(&backend_node_id);
        self.pending_file_choosers.remove(&backend_node_id);
        if self.node_ids.get(&key).copied() == Some(backend_node_id) {
            self.node_ids.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document_id(value: u64) -> DocumentId {
        DocumentId(value)
    }

    fn dom_handle(value: usize) -> DomHandle {
        DomHandle::new(value)
    }

    #[test]
    fn production_registries_never_reuse_ids_across_documents() {
        // Independent registries must not reuse exported ids when a new
        // Document uses the same local DOM handle.
        let first = new_shared_renderer_backend_node_registry();
        let second = new_shared_renderer_backend_node_registry();
        let a = first
            .borrow_mut()
            .id_for_node(document_id(1), dom_handle(7));
        let b = second
            .borrow_mut()
            .id_for_node(document_id(2), dom_handle(7));
        assert_ne!(a, b);
        assert!(moli_page_types::is_renderer_backend_node_id(a));
        assert!(moli_page_types::is_renderer_backend_node_id(b));
        assert!(second.borrow().key_for_id(a).is_none());
    }

    #[test]
    fn registry_reuses_id_for_same_document_node_key() {
        let mut registry = RendererBackendNodeRegistry::default();
        let first = registry.id_for_node(document_id(1), dom_handle(7));
        let second = registry.id_for_node(document_id(1), dom_handle(7));

        assert!(moli_page_types::is_renderer_backend_node_id(first));
        assert_eq!(first, second);
        assert_eq!(
            registry.key_for_id(first),
            Some(RendererBackendNodeKey {
                document_id: document_id(1),
                handle: dom_handle(7),
                inspector_identity: None,
            })
        );
    }

    #[test]
    fn registry_keeps_pseudo_element_identity_distinct_from_originating_element() {
        let mut registry = RendererBackendNodeRegistry::default();
        let element = registry.id_for_node(document_id(1), dom_handle(7));
        let marker = registry.id_for_inspector_node(
            document_id(1),
            dom_handle(7),
            DocumentNodeInspectorIdentity::MarkerPseudoElement,
        );
        let repeated_marker = registry.id_for_inspector_node(
            document_id(1),
            dom_handle(7),
            DocumentNodeInspectorIdentity::MarkerPseudoElement,
        );

        assert_ne!(element, marker);
        assert_eq!(marker, repeated_marker);
        assert_eq!(
            registry.key_for_id(marker),
            Some(RendererBackendNodeKey {
                document_id: document_id(1),
                handle: dom_handle(7),
                inspector_identity: Some(DocumentNodeInspectorIdentity::MarkerPseudoElement),
            })
        );
    }

    #[test]
    fn registry_tracks_generated_shadow_structure_and_dynamic_state_separately() {
        let mut registry = RendererBackendNodeRegistry::default();
        let document_id = document_id(1);
        let host = dom_handle(7);
        let element = registry.id_for_node(document_id, host);
        let root_identity = DocumentNodeInspectorIdentity::UserAgentShadowTreeNode {
            tree_kind: 1,
            ordinal: 0,
            state: 0,
        };
        let initial_text_identity = DocumentNodeInspectorIdentity::UserAgentShadowTreeNode {
            tree_kind: 1,
            ordinal: 2,
            state: 11,
        };
        let updated_text_identity = DocumentNodeInspectorIdentity::UserAgentShadowTreeNode {
            tree_kind: 1,
            ordinal: 2,
            state: 12,
        };

        let root = registry.id_for_inspector_node(document_id, host, root_identity);
        let repeated_root = registry.id_for_inspector_node(document_id, host, root_identity);
        let initial_text = registry.id_for_inspector_node(document_id, host, initial_text_identity);
        let updated_text = registry.id_for_inspector_node(document_id, host, updated_text_identity);

        assert_eq!(root, repeated_root);
        assert_ne!(element, root);
        assert_ne!(root, initial_text);
        assert_ne!(initial_text, updated_text);
    }

    #[test]
    fn registry_keeps_document_instances_disjoint() {
        let mut registry = RendererBackendNodeRegistry::default();
        let first = registry.id_for_node(document_id(1), dom_handle(7));
        let second = registry.id_for_node(document_id(2), dom_handle(7));

        assert_ne!(first, second);
    }

    #[test]
    fn registries_do_not_reuse_exported_backend_node_ids() {
        let mut first_page = RendererBackendNodeRegistry::default();
        let mut second_page = RendererBackendNodeRegistry::default();
        let first = first_page.id_for_node(document_id(1), dom_handle(7));
        let second = second_page.id_for_node(document_id(1), dom_handle(7));
        assert_ne!(first, second);
        assert!(first_page.key_for_id(second).is_none());
        assert!(second_page.key_for_id(first).is_none());
    }

    #[test]
    fn removing_stale_id_clears_reverse_mapping_only_for_matching_id() {
        let mut registry = RendererBackendNodeRegistry::default();
        let key = RendererBackendNodeKey {
            document_id: document_id(1),
            handle: dom_handle(7),
            inspector_identity: None,
        };
        let first = registry.id_for_node(key.document_id, key.handle);

        registry.remove_stale_id(first, key);

        assert_eq!(registry.key_for_id(first), None);
        let second = registry.id_for_node(key.document_id, key.handle);
        assert_ne!(first, second);
    }

    #[test]
    fn retiring_a_node_invalidates_its_backend_id_and_generated_aliases() {
        let mut registry = RendererBackendNodeRegistry::default();
        let dead = dom_handle(7);
        let survivor = dom_handle(8);
        let id = registry.id_for_node(document_id(1), dead);
        let generated = registry.id_for_inspector_node(
            document_id(1),
            dead,
            DocumentNodeInspectorIdentity::MarkerPseudoElement,
        );
        let live = registry.id_for_node(document_id(1), survivor);
        let mut roots = std::collections::HashSet::new();
        registry.extend_detached_node_roots(&mut roots);
        assert!(roots.is_empty());
        let _activation = registry.retain_detached_resolution(live).unwrap();
        registry.extend_detached_node_roots(&mut roots);
        assert_eq!(roots, std::collections::HashSet::from([survivor]));
        registry.retire_nodes(&moli_dom::native::oilpan::RetiredNodes::from_ids(&[dead]));
        assert_eq!(registry.node_ids.len(), 1);
        assert_eq!(registry.key_for_id(id), None);
        assert_eq!(registry.key_for_id(generated), None);
        assert_eq!(registry.id_for_node(document_id(1), survivor), live);
        assert!(registry.resolves_while_detached(live));
    }

    #[test]
    fn detached_resolution_is_opt_in_per_backend_node_record() {
        let mut registry = RendererBackendNodeRegistry::default();
        let retained = registry.id_for_node(document_id(1), dom_handle(7));
        let ordinary = registry.id_for_node(document_id(1), dom_handle(8));

        let activation = registry.retain_detached_resolution(retained).unwrap();
        assert!(registry.resolves_while_detached(retained));
        assert!(!registry.resolves_while_detached(ordinary));
        assert!(registry.retain_detached_resolution(u32::MAX).is_none());
        drop(activation);
        assert!(!registry.resolves_while_detached(retained));
    }

    #[test]
    fn a_file_chooser_follows_its_last_subscriber_and_reopening_after_a_reply_is_independent() {
        let mut registry = RendererBackendNodeRegistry::default();
        let handle = dom_handle(7);
        let id = registry.id_for_node(document_id(1), handle);
        let activation = registry.retain_detached_resolution(id).unwrap();
        let cdp = Arc::new(());
        let bidi = Arc::new(());
        activation.delivered_to(&cdp);
        activation.delivered_to(&bidi);
        drop(activation);
        drop(cdp);
        assert!(registry.resolves_while_detached(id));
        registry.finish_file_chooser(handle);
        let reopened = registry.retain_detached_resolution(id).unwrap();
        drop(reopened);
        assert!(!registry.resolves_while_detached(id));
        drop(bidi);
        let mut roots = std::collections::HashSet::new();
        registry.extend_detached_node_roots(&mut roots);
        assert!(roots.is_empty());
        assert!(registry.pending_file_choosers.is_empty());
    }
}
