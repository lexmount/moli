//! Cleanup holds the exact owner request accepted before dispatch.

use super::*;
use moli_indexeddb::sqlite::service::OwnerClearRequest;

#[cfg(test)]
mod tests;

pub struct SqlBucketDeletion {
    store: SharedStorageBucketStore,
    identity: StorageBucketIdentity,
    clear: OwnerClearRequest,
}

#[derive(Debug)]
pub struct SqlBucketDeletionResult {
    pub result: std::result::Result<(), String>,
}

/// Prepare native cleanup; duplicate identities are checked on the worker.
pub fn prepare_sql_bucket_deletion(
    store: &SharedStorageBucketStore,
    identity: &StorageBucketIdentity,
) -> Result<Option<SqlBucketDeletion>> {
    let Some(manager) = &store.indexed_db_manager else {
        return Ok(None);
    };
    let sql = manager.lock().sqlite_service();
    let clear = sql.request_clear_owner(identity.indexed_db_storage_key().into_bytes())?;
    Ok(Some(SqlBucketDeletion {
        store: store.clone(),
        identity: identity.clone(),
        clear,
    }))
}

impl SqlBucketDeletion {
    pub fn locator(&self) -> StorageBucketLocator {
        self.identity.locator()
    }

    pub fn dispatch(
        self,
        completion: impl FnOnce(SqlBucketDeletionResult) + Send + 'static,
    ) -> std::result::Result<(), crate::StorageServiceDispatchError> {
        let Self {
            store,
            identity,
            clear,
        } = self;
        let token = store.service.admit()?;
        let cleanup = store.complete_deletion(identity, Some(clear));
        store.spawn(async move {
            let _token = token;
            let result = cleanup.await.map(|_| ()).map_err(|error| error.to_string());
            completion(SqlBucketDeletionResult { result });
        })
    }
}
