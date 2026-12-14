use super::{DevToolsSessionState, TargetFetchOwner, TargetRuntimeSlot};
use moli_core::network::ResourceInterceptionPolicy;

/// Fetch and Network belong to the target, including across Service Worker runs.
#[derive(Debug, Default)]
pub(crate) struct WorkerResourceState {
    pub(crate) runtime_slot: TargetRuntimeSlot,
    pub(crate) fetch_owner: TargetFetchOwner,
    pub(crate) interception_policy: Option<ResourceInterceptionPolicy>,
}

impl WorkerResourceState {
    pub(super) fn set_network_enabled(
        &mut self,
        session_id: &str,
        session: &mut DevToolsSessionState,
        enabled: bool,
    ) {
        if enabled {
            session.network_session_state.network_enabled = true;
            self.runtime_slot.enable_attached_network_events(session_id);
        } else {
            session.network_session_state = Default::default();
            self.runtime_slot
                .remove_attached_network_session(session_id);
        }
    }
}
