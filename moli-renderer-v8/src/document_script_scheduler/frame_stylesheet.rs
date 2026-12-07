use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    document_runtime::{ConnectedLoadOperation, ConnectedStyleImportRoot},
    dom::NodeId,
    frame_owner_model::{DocumentLoadDelayTokenId, FrameDocumentOwner},
    stylesheet_blocking::{
        DocumentBlockingStylesheetSignature, DocumentOwnedStylesheetDiscoveryInput,
    },
};

pub(crate) enum FrameDocumentStylesheetAdmission {
    Start(FrameDocumentStylesheetFetch),
    Joined,
}

#[derive(Debug, Clone)]
pub(crate) struct FrameDocumentStylesheetFetch {
    pub(crate) token: DocumentLoadDelayTokenId,
    pub(crate) finished: Arc<AtomicBool>,
}

pub(crate) struct FrameDocumentStylesheetCompletion {
    pub(crate) subscribers: HashMap<NodeId, FrameDocumentStylesheetSubscriber>,
    pub(crate) load_delay_token: DocumentLoadDelayTokenId,
}

#[derive(Debug)]
pub(crate) struct FrameDocumentStylesheetSubscriber {
    blocks_scripts: bool,
    pub(crate) import_root: Option<ConnectedStyleImportRoot>,
    pub(crate) connected_load: Option<Arc<ConnectedLoadOperation>>,
}

impl FrameDocumentStylesheetSubscriber {
    fn new(blocks_scripts: bool, import_root: Option<ConnectedStyleImportRoot>) -> Self {
        Self {
            blocks_scripts,
            import_root,
            connected_load: None,
        }
    }
}

#[derive(Debug)]
struct FrameDocumentStylesheetEntry {
    subscribers: HashMap<NodeId, FrameDocumentStylesheetSubscriber>,
    fetch: FrameDocumentStylesheetFetch,
}

impl FrameDocumentStylesheetEntry {
    fn blocks_scripts(&self) -> bool {
        self.subscribers
            .values()
            .any(|subscriber| subscriber.blocks_scripts)
    }
}

#[derive(Debug, Default)]
pub(crate) struct FrameDocumentStylesheetStore {
    // Only in-flight requests are shared here. Later owners enter Fetch again,
    // leaving response reuse, revalidation and failure retries to its cache.
    documents: BTreeMap<
        FrameDocumentOwner,
        HashMap<DocumentBlockingStylesheetSignature, FrameDocumentStylesheetEntry>,
    >,
}

impl FrameDocumentStylesheetStore {
    pub(crate) fn discover(
        &mut self,
        owner: FrameDocumentOwner,
        input: &DocumentOwnedStylesheetDiscoveryInput,
        import_root: Option<ConnectedStyleImportRoot>,
        acquire_load_delay: impl FnOnce() -> Option<DocumentLoadDelayTokenId>,
    ) -> FrameDocumentStylesheetAdmission {
        let signature = input.signature().clone();
        let entries = self.documents.entry(owner).or_default();
        if let Some(entry) = entries.get_mut(&signature) {
            entry
                .subscribers
                .entry(input.node_id())
                .and_modify(|subscriber| subscriber.blocks_scripts = input.blocks_scripts())
                .or_insert_with(|| {
                    FrameDocumentStylesheetSubscriber::new(input.blocks_scripts(), import_root)
                });
            tracing::debug!(
                owner = ?owner,
                node_id = ?input.node_id(),
                signature = ?signature,
                "child parser stylesheet discovery joined existing document-owned readiness"
            );
            return FrameDocumentStylesheetAdmission::Joined;
        }
        let Some(load_delay_token) = acquire_load_delay() else {
            tracing::warn!(
                owner = ?owner,
                node_id = ?input.node_id(),
                signature = ?signature,
                "rejecting child parser stylesheet without a document load-delay token"
            );
            return FrameDocumentStylesheetAdmission::Joined;
        };
        let fetch = FrameDocumentStylesheetFetch {
            token: load_delay_token,
            finished: Arc::new(AtomicBool::new(false)),
        };
        entries.insert(
            signature.clone(),
            FrameDocumentStylesheetEntry {
                subscribers: HashMap::from([(
                    input.node_id(),
                    FrameDocumentStylesheetSubscriber::new(input.blocks_scripts(), import_root),
                )]),
                fetch: fetch.clone(),
            },
        );
        tracing::debug!(
            owner = ?owner,
            node_id = ?input.node_id(),
            signature = ?signature,
            ?load_delay_token,
            pending_count = entries
                .values()
                .filter(|entry| entry.blocks_scripts())
                .count(),
            "accepted child parser stylesheet for document owner"
        );
        FrameDocumentStylesheetAdmission::Start(fetch)
    }

