use super::{PageScriptHost, WindowExecutionContextIdentity, WindowExecutionContextOwner};

struct RegisteredCloseWatcher {
    object: v8::Global<v8::Object>,
    realm: crate::native_bridge::RuntimeObservableContextToken,
}

/// Window-owned state shared by its realms. An active watcher stays reachable
/// until it is destroyed or its exact LocalWindow execution owner is retired.
pub(super) struct CloseWatcherManager {
    groups: Vec<Vec<RegisteredCloseWatcher>>,
    allowed_groups: usize,
    next_interaction_allows_group: bool,
}

impl Default for CloseWatcherManager {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            allowed_groups: 1,
            next_interaction_allows_group: true,
        }
    }
}

impl PageScriptHost {
    pub(crate) fn register_close_watcher<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        identity: WindowExecutionContextIdentity,
        watcher: v8::Local<'s, v8::Object>,
    ) {
        let manager = self
            .close_watcher_managers
            .entry(identity.owner())
            .or_default();
        let watcher = RegisteredCloseWatcher {
            object: v8::Global::new(scope, watcher),
            realm: identity.realm_token(),
        };
        if manager.groups.len() < manager.allowed_groups {
            manager.groups.push(vec![watcher]);
        } else {
            manager
                .groups
                .last_mut()
                .expect("at least one allowed group")
                .push(watcher);
        }
        manager.next_interaction_allows_group = true;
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
        for group in &mut manager.groups {
            group.retain(|candidate| {
                !v8::Local::new(scope, &candidate.object).strict_equals(watcher.into())
            });
        }
        manager.groups.retain(|group| !group.is_empty());
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn close_watchers_to_process<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: WindowExecutionContextOwner,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        self.close_watcher_managers
            .get(&owner)
            .and_then(|manager| manager.groups.last())
            .map(|group| {
                group
                    .iter()
                    .rev()
                    .map(|watcher| v8::Local::new(scope, &watcher.object))
                    .collect()
            })
            .unwrap_or_default()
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

    pub(super) fn retire_close_watcher_realm(
        &mut self,
        realm: crate::native_bridge::RuntimeObservableContextToken,
    ) {
        for manager in self.close_watcher_managers.values_mut() {
            for group in &mut manager.groups {
                group.retain(|watcher| watcher.realm != realm);
            }
            manager.groups.retain(|group| !group.is_empty());
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn finish_close_watcher_processing(&mut self, owner: WindowExecutionContextOwner) {
        if let Some(manager) = self.close_watcher_managers.get_mut(&owner) {
            manager.allowed_groups = manager.allowed_groups.saturating_sub(1).max(1);
        }
    }

    pub(super) fn notify_close_watcher_activation(&mut self, owner: WindowExecutionContextOwner) {
        let manager = self.close_watcher_managers.entry(owner).or_default();
        if manager.next_interaction_allows_group {
            manager.allowed_groups = manager.allowed_groups.saturating_add(1);
        }
        manager.next_interaction_allows_group = false;
    }
}
