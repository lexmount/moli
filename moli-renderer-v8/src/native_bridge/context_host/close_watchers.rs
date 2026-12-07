use super::{
    DomHandle, OwnerDispatchScope, PageScriptHost, RuntimeObservableContextToken,
    WindowExecutionContextIdentity, WindowExecutionContextOwner,
};
use crate::dom::native::{DialogOpening, DialogOpeningChange};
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
}

impl Default for CloseWatcherManager {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            dialog_document: None,
            allowed_groups: 1,
            next_interaction_allows_group: true,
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
        self.window_has_history_action_activation(owner)
            && self
                .close_watcher_managers
                .get(&owner)
                .is_some_and(|manager| manager.groups.len() < manager.allowed_groups)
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

    pub(super) fn notify_close_watcher_activation(
        &mut self,
        scope: OwnerDispatchScope,
        owner: WindowExecutionContextOwner,
    ) {
        self.synchronize_dialog_close_watchers(scope, owner);
        let manager = self.close_watcher_managers.entry(owner).or_default();
        if manager.next_interaction_allows_group {
            manager.allowed_groups = manager.allowed_groups.saturating_add(1);
        }
        manager.next_interaction_allows_group = false;
    }
}
