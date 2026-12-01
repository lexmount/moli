use dom::ElementState as StyloElementState;
use moli_selector::{StyleMutationSnapshots, StyloDomStyleAdapter};

use crate::{document_runtime::DomHandle, dom::native::DomHost};

use super::cause::PendingStyleInvalidationCause;

pub(super) fn snapshot_state_change(
    host: &DomHost,
    dom_adapter: &StyloDomStyleAdapter,
    snapshots: &mut StyleMutationSnapshots,
    cause: PendingStyleInvalidationCause,
) {
    match cause {
        PendingStyleInvalidationCause::StateChange {
            element, old_state, ..
        } => {
            if let Some(old_state) = old_state {
                snapshots.record_state(element, old_state);
            }
        }
        PendingStyleInvalidationCause::CustomStateChange {
            element,
            old_custom_states,
        } => {
            snapshots.record_custom_states(element, old_custom_states);
        }
        PendingStyleInvalidationCause::TargetChange { previous, next } => {
            dom_adapter.with_bound_host(host, |adapter| {
                for handle in [previous, next].into_iter().flatten() {
                    if let Some(current) = adapter.computed_element_state(host, handle) {
                        snapshots.record_state(
                            handle,
                            old_target_snapshot_state(handle, previous, current),
                        );
                    }
                }
            });
        }
    }
}

fn old_target_snapshot_state(
    handle: DomHandle,
    previous: Option<DomHandle>,
    mut state: StyloElementState,
) -> StyloElementState {
    state.remove(StyloElementState::URLTARGET);
    if previous == Some(handle) {
        state.insert(StyloElementState::URLTARGET);
    }
    state
}
