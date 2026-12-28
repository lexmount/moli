//! The pure state machine of a traversable's joint session history.
//!
//! Each frame keeps a chain of entries indexed by the steps at which they
//! take effect. For example, after a child push followed by a root push, the
//! root's entries start at steps 0 and 2, the child's at 0 and 1. Going back
//! to step 1 changes only the root. The full destination is assembled when
//! planning a traversal so a renderer can admit all participants together.
//!
//! The renderer owns Documents, URLs, event dispatch and protocol projections.
//! Timeline mutations or changed participant transitions invalidate a plan.
//! An unchanged context can attach without canceling traversal.

mod entry;
mod frame;
mod identity;
mod joint;
mod traversal;

pub use entry::{NavigationType, SessionHistoryEntry, SessionHistoryPosition};
pub use identity::{
    NavigationHistoryDocumentId, NavigationHistoryEntryKey, SessionHistoryContextId,
    SessionHistoryRevision, SessionHistoryStepId,
};
pub use joint::{JointSessionHistory, RemovedSessionHistoryStep};
pub use traversal::{SessionHistoryContextChange, SessionHistoryTraversalPlan};

#[cfg(test)]
mod tests;