    pub(crate) fn subscribe_connected_import_load(
        &mut self,
        owner: FrameDocumentOwner,
        root: &ConnectedStyleImportRoot,
        operation: &Arc<ConnectedLoadOperation>,
    ) -> bool {
        let node_id = NodeId::new(root.owner.index());
        let Some(subscriber) = self.documents.get_mut(&owner).and_then(|entries| {
            entries
                .values_mut()
                .filter_map(|entry| entry.subscribers.get_mut(&node_id))
                .find(|subscriber| subscriber.import_root.as_ref() == Some(root))
        }) else {
            return false;
        };
        subscriber.connected_load = Some(Arc::clone(operation));
        true
    }

    pub(crate) fn subscribe_connected_link_load(
        &mut self,
        owner: FrameDocumentOwner,
        node_id: NodeId,
        signature: &DocumentBlockingStylesheetSignature,
        operation: &Arc<ConnectedLoadOperation>,
    ) -> Option<Arc<ConnectedLoadOperation>> {
        let entry = self.documents.get_mut(&owner)?.get_mut(signature)?;
        // A completed graph may still be queued on the Page. Let Fetch decide
        // whether a successor can reuse the response.
        if entry.fetch.finished.load(Ordering::Acquire) {
            return None;
        }
        let subscriber = entry
            .subscribers
            .entry(node_id)
            .or_insert_with(|| FrameDocumentStylesheetSubscriber::new(false, None));
        Some(Arc::clone(
            subscriber
                .connected_load
                .get_or_insert_with(|| Arc::clone(operation)),
        ))
    }

    pub(crate) fn take_completion(
        &mut self,
        owner: FrameDocumentOwner,
        signature: &DocumentBlockingStylesheetSignature,
        load_delay_token: DocumentLoadDelayTokenId,
    ) -> Option<FrameDocumentStylesheetCompletion> {
        let entries = self.documents.get_mut(&owner)?;
        // A signature can be used again after completion. The original load's
        // token prevents a delayed duplicate from consuming the next request.
        if entries.get(signature)?.fetch.token != load_delay_token {
            return None;
        }
        let entry = entries.remove(signature)?;
        if entries.is_empty() {
            self.documents.remove(&owner);
        }
        tracing::debug!(
            owner = ?owner,
            signature = ?signature,
            ?load_delay_token,
            node_count = entry.subscribers.len(),
            "applied child parser stylesheet terminal to document-owned readiness"
        );
        Some(FrameDocumentStylesheetCompletion {
            subscribers: entry.subscribers,
            load_delay_token,
        })
    }

    pub(crate) fn has_pending(&self, owner: FrameDocumentOwner) -> bool {
        self.documents
            .get(&owner)
            .is_some_and(|entries| entries.values().any(|entry| entry.blocks_scripts()))
    }

    /// Revoke this processing's install and script-blocking authority without
    /// discarding the shared resource or the token its completion must settle.
    pub(crate) fn invalidate_owner(
        &mut self,
        node_id: NodeId,
        revoked_loads: &mut Vec<Arc<ConnectedLoadOperation>>,
    ) -> Vec<FrameDocumentOwner> {
        let mut affected_documents = Vec::new();
        for (&document, entries) in &mut self.documents {
            let mut removed_blocker = false;
            for entry in entries.values_mut() {
                if let Some(subscriber) = entry.subscribers.remove(&node_id) {
                    removed_blocker |= subscriber.blocks_scripts;
                    revoked_loads.extend(subscriber.connected_load);
                }
            }
            if removed_blocker {
                affected_documents.push(document);
            }
        }
        affected_documents
    }

