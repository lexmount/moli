//! V8 context adapter for the renderer-neutral Storage Bucket registry.

use crate::util::context_host_ptr_from_global_bridge;

pub use moli_storage_service::{
    SharedStorageBucketStore, StorageBucketCachePutOutcome, StorageBucketCacheQuery,
    StorageBucketCachedRequest, StorageBucketDurability, StorageBucketIdentity,
    StorageBucketQuotaOwner, storage_bucket_indexed_db_storage_key,
    storage_bucket_origin_allows_storage,
};
use moli_storage_service::{
    SharedStorageService, StorageBucketLocator, storage_bucket_quota_owner,
};

pub(crate) fn set_storage_bucket_store_for_context(
    context: v8::Local<'_, v8::Context>,
    store: Option<SharedStorageBucketStore>,
) {
    if let Some(store) = store {
        context.set_slot(std::rc::Rc::new(store));
    } else {
        context.remove_slot::<SharedStorageBucketStore>();
    }
}

pub(in crate::context_bootstrap) fn current_storage_bucket_storage_key(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<String> {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let active_child_handle = crate::native_bridge::active_child_window_handle(scope);
        let host = unsafe { &mut *host_ptr };
        return Some(
            host.active_storage_context(scope, active_child_handle)
                .storage_key()
                .serialized_storage_key(),
        );
    }
    crate::worker::worker_storage_key(scope).map(|storage_key| storage_key.serialized_storage_key())
}

pub(in crate::context_bootstrap) fn current_storage_bucket_store(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<SharedStorageBucketStore> {
    scope
        .get_current_context()
        .get_slot::<SharedStorageBucketStore>()
        .as_deref()
        .cloned()
}

pub(in crate::context_bootstrap) fn current_storage_bucket_service(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<SharedStorageService> {
    scope
        .get_current_context()
        .get_slot::<SharedStorageBucketStore>()
        .as_deref()
        .map(|store| store.storage_service())
}

pub(in crate::context_bootstrap) fn storage_bucket_quota_owner_for_locator(
    scope: &mut v8::PinScope<'_, '_>,
    locator: &StorageBucketLocator,
) -> Option<StorageBucketQuotaOwner> {
    let store = current_storage_bucket_store(scope)?;
    storage_bucket_quota_owner(&store, locator)
}
