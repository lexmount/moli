//! Storage work accepted by a Window or Worker and settled on its owning sequence.

use moli_storage_service::{
    CacheStorageResult, SqlBucketOperationResult, StorageBucketLocator, StorageOpfsWritableLease,
};

use crate::{
    opfs_owner_tasks::{
        OpfsDirectoryIteratorRegistry, OpfsHandleAccessContext, OpfsHandleMutationGuard,
    },
    opfs_task_result::OpfsTaskResult,
};

#[derive(Debug)]
pub(crate) enum StorageTaskResult {
    Preload(Result<(), crate::runtime::ServiceWorkerNavigationPreloadStateError>),
    Opfs(OpfsTaskResult),
    CacheStorage(Result<CacheStorageResult, String>),
    StorageBucket(SqlBucketOperationResult),
}

impl From<OpfsTaskResult> for StorageTaskResult {
    fn from(result: OpfsTaskResult) -> Self {
        Self::Opfs(result)
    }
}

pub(crate) struct PendingStorageTask {
    pub(crate) locator: StorageBucketLocator,
    pub(crate) handle_access: Option<OpfsHandleAccessContext>,
    pub(crate) settlement: StorageTaskSettlement,
}

impl PendingStorageTask {
    pub(crate) fn promise(
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        locator: StorageBucketLocator,
        handle_access: Option<OpfsHandleAccessContext>,
        writable_cleanup: Option<StorageOpfsWritableLease>,
    ) -> Self {
        Self {
            locator,
            handle_access,
            settlement: StorageTaskSettlement::Promise {
                resolver: v8::Global::new(scope, resolver),
                writable_cleanup,
            },
        }
    }
}

pub(crate) enum StorageTaskSettlement {
    Promise {
        resolver: v8::Global<v8::PromiseResolver>,
        // Retiring a pending write must abort its temporary writer even if it
        // is still waiting for input or quota.
        writable_cleanup: Option<StorageOpfsWritableLease>,
    },
    Move {
        resolver: v8::Global<v8::PromiseResolver>,
        handle: v8::Global<v8::Object>,
        mutation: OpfsHandleMutationGuard,
    },
    DirectoryIterator {
        registry: OpfsDirectoryIteratorRegistry,
        iterator_id: u32,
        keep_alive: v8::Global<v8::Object>,
    },
}
