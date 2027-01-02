//! Seeds and committed updates exchanged across page/renderer boundaries.

use moli_session_history::{
    JointSessionHistory, NavigationHistoryDocumentId, SessionHistoryContextId, SessionHistoryEntry,
    SessionHistoryPosition, SessionHistoryStepId,
};

use std::sync::{Arc, OnceLock};

/// The renderer chooses the document group only after following redirects
/// and resolving the final response. Both commit notifications and Page
/// adoption must refer to that same joint step and Document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedHistoryEntry {
    pub step: SessionHistoryStepId,
    pub document_id: NavigationHistoryDocumentId,
    /// Bind the browser's first placeholder even if a script created more
    /// same-document entries before the first cross-document navigation.
    pub initial: Option<(SessionHistoryStepId, NavigationHistoryDocumentId)>,
    /// A back traversal can leave multiple entries of one document ahead
    /// of the cursor. Only those can be displaced by a later push.
    pub forward: Vec<Arc<crate::NavigationHistorySerializedEntry>>,
}

impl CommittedHistoryEntry {
    pub fn from_seed(seed: &crate::NavigationHistoryEntrySeed) -> Option<Self> {
        let history = seed.session_history.traversable.as_deref()?;
        Some(Self {
            step: history.current_step(),
            initial: history.step_at(0).zip(
                history
                    .entry_at(SessionHistoryContextId::ROOT, 0)
                    .map(|e| e.document.clone()),
            ),
            forward: seed
                .entries
                .iter()
                .rev()
                .take_while(|entry| entry.history_index > seed.current_index)
                .cloned()
                .map(Arc::new)
                .collect(),
            document_id: history
                .entry(SessionHistoryContextId::ROOT)?
                .document
                .clone(),
        })
    }
}

/// A browser-initiated cross-document navigation carries the actual operation.
/// A push after going back can have exactly the same destination and cursor
/// as a traversal, but must create a new entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserHistoryUpdate {
    pub operation: BrowserHistoryOperation,
    pub position: SessionHistoryPosition,
    /// Set from the response at commit, including redirects back to the target.
    pub redirected: bool,
    committed: Arc<OnceLock<CommittedHistoryEntry>>,
}

impl BrowserHistoryUpdate {
    pub fn new(
        operation: BrowserHistoryOperation,
        position: SessionHistoryPosition,
        redirected: bool,
    ) -> Self {
        Self {
            operation,
            position,
            redirected,
            committed: Default::default(),
        }
    }

    /// The renderer binds the result before publishing either the Document
    /// or its handle. Both paths can deliver first.
    pub fn commit(&self, entry: CommittedHistoryEntry) {
        self.committed
            .set(entry)
            .expect("a navigation commits history once");
    }

    pub fn committed(&self) -> Option<&CommittedHistoryEntry> {
        self.committed.get()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserHistoryOperation {
    Navigate(crate::NavigationHistoryMutation),
    /// Discard the placeholder without exposing it as an activation source.
    ReplaceInitial,
    Reload,
    Traverse {
        step: Option<SessionHistoryStepId>,
        saved: Option<Arc<crate::NavigationHistorySerializedEntry>>,
    },
}

/// Whether a new Document still belongs to the target entry's group of
/// same-document history items. An error page has no successful destination,
/// even though the entry keeps the failed URL for a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentSequence {
    Preserve,
    Replace,
}

impl DocumentSequence {
    /// Reload can keep a group across a fragment-only URL change.
    pub fn for_reload(previous: &str, destination: Option<&url::Url>) -> Self {
        if destination.is_some_and(|url| {
            previous.split('#').next() == Some(&url[..url::Position::AfterQuery])
        }) {
            Self::Preserve
        } else {
            Self::Replace
        }
    }

    /// A traversal loses the saved page state on the first redirect, even
    /// when the final URL (including its fragment) matches the original item.
    pub fn for_traversal(previous: &str, destination: Option<&url::Url>, redirected: bool) -> Self {
        if !redirected && destination.is_some_and(|url| url.as_str() == previous) {
            Self::Preserve
        } else {
            Self::Replace
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionHistoryCommit {
    #[default]
    Attach,
    Push,
    Replace,
    Reload(DocumentSequence),
    Traverse(DocumentSequence),
}

/// The history effect of a document commit, carried separately from the
/// document's entry view. A top-level renderer replacement also carries its
/// traversable; subframe commits keep using the page's existing owner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionHistorySeed {
    pub commit: SessionHistoryCommit,
    pub traversable: Option<Box<JointSessionHistory>>,
    pub target_step: Option<SessionHistoryStepId>,
    /// A cross-Document participant of an already accepted joint traversal.
    /// Its load may materialize this entry, but may not move the shared cursor.
    pub admitted_entry: Option<SessionHistoryEntry>,
}

/// One already-committed traversable mutation, published in renderer FIFO
/// order before navigation observers can initiate another mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHistoryUpdate {
    pub position: SessionHistoryPosition,
    pub update: crate::SessionHistoryUpdateKind,
    pub root_url: String,
    pub step: SessionHistoryStepId,
    /// A child push advances the joint cursor without creating a new root.
    pub context: SessionHistoryContextId,
}
