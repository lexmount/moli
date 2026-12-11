use super::{OwnerDispatchScope, PageScriptHost, WindowExecutionContextOwner};

/// Trusted input keeps transient activation alive for this long.
const TRANSIENT_ACTIVATION_MICROS: u64 = 5_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct UserActivationState {
    has_been_active: bool,
    transient_until_micros: Option<u64>,
    history_action_active: bool,
}

impl PageScriptHost {
    #[cfg(feature = "devtools")]
    pub(crate) fn notify_input_user_activation(&mut self, handle: super::DomHandle) {
        if let Some(source) = self.owner_dispatch_scope_for_node(handle) {
            let deadline =
                moli_time::monotonic_timestamp_micros().saturating_add(TRANSIENT_ACTIVATION_MICROS);
            self.notify_user_activation(source, Some(deadline));
        }
    }

    pub(crate) fn notify_protocol_user_gesture(&mut self, source: OwnerDispatchScope) {
        // Navigator projects the request-scoped gesture separately. Keep the
        // history-action activation used by CloseWatcher after evaluation.
        self.notify_user_activation(source, None);
    }

    fn notify_user_activation(&mut self, source: OwnerDispatchScope, input_deadline: Option<u64>) {
        let live = match source {
            OwnerDispatchScope::Top => self.current_main_document_task_owner().is_some(),
            OwnerDispatchScope::Child(handle) => self.child_browsing_context_is_live(handle),
            OwnerDispatchScope::LightweightPopup(id) => self.lightweight_popup_is_open(id),
        };
        if !live {
            return;
        }

        // Activation reaches the source, its ancestors, and its same-origin descendants.
        let origin = self.window_access_origin_for_dispatch_scope(source);
        for target in self.window_scopes_in_tree(source) {
            let notify = self.window_scope_descends_from(source, target)
                || (self.window_scope_descends_from(target, source)
                    && origin.as_ref().is_some_and(|origin| {
                        self.window_access_origin_for_dispatch_scope(target)
                            .is_some_and(|target_origin| origin.is_same_origin(&target_origin))
                    }));
            if notify && let Some(owner) = self.current_window_execution_context_owner(target) {
                let state = self.user_activations.entry(owner).or_default();
                if let Some(deadline) = input_deadline {
                    state.has_been_active = true;
                    state.transient_until_micros = Some(deadline);
                }
                state.history_action_active = true;
                self.notify_close_watcher_activation(owner);
            }
        }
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

    pub(super) fn window_has_history_action_activation(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> bool {
        self.user_activations
            .get(&owner)
            .is_some_and(|state| state.history_action_active)
    }

    pub(crate) fn consume_history_action_user_activation(&mut self, source: OwnerDispatchScope) {
        for target in self.window_scopes_in_tree(source) {
            if let Some(owner) = self.current_window_execution_context_owner(target)
                && let Some(state) = self.user_activations.get_mut(&owner)
            {
                state.history_action_active = false;
            }
        }
    }

    fn parent_window_scope(&self, target: OwnerDispatchScope) -> Option<OwnerDispatchScope> {
        let OwnerDispatchScope::Child(handle) = target else {
            return None;
        };
        Some(
            self.child_browsing_context_parent_handle(handle)
                .map(OwnerDispatchScope::Child)
                .or_else(|| {
                    self.child_browsing_context_popup_owner_id(handle)
                        .map(OwnerDispatchScope::LightweightPopup)
                })
                .unwrap_or(OwnerDispatchScope::Top),
        )
    }

    fn window_scope_descends_from(
        &self,
        mut target: OwnerDispatchScope,
        ancestor: OwnerDispatchScope,
    ) -> bool {
        loop {
            if target == ancestor {
                return true;
            }
            let Some(parent) = self.parent_window_scope(target) else {
                return false;
            };
            target = parent;
        }
    }

    fn window_scopes_in_tree(&self, source: OwnerDispatchScope) -> Vec<OwnerDispatchScope> {
        let mut top = source;
        while let Some(parent) = self.parent_window_scope(top) {
            top = parent;
        }
        let mut scopes = vec![top];
        scopes.extend(
            self.child_browsing_contexts
                .keys()
                .copied()
                .filter(|handle| self.child_browsing_context_is_live(*handle))
                .map(OwnerDispatchScope::Child)
                .filter(|target| self.window_scope_descends_from(*target, top)),
        );
        scopes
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
