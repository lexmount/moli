use super::WindowExecutionContextOwner;
use std::cell::Cell;

/// Activation belongs to a Window, and can outlive its browsing context when
/// script retains that Window's Navigator or UserActivation object.
#[derive(Default)]
pub(crate) struct WindowUserActivationState {
    owner: Option<WindowExecutionContextOwner>,
    transient_until_micros: Cell<Option<u64>>,
    has_been_active: Cell<bool>,
}

impl WindowUserActivationState {
    pub(super) fn for_owner(owner: WindowExecutionContextOwner) -> Self {
        Self {
            owner: Some(owner),
            ..Self::default()
        }
    }

    pub(super) fn owner(&self) -> Option<WindowExecutionContextOwner> {
        self.owner
    }

    pub(super) fn notify(&self, deadline: u64) {
        self.transient_until_micros.set(Some(deadline));
        self.has_been_active.set(true);
    }

    pub(super) fn consume_transient(&self) {
        self.transient_until_micros.set(None);
    }

    pub(crate) fn state(&self) -> (bool, bool) {
        let deadline = self.transient_until_micros.get();
        (
            deadline.is_some_and(|until| until > moli_time::monotonic_timestamp_micros()),
            self.has_been_active.get(),
        )
    }
}
