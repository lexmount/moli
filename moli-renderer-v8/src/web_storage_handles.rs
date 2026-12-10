use std::{fmt, sync::Arc};

use moli_web_storage::SharedWebStorageStore;

/// Web Storage state installed into one renderer page environment.
///
/// This type is intentionally independent from the network `ResourceRequestClient`.
/// `localStorage` belongs to the storage partition and `sessionStorage`
/// belongs to the browsing context; rebuilding the network backend must not
/// replace either store.
#[derive(Clone)]
pub struct RendererWebStorageHandles {
    local_storage: SharedWebStorageStore,
    session_storage: SharedWebStorageStore,
}

impl RendererWebStorageHandles {
    pub fn new(
        local_storage: SharedWebStorageStore,
        session_storage: SharedWebStorageStore,
    ) -> Self {
        Self {
            local_storage,
            session_storage,
        }
    }

    #[cfg(test)]
    pub(crate) fn ephemeral() -> Self {
        let local_storage = moli_web_storage::new_test_web_storage_store();
        let session_storage = local_storage.create_session_namespace();
        Self::new(local_storage, session_storage)
    }

    pub fn local_storage(&self) -> SharedWebStorageStore {
        self.local_storage.clone()
    }

    pub fn session_storage(&self) -> SharedWebStorageStore {
        self.session_storage.clone()
    }

    pub fn shares_local_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.local_storage, &other.local_storage)
    }

    pub fn shares_session_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.session_storage, &other.session_storage)
    }
}

impl fmt::Debug for RendererWebStorageHandles {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RendererWebStorageHandles")
            .field(
                "local_storage_strong_count",
                &Arc::strong_count(&self.local_storage),
            )
            .field(
                "session_storage_strong_count",
                &Arc::strong_count(&self.session_storage),
            )
            .finish()
    }
}
