use super::{
    DomHandle, OwnerDispatchScope, PageScriptHost, RuntimeObservableContextToken,
    WindowExecutionContextIdentity, WindowExecutionContextOwner,
};
use crate::dom::native::{DialogOpening, DialogOpeningChange};
use crate::native_bridge::WindowUserActivationState;
use std::rc::Rc;

pub(crate) enum RegisteredCloseWatcher {
    Script {
        object: v8::Global<v8::Object>,
        realm: RuntimeObservableContextToken,
    },
    Popover {
        document: DomHandle,
        element: DomHandle,
    },
    Dialog(DialogOpening),
}

/// Window-owned state shared by its realms. An active watcher stays reachable
/// until it is destroyed or its exact LocalWindow execution owner is retired.
pub(super) struct CloseWatcherManager {
    groups: Vec<Vec<Rc<RegisteredCloseWatcher>>>,
    dialog_document: Option<DomHandle>,
    allowed_groups: usize,
    next_interaction_allows_group: bool,
    history_action_activation: bool,
    user_activation: Rc<WindowUserActivationState>,
}

impl Default for CloseWatcherManager {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            dialog_document: None,
            allowed_groups: 1,
            next_interaction_allows_group: true,
            history_action_activation: false,
            user_activation: Rc::default(),
        }
    }
}

impl CloseWatcherManager {
    fn register(&mut self, watcher: RegisteredCloseWatcher) {
        let watcher = Rc::new(watcher);
        if self.groups.len() < self.allowed_groups {
            self.groups.push(vec![watcher]);
        } else {
            self.groups
                .last_mut()
                .expect("at least one allowed group")
                .push(watcher);
        }
        self.next_interaction_allows_group = true;
    }

    fn remove_watchers(
        &mut self,
        mut matches: impl FnMut(&Rc<RegisteredCloseWatcher>) -> bool,
    ) -> bool {
        let mut removed = false;
        self.groups.retain_mut(|group| {
            group.retain(|watcher| {
                let matched = matches(watcher);
                removed |= matched;
                !matched
            });
            !group.is_empty()
        });
        removed
    }

    fn remove_dialog(&mut self, opening: DialogOpening) {
        self.remove_watchers(|watcher| {
            matches!(watcher.as_ref(), RegisteredCloseWatcher::Dialog(current) if *current == opening)
        });
    }
}

impl PageScriptHost {
    #[cfg(feature = "devtools")]
    pub(crate) fn notify_close_watcher_input_activation(&mut self, handle: DomHandle) {
        if let Some(source) = self.owner_dispatch_scope_for_node(handle) {
            self.notify_close_watcher_user_activation(source);
        }
    }

