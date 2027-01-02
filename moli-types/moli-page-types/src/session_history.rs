//! Seeds and committed updates exchanged across page/renderer boundaries.

use moli_session_history::{
    JointSessionHistory, SessionHistoryEntry, SessionHistoryPosition, SessionHistoryStepId,
};

/// A browser-initiated cross-document navigation carries the actual operation.
/// A push after going back can have exactly the same destination and cursor
/// as a traversal, but must create a new entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserHistoryUpdate {
    pub operation: BrowserHistoryOperation,
    pub position: SessionHistoryPosition,
    /// Set from the response at commit, including redirects back to the target.
    pub redirected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserHistoryOperation {
    Navigate(crate::NavigationHistoryMutation),
    /// Discard the placeholder without exposing it as an activation source.
    ReplaceInitial,
    Reload,
    Traverse,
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
    /// Joint steps that share the current root entry. A root replacement also
    /// changes the URL exposed by steps introduced by child navigations.
    pub root_entry_steps: Vec<usize>,
}
