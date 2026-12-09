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
    fn web_storage_area_slot(
        &mut self,
        owner: WindowExecutionContextOwner,
        kind: WebStorageAreaKind,
    ) -> &mut Option<WindowStorageArea> {
        let areas = self.web_storage_areas.entry(owner).or_default();
        match kind {
            WebStorageAreaKind::Local => &mut areas.local,
            WebStorageAreaKind::Session => &mut areas.session,
        }
    }

    pub(crate) fn retain_web_storage_area(
        &mut self,
        owner: WindowExecutionContextOwner,
        kind: WebStorageAreaKind,
        key: String,
        lease: WebStorageAreaLease,
    ) {
        *self.web_storage_area_slot(owner, kind) = Some(WindowStorageArea { key, _lease: lease });
    }

    pub(crate) fn ensure_web_storage_area(
        &mut self,
        owner: WindowExecutionContextOwner,
        kind: WebStorageAreaKind,
        store: &WebStorageStore,
        key: &str,
    ) -> Result<(), WebStorageMutationError> {
        let slot = self.web_storage_area_slot(owner, kind);
        if !slot.as_ref().is_some_and(|area| area.key == key) {
            *slot = Some(WindowStorageArea {
                key: key.to_owned(),
                _lease: store.lease_area(key)?,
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