    pub(crate) fn register_close_watcher<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        identity: WindowExecutionContextIdentity,
        watcher: v8::Local<'s, v8::Object>,
    ) {
        self.synchronize_dialog_close_watchers(identity.dispatch_scope(), identity.owner());
        self.close_watcher_managers
            .entry(identity.owner())
            .or_default()
            .register(RegisteredCloseWatcher::Script {
                object: v8::Global::new(scope, watcher),
                realm: identity.realm_token(),
            });
    }

    pub(crate) fn remove_close_watcher<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: WindowExecutionContextOwner,
        watcher: v8::Local<'s, v8::Object>,
    ) {
        let Some(manager) = self.close_watcher_managers.get_mut(&owner) else {
            return;
        };
        manager.remove_watchers(|candidate| {
            matches!(candidate.as_ref(), RegisteredCloseWatcher::Script { object, .. }
                if v8::Local::new(scope, object).strict_equals(watcher.into()))
        });
    }

    pub(crate) fn register_popover_close_watcher(
        &mut self,
        document: DomHandle,
        element: DomHandle,
    ) -> Option<WindowExecutionContextOwner> {
        let dispatch_scope = self.owner_dispatch_scope_for_node(document)?;
        let owner = self.current_window_execution_context_owner(dispatch_scope)?;
        self.synchronize_dialog_close_watchers(dispatch_scope, owner);
        self.close_watcher_managers
            .entry(owner)
            .or_default()
            .register(RegisteredCloseWatcher::Popover { document, element });
        Some(owner)
    }

    fn dialog_close_watcher_owner(
        &self,
        document: DomHandle,
    ) -> Option<WindowExecutionContextOwner> {
        let scope = self.owner_dispatch_scope_for_node(document)?;
        self.current_window_execution_context_owner(scope)
    }

    pub(crate) fn apply_dialog_opening_changes(&mut self, changes: Vec<DialogOpeningChange>) {
        for change in changes {
            let opening = match change {
                DialogOpeningChange::Opened(opening) | DialogOpeningChange::Closed(opening) => {
                    opening
                }
            };
            let Some(owner) = self.dialog_close_watcher_owner(opening.document) else {
                continue;
            };
            if let Some(manager) = self.close_watcher_managers.get_mut(&owner)
                && manager.dialog_document == Some(opening.document)
            {
                match change {
                    DialogOpeningChange::Opened(_) => {
                        manager.register(RegisteredCloseWatcher::Dialog(opening))
                    }
                    DialogOpeningChange::Closed(_) => manager.remove_dialog(opening),
                }
            }
        }
    }

    pub(crate) fn synchronize_dialog_close_watchers(
        &mut self,
        scope: OwnerDispatchScope,
        owner: WindowExecutionContextOwner,
    ) {
        let changes = self.dom_host_mut().take_dialog_opening_changes();
        self.apply_dialog_opening_changes(changes);
        self.initialize_dialog_close_watchers(scope, owner);
    }

    fn initialize_dialog_close_watchers(
        &mut self,
        scope: OwnerDispatchScope,
        owner: WindowExecutionContextOwner,
    ) {
        let Some(document) = self.window_document_handle_for_dispatch_scope(scope) else {
            return;
        };
        if self
            .close_watcher_managers
            .get(&owner)
            .is_some_and(|manager| manager.dialog_document == Some(document))
        {
            return;
        }
        // A newly initialized Window may already contain parser-created open
        // dialogs. Register them before admitting another watcher or activation.
        let openings: Vec<_> = self.dom_host().dialog_openings(document).collect();
        let manager = self.close_watcher_managers.entry(owner).or_default();
        manager.dialog_document = Some(document);
        for opening in openings {
            manager.register(RegisteredCloseWatcher::Dialog(opening));
        }
    }

    pub(crate) fn remove_dialog_close_watcher(&mut self, opening: DialogOpening) {
        if let Some(owner) = self.dialog_close_watcher_owner(opening.document)
            && let Some(manager) = self.close_watcher_managers.get_mut(&owner)
        {
            manager.remove_dialog(opening);
        }
    }

    pub(crate) fn remove_popover_close_watchers(
        &mut self,
        owner: WindowExecutionContextOwner,
        document: DomHandle,
        element: Option<DomHandle>,
    ) {
        if let Some(manager) = self.close_watcher_managers.get_mut(&owner) {
            manager.remove_watchers(|watcher| {
                matches!(watcher.as_ref(), RegisteredCloseWatcher::Popover {
                    document: registered_document, element: registered_element,
                } if *registered_document == document
                    && element.is_none_or(|element| element == *registered_element))
            });
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn close_watchers_to_process(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> Vec<Rc<RegisteredCloseWatcher>> {
        self.close_watcher_managers
            .get(&owner)
            .and_then(|manager| manager.groups.last())
            .map(|group| group.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn take_popover_close_watcher(
        &mut self,
        owner: WindowExecutionContextOwner,
        watcher: &Rc<RegisteredCloseWatcher>,
    ) -> bool {
        self.close_watcher_managers
            .get_mut(&owner)
            .is_some_and(|manager| {
                manager.remove_watchers(|candidate| Rc::ptr_eq(candidate, watcher))
            })
    }

    pub(crate) fn close_watcher_can_prevent_close(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> bool {
        self.close_watcher_managers
            .get(&owner)
            .is_some_and(|manager| {
                manager.groups.len() < manager.allowed_groups && manager.history_action_activation
            })
    }

    pub(super) fn retire_close_watcher_realm(&mut self, realm: RuntimeObservableContextToken) {
        for manager in self.close_watcher_managers.values_mut() {
            manager.remove_watchers(|watcher| {
                matches!(watcher.as_ref(), RegisteredCloseWatcher::Script {
                    realm: watcher_realm, ..
                } if *watcher_realm == realm)
            });
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn finish_close_watcher_processing(&mut self, owner: WindowExecutionContextOwner) {
        if let Some(manager) = self.close_watcher_managers.get_mut(&owner) {
            manager.allowed_groups = manager.allowed_groups.saturating_sub(1).max(1);
        }
    }

    pub(crate) fn notify_close_watcher_user_activation(&mut self, source: OwnerDispatchScope) {
        let live = match source {
            OwnerDispatchScope::Top => self.current_main_document_task_owner().is_some(),
            OwnerDispatchScope::Child(handle) => self.child_browsing_context_is_live(handle),
            OwnerDispatchScope::LightweightPopup(id) => self.lightweight_popup_is_open(id),
        };
        if !live {
            return;
        }
        let changes = self.dom_host_mut().take_dialog_opening_changes();
        self.apply_dialog_opening_changes(changes);
        let origin = self.window_access_origin_for_dispatch_scope(source);
        for target in self.close_watcher_scopes_in_tree(source) {
            let notify = self.close_watcher_scope_descends_from(source, target)
                || (self.close_watcher_scope_descends_from(target, source)
                    && origin
                        .as_ref()
                        .zip(
                            self.window_access_origin_for_dispatch_scope(target)
                                .as_ref(),
                        )
                        .is_some_and(|(source, target)| same_activation_origin(source, target)));
            if notify && let Some(owner) = self.current_window_execution_context_owner(target) {
                self.initialize_dialog_close_watchers(target, owner);
                let manager = self.close_watcher_managers.entry(owner).or_default();
                if manager.next_interaction_allows_group {
                    manager.allowed_groups = manager.allowed_groups.saturating_add(1);
                }
                manager.next_interaction_allows_group = false;
                manager.history_action_activation = true;
                manager.user_activation.notify();
            }
        }
    }

    pub(crate) fn window_has_transient_user_activation(&self, source: OwnerDispatchScope) -> bool {
        self.window_user_activation_state(source).0
    }

    pub(crate) fn consume_window_user_activation(&mut self, source: OwnerDispatchScope) {
        for target in self.close_watcher_scopes_in_tree(source) {
            if let Some(owner) = self.current_window_execution_context_owner(target)
                && let Some(manager) = self.close_watcher_managers.get(&owner)
            {
                manager.user_activation.consume();
            }
        }
    }

    pub(crate) fn window_user_activation_state(&self, source: OwnerDispatchScope) -> (bool, bool) {
        self.current_window_execution_context_owner(source)
            .and_then(|owner| self.close_watcher_managers.get(&owner))
            .map(|manager| manager.user_activation.state())
            .unwrap_or((false, false))
    }

    pub(crate) fn retain_window_user_activation_state(
        &mut self,
        source: OwnerDispatchScope,
    ) -> Option<Rc<WindowUserActivationState>> {
        let owner = self.current_window_execution_context_owner(source)?;
        Some(
            self.close_watcher_managers
                .entry(owner)
                .or_default()
                .user_activation
                .clone(),
        )
    }

    pub(crate) fn consume_close_watcher_history_activation(&mut self, source: OwnerDispatchScope) {
        for target in self.close_watcher_scopes_in_tree(source) {
            if let Some(owner) = self.current_window_execution_context_owner(target)
                && let Some(manager) = self.close_watcher_managers.get_mut(&owner)
            {
                manager.history_action_activation = false;
            }
        }
    }

    fn close_watcher_parent_scope(&self, target: OwnerDispatchScope) -> Option<OwnerDispatchScope> {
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

    fn close_watcher_scope_descends_from(
        &self,
        mut target: OwnerDispatchScope,
        ancestor: OwnerDispatchScope,
    ) -> bool {
        loop {
            if target == ancestor {
                return true;
            }
            let Some(parent) = self.close_watcher_parent_scope(target) else {
                return false;
            };
            target = parent;
        }
    }

    fn close_watcher_scopes_in_tree(&self, source: OwnerDispatchScope) -> Vec<OwnerDispatchScope> {
        let mut top = source;
        while let Some(parent) = self.close_watcher_parent_scope(top) {
            top = parent;
        }
        let mut scopes = vec![top];
        scopes.extend(
            self.child_browsing_contexts
                .keys()
                .copied()
                .filter(|handle| self.child_browsing_context_is_live(*handle))
                .map(OwnerDispatchScope::Child)
                .filter(|target| self.close_watcher_scope_descends_from(*target, top)),
        );
        scopes
    }
}

fn same_activation_origin(
    left: &super::window_security_tokens::WindowAccessOrigin,
    right: &super::window_security_tokens::WindowAccessOrigin,
) -> bool {
    use super::window_security_tokens::WindowAccessOrigin;
    match (left, right) {
        (
            WindowAccessOrigin::Tuple {
                serialized_origin: left,
                ..
            },
            WindowAccessOrigin::Tuple {
                serialized_origin: right,
                ..
            },
        ) => left == right,
        (
            WindowAccessOrigin::Opaque {
                identity: Some(left),
            },
            WindowAccessOrigin::Opaque {
                identity: Some(right),
            },
        ) => left == right,
        _ => false,
    }
}
