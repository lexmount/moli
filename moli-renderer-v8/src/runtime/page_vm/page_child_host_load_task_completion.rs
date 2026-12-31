//! Task-end boundary for an exact child frame-owner `load` delivery.
//!
//! Native listener callbacks run their own microtasks before the next load
//! phase. The selected task still owns the final checkpoint and the follow-up
//! for frames created or removed by those callbacks.

use crate::page_task_queue::{PageChildHostLoadTargetEffect, PageChildHostLoadTurnAction};

use super::{IntoPageTaskCompletion, PageTaskCompletion};

impl IntoPageTaskCompletion for PageChildHostLoadTurnAction {
    fn into_page_task_completion(self) -> PageTaskCompletion {
        match self.target_effect {
            PageChildHostLoadTargetEffect::CallbackDispatchedToCurrentOwner => {
                PageTaskCompletion::CallbackCompletion
            }
            PageChildHostLoadTargetEffect::ConsumedCurrentOwnerWithoutCallback
            | PageChildHostLoadTargetEffect::FailedForCurrentOwner => {
                // The exact current task entered the parent Window realm. The
                // old context-scope boundary always completed its ordinary
                // checkpoint, even if the target disappeared or the body
                // returned an error. Without a dispatched callback there is
                // no child/runtime follow-up to reconcile.
                PageTaskCompletion::CheckpointOnly
            }
            PageChildHostLoadTargetEffect::DiscardedStaleOwner { .. } => {
                // A stale ticket never entered the replacement realm and must
                // not manufacture a checkpoint there.
                PageTaskCompletion::NoCompletion
            }
        }
    }
}
