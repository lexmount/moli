use super::{OwnerDispatchScope, PageScriptHost, WindowExecutionContextOwner};

/// Trusted input keeps transient activation alive for this long.
const TRANSIENT_ACTIVATION_MICROS: u64 = 5_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct UserActivationState {
    has_been_active: bool,
    transient_until_micros: Option<u64>,
}

impl PageScriptHost {
    /// A trusted activation notifying input dispatched to `handle`. Pointer
    /// and mouse input targets one Window, which activates that Window and
    /// its descendants without activating its ancestors.
    #[cfg(feature = "devtools")]
    pub(crate) fn notify_targeted_user_activation(&mut self, handle: super::DomHandle) {
        let Some(source) = self.owner_dispatch_scope_for_node(handle) else {
            return;
        };
        let mut scopes = vec![source];
        scopes.extend(
            self.child_browsing_contexts
                .keys()
                .copied()
                .filter(|handle| self.child_browsing_context_is_live(*handle))
                .map(OwnerDispatchScope::Child)
                .filter(|target| self.close_watcher_scope_descends_from(*target, source)),
        );
        for target in scopes {
            self.activate_window(target);
        }
    }

    /// Trusted input that is not targeted at a particular frame, such as a
    /// key press. It activates every Window in the frame tree.
    #[cfg(feature = "devtools")]
    pub(crate) fn notify_untargeted_user_activation(&mut self, handle: super::DomHandle) {
        let Some(source) = self.owner_dispatch_scope_for_node(handle) else {
            return;
        };
        for target in self.close_watcher_scopes_in_tree(source) {
            self.activate_window(target);
        }
    }

    fn activate_window(&mut self, target: OwnerDispatchScope) {
        let Some(owner) = self.current_window_execution_context_owner(target) else {
            return;
        };
        let state = self.user_activations.entry(owner).or_default();
        state.has_been_active = true;
        state.transient_until_micros = Some(
            moli_time::monotonic_timestamp_micros().saturating_add(TRANSIENT_ACTIVATION_MICROS),
        );
    }

    pub(crate) fn window_has_transient_user_activation(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> bool {
        self.user_activations
            .get(&owner)
            .is_some_and(|state| state.has_transient_activation())
    }

    pub(crate) fn window_has_been_active(&self, owner: WindowExecutionContextOwner) -> bool {
        self.user_activations
            .get(&owner)
            .is_some_and(|state| state.has_been_active)
    }
}

impl UserActivationState {
    fn has_transient_activation(&self) -> bool {
        self.transient_until_micros
            .is_some_and(|until| until > moli_time::monotonic_timestamp_micros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_activation_follows_its_deadline_and_sticky_activation_survives() {
        let mut state = UserActivationState::default();
        assert!(!state.has_transient_activation());
        assert!(!state.has_been_active);

        state.has_been_active = true;
        state.transient_until_micros = Some(moli_time::monotonic_timestamp_micros());
        assert!(!state.has_transient_activation());
        assert!(state.has_been_active);

        state.transient_until_micros =
            Some(moli_time::monotonic_timestamp_micros() + TRANSIENT_ACTIVATION_MICROS);
        assert!(state.has_transient_activation());
    }
}
