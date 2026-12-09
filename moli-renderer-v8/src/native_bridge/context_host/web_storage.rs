//! Retain only the storage areas used by a live Window. Accepted writeback
//! retains dirty areas independently until their SQLite transaction finishes.
use super::{PageScriptHost, WindowExecutionContextOwner};
use moli_web_storage::{
    WebStorageAreaKind, WebStorageAreaLease, WebStorageMutationError, WebStorageStore,
};

struct WindowStorageArea {
    key: String,
    _lease: WebStorageAreaLease,
}

#[derive(Default)]
pub(super) struct WindowStorageAreas {
    local: Option<WindowStorageArea>,
    session: Option<WindowStorageArea>,
}

impl PageScriptHost {
    pub(crate) fn retain_initial_session_storage_area(
        &mut self,
        owner: WindowExecutionContextOwner,
        key: String,
        lease: WebStorageAreaLease,
    ) {
        self.web_storage_areas.entry(owner).or_default().session =
            Some(WindowStorageArea { key, _lease: lease });
    }

    pub(crate) fn ensure_web_storage_area(
        &mut self,
        owner: WindowExecutionContextOwner,
        kind: WebStorageAreaKind,
        store: &WebStorageStore,
        key: &str,
    ) -> Result<(), WebStorageMutationError> {
        let areas = self.web_storage_areas.entry(owner).or_default();
        let slot = match kind {
            WebStorageAreaKind::Local => &mut areas.local,
            WebStorageAreaKind::Session => &mut areas.session,
        };
        if !slot.as_ref().is_some_and(|area| area.key == key) {
            *slot = store.lease_area(key)?.map(|lease| WindowStorageArea {
                key: key.to_owned(),
                _lease: lease,
            });
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn local_storage_area_count_for_test(&self) -> usize {
        self.web_storage_areas
            .values()
            .filter(|areas| areas.local.is_some())
            .count()
    }
}
