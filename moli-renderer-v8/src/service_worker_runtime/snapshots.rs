use url::Url;

use super::{
    ids::{ServiceWorkerRegistrationId, ServiceWorkerVersionId},
    matching::service_worker_scope_matches_url,
    registration::{ServiceWorkerNavigationPreloadState, ServiceWorkerUpdateViaCache},
    version::ServiceWorkerVersionLifecycleState,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceWorkerControlState {
    registration_id: ServiceWorkerRegistrationId,
    active_version_id: Option<ServiceWorkerVersionId>,
    active_version_state: &'static str,
    script_url: Url,
    scope_url: Url,
}

impl ServiceWorkerControlState {
    pub(super) fn new(
        registration_id: ServiceWorkerRegistrationId,
        active_version_id: Option<ServiceWorkerVersionId>,
        active_version_state: &'static str,
        script_url: Url,
        scope_url: Url,
    ) -> Self {
        Self {
            registration_id,
            active_version_id,
            active_version_state,
            script_url,
            scope_url,
        }
    }

    pub(crate) fn script_url(&self) -> &Url {
        &self.script_url
    }

    pub(crate) fn scope_url(&self) -> &Url {
        &self.scope_url
    }

    pub(crate) fn has_active_version(&self) -> bool {
        self.active_version_id.is_some()
    }

    pub(crate) fn active_version_id(&self) -> Option<ServiceWorkerVersionId> {
        self.active_version_id
    }

    pub(crate) fn active_version_state(&self) -> &'static str {
        self.active_version_state
    }

    pub(crate) fn controls_document(&self, document_url: &Url) -> bool {
        self.has_active_version() && service_worker_scope_matches_url(&self.scope_url, document_url)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServiceWorkerVersionSnapshot {
    version_id: ServiceWorkerVersionId,
    script_url: Url,
    state: ServiceWorkerVersionLifecycleState,
}

impl ServiceWorkerVersionSnapshot {
    pub(crate) fn new(
        version_id: ServiceWorkerVersionId,
        script_url: Url,
        state: ServiceWorkerVersionLifecycleState,
    ) -> Self {
        Self {
            version_id,
            script_url,
            state,
        }
    }

    pub(crate) fn version_id(&self) -> ServiceWorkerVersionId {
        self.version_id
    }

    pub(crate) fn script_url(&self) -> &Url {
        &self.script_url
    }

    pub(crate) fn state(&self) -> &'static str {
        self.state.as_str()
    }

    pub(crate) fn lifecycle_state(&self) -> ServiceWorkerVersionLifecycleState {
        self.state
    }

    pub(crate) fn set_lifecycle_state(&mut self, state: ServiceWorkerVersionLifecycleState) {
        self.state = state;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServiceWorkerRegistrationSnapshot {
    registration_id: ServiceWorkerRegistrationId,
    scope_url: Url,
    storage_key: String,
    update_via_cache: ServiceWorkerUpdateViaCache,
    navigation_preload_state: ServiceWorkerNavigationPreloadState,
    installing: Option<ServiceWorkerVersionSnapshot>,
    waiting: Option<ServiceWorkerVersionSnapshot>,
    active: Option<ServiceWorkerVersionSnapshot>,
}

/// A registration update captured by the owner and applied on one worker loop.
#[derive(Clone, Debug)]
pub(crate) struct ServiceWorkerRegistrationTask {
    pub(crate) registration: ServiceWorkerRegistrationSnapshot,
    pub(crate) events: Vec<crate::types::ServiceWorkerLifecycleClientEvent>,
}

impl ServiceWorkerRegistrationSnapshot {
    pub(super) fn new(
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        update_via_cache: ServiceWorkerUpdateViaCache,
        navigation_preload_state: ServiceWorkerNavigationPreloadState,
        installing: Option<ServiceWorkerVersionSnapshot>,
        waiting: Option<ServiceWorkerVersionSnapshot>,
        active: Option<ServiceWorkerVersionSnapshot>,
    ) -> Self {
        Self {
            registration_id,
            scope_url,
            storage_key,
            update_via_cache,
            navigation_preload_state,
            installing,
            waiting,
            active,
        }
    }

    #[cfg(test)]
    pub(crate) fn active_for_binding_test(scope_url: Url, script_url: Url) -> Self {
        let storage_key =
            super::jobs::ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&scope_url);
        Self::new(
            ServiceWorkerRegistrationId(1),
            scope_url,
            storage_key,
            ServiceWorkerUpdateViaCache::Imports,
            ServiceWorkerNavigationPreloadState::default(),
            None,
            None,
            Some(ServiceWorkerVersionSnapshot::new(
                ServiceWorkerVersionId(1),
                script_url,
                ServiceWorkerVersionLifecycleState::Activated,
            )),
        )
    }

    pub(crate) fn registration_id(&self) -> ServiceWorkerRegistrationId {
        self.registration_id
    }

    pub(crate) fn scope_url(&self) -> &Url {
        &self.scope_url
    }

    pub(crate) fn storage_key(&self) -> &str {
        &self.storage_key
    }

    pub(crate) fn update_via_cache(&self) -> ServiceWorkerUpdateViaCache {
        self.update_via_cache
    }

    #[cfg(test)]
    pub(crate) fn navigation_preload_state(&self) -> &ServiceWorkerNavigationPreloadState {
        &self.navigation_preload_state
    }

    pub(crate) fn installing(&self) -> Option<&ServiceWorkerVersionSnapshot> {
        self.installing.as_ref()
    }

    pub(crate) fn waiting(&self) -> Option<&ServiceWorkerVersionSnapshot> {
        self.waiting.as_ref()
    }

    pub(crate) fn active(&self) -> Option<&ServiceWorkerVersionSnapshot> {
        self.active.as_ref()
    }
}