    pub(crate) fn remove_document(
        &mut self,
        owner: FrameDocumentOwner,
    ) -> Vec<Arc<ConnectedLoadOperation>> {
        let Some(entries) = self.documents.remove(&owner) else {
            return Vec::new();
        };
        tracing::debug!(
            ?owner,
            removed = entries.len(),
            "retired child parser stylesheet readiness with document owner"
        );
        entries
            .into_values()
            .flat_map(|entry| entry.subscribers.into_values())
            .filter_map(|subscriber| subscriber.connected_load)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_owner_model::{DocumentId, LocalWindowId};
    use moli_stylesheet_blocking::{
        DocumentOwnedBlockingStylesheet, DocumentOwnedBlockingStylesheetCandidate,
        StylesheetFetchOptions,
    };
    use url::Url;

    fn owner() -> FrameDocumentOwner {
        FrameDocumentOwner::new(LocalWindowId(1), DocumentId(2))
    }

    fn input(node_id: usize, url: &str) -> DocumentOwnedStylesheetDiscoveryInput {
        let blocker = DocumentOwnedBlockingStylesheet::from_candidate(
            &DocumentOwnedBlockingStylesheetCandidate::Link {
                node_id: NodeId::new(node_id),
                url: Url::parse(url).expect("stylesheet url"),
                options: StylesheetFetchOptions::default(),
            },
        );
        DocumentOwnedStylesheetDiscoveryInput::from(&blocker)
    }

    #[test]
    fn nonmatching_child_stylesheet_owns_a_load_token_without_blocking_scripts() {
        let stream = crate::parser::HtmlParser::SCRIPTING_ENABLED
            .start_document(Url::parse("https://styles.test/").unwrap());
        let outcome = stream.pump_parser_step(
            "<!doctype html><link rel=stylesheet href='/print.css' media=print><script>0</script>",
        );
        let input = outcome
            .discovered_stylesheet_inputs
            .into_iter()
            .next()
            .expect("print CSS must still be discovered for loading");
        assert!(!input.blocks_scripts());
        let owner = owner();
        let mut store = FrameDocumentStylesheetStore::default();
        let token = DocumentLoadDelayTokenId(7);
        assert!(matches!(
            store.discover(owner, &input, None, || Some(token)),
            FrameDocumentStylesheetAdmission::Start(fetch) if fetch.token == token
        ));
        assert!(!store.has_pending(owner));
        assert_eq!(
            store
                .take_completion(owner, input.signature(), token)
                .map(|done| done.load_delay_token),
            Some(token)
        );
        assert!(
            store
                .take_completion(owner, input.signature(), token)
                .is_none()
        );
        assert!(!store.documents.contains_key(&owner));
    }

    #[test]
    fn child_stylesheet_readiness_is_owner_scoped_and_failure_unblocks() {
        let owner = owner();
        let mut store = FrameDocumentStylesheetStore::default();
        let input = input(3, "https://styles.test/blocked.css");

        let load_delay_token = DocumentLoadDelayTokenId(7);
        assert!(matches!(
            store.discover(owner, &input, None, || Some(load_delay_token)),
            FrameDocumentStylesheetAdmission::Start(fetch) if fetch.token == load_delay_token
        ));
        assert!(
            matches!(
                store.discover(owner, &input, None, || {
                    panic!("joined stylesheet discovery must not acquire another load-delay token")
                }),
                FrameDocumentStylesheetAdmission::Joined
            ),
            "duplicate stylesheet discovery should join the original owner entry"
        );
        assert!(store.has_pending(owner));
        assert_eq!(
            store
                .take_completion(owner, input.signature(), load_delay_token)
                .map(|done| done.load_delay_token),
            Some(load_delay_token)
        );
        assert!(!store.has_pending(owner));
        assert!(
            store
                .take_completion(owner, input.signature(), load_delay_token)
                .is_none()
        );
        assert!(!store.documents.contains_key(&owner));
        assert!(!store.has_pending(owner));

        let replacement_owner =
            FrameDocumentOwner::new(owner.local_window_id, DocumentId(owner.document_id.0 + 1));
        assert!(matches!(
            store.discover(replacement_owner, &input, None, || {
                Some(DocumentLoadDelayTokenId(8))
            }),
            FrameDocumentStylesheetAdmission::Start(_)
        ));
        assert!(
            store
                .take_completion(owner, input.signature(), load_delay_token)
                .is_none(),
            "retired owner completion must not update replacement readiness"
        );
        assert!(store.has_pending(replacement_owner));
    }

    #[test]
    fn invalidated_child_owner_does_not_own_the_shared_terminal_or_block_scripts() {
        let owner = owner();
        let mut store = FrameDocumentStylesheetStore::default();
        let stream = crate::parser::HtmlParser::SCRIPTING_ENABLED
            .start_document(Url::parse("https://styles.test/").unwrap());
        let outcome = stream.pump_parser_step(
            "<!doctype html><link rel=stylesheet href='/shared.css' media=print><script>0</script>",
        );
        let nonblocking = outcome
            .discovered_stylesheet_inputs
            .into_iter()
            .next()
            .unwrap()
            .with_node_id(NodeId::new(30));
        let blocking = input(31, "https://styles.test/shared.css");
        let token = DocumentLoadDelayTokenId(7);
        assert!(matches!(
            store.discover(owner, &nonblocking, None, || Some(token)),
            FrameDocumentStylesheetAdmission::Start(fetch) if fetch.token == token
        ));
        assert!(matches!(
            store.discover(owner, &blocking, None, || panic!("shared fetch")),
            FrameDocumentStylesheetAdmission::Joined
        ));
        assert!(store.has_pending(owner));
        assert_eq!(
            store.invalidate_owner(blocking.node_id(), &mut Vec::new()),
            vec![owner]
        );
        assert!(
            !store.has_pending(owner),
            "only current subscribers can block scripts"
        );
        let done = store
            .take_completion(owner, blocking.signature(), token)
            .unwrap();
        assert_eq!(done.subscribers.len(), 1);
        assert!(done.subscribers.contains_key(&nonblocking.node_id()));
        assert_eq!(
            done.load_delay_token, token,
            "revoking an owner must not lose the shared request's load-delay token"
        );
    }

    #[test]
    fn completed_request_is_removed_and_cannot_settle_a_later_fetch() {
        let owner = owner();
        let mut store = FrameDocumentStylesheetStore::default();
        let first = input(3, "https://styles.test/shared.css");
        let later = input(4, "https://styles.test/shared.css");
        let first_token = DocumentLoadDelayTokenId(7);
        let later_token = DocumentLoadDelayTokenId(8);
        assert!(matches!(
            store.discover(owner, &first, None, || Some(first_token)),
            FrameDocumentStylesheetAdmission::Start(fetch) if fetch.token == first_token
        ));
        let done = store
            .take_completion(owner, first.signature(), first_token)
            .unwrap();
        assert_eq!(done.subscribers.len(), 1);
        assert!(done.subscribers.contains_key(&first.node_id()));
        assert!(
            store.documents.is_empty(),
            "completed responses must not remain cached in the stylesheet store"
        );
        assert!(matches!(
            store.discover(owner, &later, None, || Some(later_token)),
            FrameDocumentStylesheetAdmission::Start(fetch) if fetch.token == later_token
        ));
        assert!(
            store
                .take_completion(owner, first.signature(), first_token)
                .is_none()
        );
        assert!(store.has_pending(owner));
        let done = store
            .take_completion(owner, later.signature(), later_token)
            .unwrap();
        assert_eq!(done.load_delay_token, later_token);
        assert_eq!(done.subscribers.len(), 1);
        assert!(done.subscribers.contains_key(&later.node_id()));
        assert!(!store.has_pending(owner));
    }
}
