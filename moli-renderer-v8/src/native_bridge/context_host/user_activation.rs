use super::{OwnerDispatchScope, PageScriptHost, WindowExecutionContextOwner};
use crate::native_bridge::WindowUserActivationState;
use std::rc::Rc;

/// Trusted input keeps transient activation alive for this long.
const TRANSIENT_ACTIVATION_MICROS: u64 = 5_000_000;

pub(crate) struct UserActivationState {
    window: Rc<WindowUserActivationState>,
    history_action_active: bool,
}

impl UserActivationState {
    fn new(owner: WindowExecutionContextOwner) -> Self {
        Self {
            window: Rc::new(WindowUserActivationState::for_owner(owner)),
            history_action_active: false,
        }
    }
}

impl PageScriptHost {
    #[cfg(any(feature = "devtools", test))]
    pub(crate) fn notify_input_user_activation(&mut self, handle: super::DomHandle) {
        if let Some(source) = self.owner_dispatch_scope_for_node(handle) {
            self.notify_user_activation(source);
        }
    }

    /// Input and inspector gestures update the same Window-owned state.
    pub(crate) fn notify_user_activation(&mut self, source: OwnerDispatchScope) {
        let live = match source {
            OwnerDispatchScope::Top => self.current_main_document_task_owner().is_some(),
            OwnerDispatchScope::Child(handle) => self.child_browsing_context_is_live(handle),
            OwnerDispatchScope::LightweightPopup(id) => self.lightweight_popup_is_open(id),
        };
        if !live {
            return;
        }

        // Activation reaches the source, its ancestors, and its same-origin descendants.
        let deadline =
            moli_time::monotonic_timestamp_micros().saturating_add(TRANSIENT_ACTIVATION_MICROS);
        let origin = self.window_access_origin_for_dispatch_scope(source);
        for target in self.window_scopes_in_tree(source) {
            let notify = self.window_scope_descends_from(source, target)
                || (self.window_scope_descends_from(target, source)
                    && origin.as_ref().is_some_and(|origin| {
                        self.window_access_origin_for_dispatch_scope(target)
                            .is_some_and(|target_origin| origin.is_same_origin(&target_origin))
                    }));
            if notify && let Some(owner) = self.current_window_execution_context_owner(target) {
                let state = self
                    .user_activations
                    .entry(owner)
                    .or_insert_with(|| UserActivationState::new(owner));
                state.window.notify(deadline);
                state.history_action_active = true;
                self.notify_close_watcher_activation(target, owner);
            }
        }
    }

    pub(crate) fn window_user_activation_state(&self, source: OwnerDispatchScope) -> (bool, bool) {
        self.current_window_execution_context_owner(source)
            .and_then(|owner| self.user_activations.get(&owner))
            .map(|state| state.window.state())
            .unwrap_or_default()
    }

    pub(crate) fn window_has_transient_user_activation(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> bool {
        self.user_activations
            .get(&owner)
            .is_some_and(|state| state.window.state().0)
    }

    pub(crate) fn window_has_been_active(&self, owner: WindowExecutionContextOwner) -> bool {
        self.user_activations
            .get(&owner)
            .is_some_and(|state| state.window.state().1)
    }

    pub(crate) fn scope_has_transient_user_activation(&self, source: OwnerDispatchScope) -> bool {
        self.current_window_execution_context_owner(source)
            .is_some_and(|owner| self.window_has_transient_user_activation(owner))
    }

    pub(crate) fn document_has_transient_user_activation(
        &self,
        document: super::DomHandle,
    ) -> bool {
        self.owner_dispatch_scope_for_node(document)
            .is_some_and(|owner| self.scope_has_transient_user_activation(owner))
    }

    pub(crate) fn consume_transient_user_activation(&mut self, source: OwnerDispatchScope) {
        for target in self.window_scopes_in_tree(source) {
            let Some(owner) = self.current_window_execution_context_owner(target) else {
                continue;
            };
            if let Some(state) = self.user_activations.get_mut(&owner) {
                state.window.consume_transient();
            }
        }
    }

    pub(crate) fn retain_window_user_activation_state(
        &mut self,
        source: OwnerDispatchScope,
    ) -> Option<Rc<WindowUserActivationState>> {
        let owner = self.current_window_execution_context_owner(source)?;
        Some(
            self.user_activations
                .entry(owner)
                .or_insert_with(|| UserActivationState::new(owner))
                .window
                .clone(),
        )
    }

    pub(crate) fn retained_window_user_activation(
        &self,
        window: &Rc<WindowUserActivationState>,
    ) -> (bool, bool) {
        let Some(owner) = window.owner().filter(|owner| {
            self.user_activations
                .get(owner)
                .is_some_and(|state| Rc::ptr_eq(&state.window, window))
        }) else {
            return window.state();
        };
        (
            self.window_has_transient_user_activation(owner),
            self.window_has_been_active(owner),
        )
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_activation_follows_its_deadline_and_sticky_activation_survives() {
        let state = WindowUserActivationState::default();
        assert_eq!(state.state(), (false, false));
        let now = moli_time::monotonic_timestamp_micros();
        state.notify(now);
        assert_eq!(state.state(), (false, true));
        state.notify(now + TRANSIENT_ACTIVATION_MICROS);
        assert_eq!(state.state(), (true, true));
    }

    #[test]
    fn consumption_preserves_sticky_state_until_the_next_activation() {
        let state = WindowUserActivationState::default();
        let deadline = moli_time::monotonic_timestamp_micros() + TRANSIENT_ACTIVATION_MICROS;
        state.notify(deadline);
        state.consume_transient();
        assert_eq!(state.state(), (false, true));
        state.notify(deadline);
        assert_eq!(state.state(), (true, true));
    }
}
