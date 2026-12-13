use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, Weak},
};

use crate::{SharedStorageService, StorageBucketId, StorageBucketLocator, StorageService};
use anyhow::{Context, Result, anyhow, bail};
use moli_crypto::sha256_hex;
use moli_indexeddb::IndexedDbManager;
mod database;
mod deletion;
pub(crate) mod indexed_db;
mod maintenance;
mod opfs;
use database::{BucketDatabase, BucketOptions};
pub use deletion::{SqlBucketDeletion, SqlBucketDeletionResult, prepare_sql_bucket_deletion};
pub use maintenance::{
    SqlBucketMaintenance, SqlBucketOperation, SqlBucketOperationResult, SqlBucketOperationValue,
    prepare_sql_bucket_maintenance,
};
use moli_storage_key::storage_key_prefix_for_origin;
use parking_lot::Mutex;
use rusqlite::params;
use serde::{Deserialize, Serialize};

mod cache;
mod cache_migration;
#[cfg(test)]
mod fault_injection;
#[cfg(test)]
mod metadata_tests;
#[cfg(any(test, feature = "test-support"))]
mod testing;
pub use cache::{
    CacheStorageBucket, CacheStorageCache, CacheStorageClient, CacheStorageOperation,
    CacheStorageRequest, CacheStorageResponse, CacheStorageResult, CacheStorageWrite,
};
use cache_migration::LegacyCacheLayout;

const STORAGE_BUCKETS_JSON_VERSION: u32 = 5;
pub const DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES: u64 = 1_073_741_824;
pub const IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME: &str = "\0moli-implicit-default";

pub type SharedStorageBucketIndexedDbManager = Arc<Mutex<IndexedDbManager>>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageBucketDurability {
    #[default]
    Relaxed,
    Strict,
}

impl StorageBucketDurability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relaxed => "relaxed",
            Self::Strict => "strict",
        }
    }
}

#[derive(Debug, Default)]
struct LegacyBucketSnapshot {
    origins: BTreeMap<String, BTreeMap<String, StorageBucketMetadata>>,
    pending_deletions: Vec<StorageBucketIdentity>,
    next_bucket_id: u64,
}

/// Exact persistent identity of one materialized storage-bucket record.
///
/// The record is safe to carry outside the bucket metadata mutex. A web-visible
/// name can be reused after deletion, but the persistent bucket id cannot, so
/// asynchronous handles and deletion cleanup can both authorize work against
/// the exact record they captured.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBucketIdentity {
    storage_key: String,
    name: String,
    bucket_id: StorageBucketId,
    // Residency belongs to this partition, never to serialized identity.
    #[serde(skip)]
    lease: OnceLock<Arc<BucketLease>>,
}

impl PartialEq for StorageBucketIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.bucket_id == other.bucket_id
            && self.storage_key == other.storage_key
            && self.name == other.name
    }
}
impl Eq for StorageBucketIdentity {}

pub(super) type ActiveBuckets = Mutex<std::collections::HashMap<StorageBucketId, ActiveBucket>>;

#[derive(Debug)]
pub(super) struct ActiveBucket {
    pub(super) storage_key: String,
    // A deserialized OPFS wrapper can exist before its first catalog
    // lookup. Its lease pins residency but grants no access by itself.
    pub(super) metadata: Option<(String, BucketRecord)>,
    lease: Weak<BucketLease>,
}

/// Pins a bucket's metadata for live handles. Revocation still takes effect immediately.
#[derive(Debug)]
pub struct BucketLease {
    id: StorageBucketId,
    buckets: Weak<ActiveBuckets>,
}

impl PartialEq for BucketLease {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for BucketLease {}

impl Drop for BucketLease {
    fn drop(&mut self) {
        if let Some(buckets) = self.buckets.upgrade() {
            let mut active = buckets.lock();
            // SQL can already have reactivated the same durable identity.
            if active
                .get(&self.id)
                .is_some_and(|entry| std::ptr::eq(entry.lease.as_ptr(), self))
            {
                active.remove(&self.id);
            }
        }
    }
}

impl StorageBucketIdentity {
    pub fn new(storage_key: &str, name: &str, bucket_id: StorageBucketId) -> Self {
        Self {
            storage_key: storage_key.to_owned(),
            name: name.to_owned(),
            bucket_id,
            lease: OnceLock::new(),
        }
    }

    pub fn storage_key(&self) -> &str {
        &self.storage_key
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn bucket_id(&self) -> StorageBucketId {
        self.bucket_id
    }

    pub fn locator(&self) -> StorageBucketLocator {
        StorageBucketLocator::named(self.storage_key.clone(), self.bucket_id)
    }

    pub fn indexed_db_storage_key(&self) -> String {
        storage_bucket_indexed_db_storage_key(&self.storage_key, self.bucket_id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BucketRecord {
    pub expires: Option<f64>,
    pub durability: StorageBucketDurability,
    pub quota: Option<u64>,
    pub persisted: bool,
}

impl BucketRecord {
    pub(crate) fn is_live(&self) -> bool {
        self.expires
            .is_none_or(|expires| expires > storage_bucket_current_unix_ms())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketMetadata {
    bucket_id: Option<StorageBucketId>,
    expires: Option<f64>,
    #[serde(default)]
    durability: StorageBucketDurability,
    quota: Option<u64>,
    #[serde(default)]
    persisted: bool,
}

impl StorageBucketMetadata {
    fn record(&self) -> BucketRecord {
        BucketRecord {
            expires: self.expires,
            durability: self.durability,
            quota: self.quota,
            persisted: self.persisted,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub use moli_fetch_types::FetchResponse as StorageBucketCachedResponse;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageBucketCachedRequest {
    pub method: String,
    pub headers: Vec<(String, String)>,
}

impl Default for StorageBucketCachedRequest {
    fn default() -> Self {
        Self {
            method: "GET".to_owned(),
            headers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageBucketCacheQuery {
    pub request_url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub ignore_search: bool,
    pub ignore_method: bool,
    pub ignore_vary: bool,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct StorageBucketCacheMatch {
    pub request_url: String,
    pub request: StorageBucketCachedRequest,
    pub response: StorageBucketCachedResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StorageBucketCacheId(u64);

impl StorageBucketCacheId {
    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn from_raw(value: u64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct StorageBucketCacheEntry {
    usage_bytes: u64,
    request: StorageBucketCachedRequest,
    response: StorageBucketCachedResponse,
    insertion_order: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBucketCachePutOutcome {
    Stored,
    Stale,
    QuotaExceeded { quota: u64, requested: u64 },
}

#[derive(Debug)]
pub struct StorageBucketRegistry {
    database: BucketDatabase,
    reopening: Vec<(StorageBucketIdentity, tokio::sync::oneshot::Receiver<()>)>,
    #[cfg(any(test, feature = "test-support"))]
    cache: testing::FixtureCache,
    storage_service: SharedStorageService,
}

pub type SharedStorageBucketRegistry = Arc<StorageBucketRegistryHandle>;

type StoreDatabase<S> = moli_sqlite::Database<anyhow::Error, S>;

pub struct StorageBucketRegistryHandle {
    runtime: moli_sqlite::RuntimeHandle,
    database: StoreDatabase<StorageBucketRegistry>,
    cache: StoreDatabase<cache::CacheRegistry>,
    changes: maintenance::PendingBucketChanges,
    indexed_db_manager: Option<SharedStorageBucketIndexedDbManager>,
    service: SharedStorageService,
    cache_write_gate: Arc<cache::CacheWriteGate>,
}

impl std::fmt::Debug for StorageBucketRegistryHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageBucketRegistryHandle")
            .field(
                "indexed_db_manager_attached",
                &self.indexed_db_manager.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl StorageBucketRegistryHandle {
    #[cfg(any(test, feature = "test-support"))]
    pub fn lock(&self) -> impl std::ops::DerefMut<Target = StorageBucketRegistry> + use<> {
        testing::borrow(self)
    }

    // A writer admitted later still needs one reply if shutdown won the race.
    fn submit_sql<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut StorageBucketRegistry) -> Result<T> + Send + 'static,
        finish: impl FnOnce(Result<T>) + Send + 'static,
    ) {
        Self::submit(&self.database, operation, finish);
    }

    fn submit_cache<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut cache::CacheRegistry) -> Result<T> + Send + 'static,
        finish: impl FnOnce(Result<T>) + Send + 'static,
    ) {
        Self::submit(&self.cache, operation, finish);
    }

    fn submit<S: Send + 'static, T: Send + 'static>(
        database: &StoreDatabase<S>,
        operation: impl FnOnce(&mut S) -> Result<T> + Send + 'static,
        finish: impl FnOnce(Result<T>) + Send + 'static,
    ) {
        let reply = Arc::new(Mutex::new(Some(finish)));
        let accepted = reply.clone();
        if let Err(error) = database.submit(None, operation, move |result| {
            let finish = accepted.lock().take().expect("SQL reply");
            finish(result);
        }) {
            let finish = reply.lock().take().expect("SQL admission failed");
            finish(Err(error.into()));
        }
    }

    // A SQL turn that needs cleanup hands off its token before returning the
    // slot. Children of accepted work (notably first-open recovery) may still
    // join a closed tracker until their parent has released its own token.
    fn spawn(
        &self,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), crate::StorageServiceDispatchError> {
        self.runtime
            .spawn(work)
            .map_err(|_| crate::StorageServiceDispatchError::QueueClosed)
    }

    fn join_coordination(&self) -> Result<()> {
        let tasks = self.service.coordination.clone();
        self.runtime.wait(async move { tasks.wait().await })?;
        Ok(())
    }

    /// Producers have stopped. Fence accepted SQL and OPFS turns before
    /// waiting for the work they can start, with IndexedDB still available.
    pub fn drain_before_indexed_db_shutdown(&self) -> Result<()> {
        if self.runtime.is_current() || self.service.opfs.is_worker_thread() {
            return Err(crate::StorageServiceDispatchError::ReentrantDrain.into());
        }
        let sql = self.database.drain().map_err(anyhow::Error::from);
        self.service.coordination.close();
        let io = self.service.opfs.drain().map_err(anyhow::Error::from);
        sql.and(io).and(self.join_coordination())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn wait_for_cleanup(&self) -> Result<()> {
        self.service.coordination.close();
        let result = self.join_coordination();
        self.service.coordination.reopen();
        result
    }

    /// Synchronous bridge for native storage workers and profile management.
    /// The caller never holds a registry lock while waiting for the SQL turn.
    fn execute<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut StorageBucketRegistry) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.database.execute_blocking(None, operation)
    }

    pub fn storage_service(&self) -> SharedStorageService {
        self.service.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn usage_for_origin(
        self: &Arc<Self>,
        storage_key: &str,
    ) -> Result<(Vec<StorageBucketIdentity>, u64)> {
        let store = self.clone();
        let key = storage_key.to_owned();
        self.runtime
            .wait(async move { store.usage_for_origin_async(&key).await })?
    }

    pub async fn usage_for_origin_async(
        &self,
        storage_key: &str,
    ) -> Result<(Vec<StorageBucketIdentity>, u64)> {
        let key = storage_key.to_owned();
        let (identities, ids) = self
            .database
            .execute(move |registry| {
                let mut identities = registry
                    .database
                    .identities("storage_key = ?1 AND deleted = 0", [&key])?;
                let ids = identities
                    .iter()
                    .map(StorageBucketIdentity::bucket_id)
                    .collect::<Vec<_>>();
                identities.retain(|id| id.name() != IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME);
                Ok((identities, ids))
            })
            .await?;
        let usage = if ids.is_empty() {
            0
        } else {
            self.cache
                .execute_or(Some(0), move |registry| registry.database.total_usage(&ids))
                .await?
        };
        Ok((identities, usage))
    }

    pub fn clear_origin(&self, storage_key: &str) -> Result<Vec<StorageBucketIdentity>> {
        let key = storage_key.to_owned();
        self.execute(move |registry| registry.clear_origin(&key))
    }

    pub fn clear_origin_areas(&self, origin: &str) -> Result<Vec<StorageBucketIdentity>> {
        let origin = origin.to_owned();
        self.execute(move |registry| registry.clear_origin_areas(&origin))
    }

    pub fn close(&self) -> Result<()> {
        let cache = self.cache.close_state(|registry| registry.database.close());
        cache.and(self.database.close_state(StorageBucketRegistry::close))
    }
}

/// Compatibility alias retained while renderer call sites migrate to the
/// renderer-neutral registry name.
pub type StorageBucketStore = StorageBucketRegistry;

/// Compatibility alias retained for the existing partition propagation API.
pub type SharedStorageBucketStore = SharedStorageBucketRegistry;

#[derive(Clone)]
pub struct StorageBucketQuotaOwner {
    _lease: Option<Arc<BucketLease>>,
    locator: StorageBucketLocator,
    store: SharedStorageBucketStore,
    storage_service: SharedStorageService,
}

/// Committed usage attributed to one default or named storage bucket.
///
/// This deliberately excludes transient OPFS writer reservations. Estimates
/// report committed bytes, while quota checks below use the conservative OPFS
/// quota usage which also accounts for in-flight growth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageBucketUsageSnapshot {
    pub quota: u64,
    pub indexed_db: u64,
    pub cache_storage: u64,
    pub opfs: u64,
}

impl StorageBucketUsageSnapshot {
    pub fn total(self) -> u64 {
        self.indexed_db
            .saturating_add(self.cache_storage)
            .saturating_add(self.opfs)
    }
}

impl StorageBucketQuotaOwner {
    #[cfg(any(test, feature = "test-support"))]
    pub fn reserve_commit(&self) -> crate::StorageQuotaReservation {
        self.storage_service.reserve_quota_commit(&self.locator)
    }

    async fn quota_and_non_cache_usage(&self) -> Result<(u64, u64)> {
        let (quota, _) = self.bucket_quota().await?;
        let indexed_db = self.indexed_db_usage().await?;
        let opfs = self
            .storage_service
            .opfs_quota_usage_async(&self.locator)
            .await?;
        Ok((quota, indexed_db.saturating_add(opfs)))
    }

    async fn quota_and_non_indexed_db_usage(&self) -> Result<(u64, u64)> {
        let (quota, cache) = self.quota_and_cache_usage().await?;
        let opfs = self
            .storage_service
            .opfs_quota_usage_async(&self.locator)
            .await?;
        Ok((quota, cache.saturating_add(opfs)))
    }

    async fn max_opfs_usage(&self) -> Result<u64> {
        let (quota, cache) = self.quota_and_cache_usage().await?;
        let indexed_db = self.indexed_db_usage().await?;
        Ok(quota.saturating_sub(cache.saturating_add(indexed_db)))
    }

    async fn usage_snapshot(self) -> Result<StorageBucketUsageSnapshot> {
        let (quota, cache_storage) = self.quota_and_cache_usage().await?;
        let indexed_db = self.indexed_db_usage().await?;
        let opfs = self.storage_service.opfs_usage_async(&self.locator).await?;
        Ok(StorageBucketUsageSnapshot {
            quota,
            indexed_db,
            cache_storage,
            opfs,
        })
    }

    async fn bucket_quota(&self) -> Result<(u64, Option<StorageBucketId>)> {
        let locator = self.locator.clone();
        self.store
            .database
            .execute(move |registry| registry.quota_for_locator(&locator))
            .await
    }

    async fn quota_and_cache_usage(&self) -> Result<(u64, u64)> {
        let (quota, id) = self.bucket_quota().await?;
        let usage = match id {
            None => 0,
            Some(id) => {
                self.store
                    .cache
                    .execute_or(Some(0), move |registry| registry.database.cache_usage(id))
                    .await?
            }
        };
        Ok((quota, usage))
    }

    fn indexed_db_key(&self) -> String {
        match &self.locator {
            StorageBucketLocator::Default { storage_key } => storage_key.clone(),
            StorageBucketLocator::Named {
                storage_key,
                bucket_id,
            } => storage_bucket_indexed_db_storage_key(storage_key, *bucket_id),
        }
    }

    async fn indexed_db_usage(&self) -> Result<u64> {
        let Some(manager) = &self.store.indexed_db_manager else {
            return Ok(0);
        };
        let sql = manager.lock().sqlite_service();
        Ok(sql
            .owner_usage_bytes_async(self.indexed_db_key().as_bytes())
            .await?)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketsJson {
    #[serde(default = "default_next_bucket_id")]
    next_bucket_id: u64,
    #[serde(default)]
    cache_paths_use_bucket_ids: bool,
    #[serde(default)]
    pending_deletions: Vec<StorageBucketIdentity>,
    origins: BTreeMap<String, BTreeMap<String, StorageBucketMetadata>>,
}

const fn default_next_bucket_id() -> u64 {
    1
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketsV1Json {
    origins: BTreeMap<String, Vec<String>>,
}

#[cfg(any(test, feature = "test-support"))]
pub fn new_test_storage_bucket_store(
    indexed_db_manager: Option<&SharedStorageBucketIndexedDbManager>,
) -> SharedStorageBucketStore {
    test_bucket_store(StorageService::in_memory_for_test(), indexed_db_manager)
}

#[cfg(any(test, feature = "test-support"))]
fn test_bucket_store(
    service: SharedStorageService,
    indexed_db_manager: Option<&SharedStorageBucketIndexedDbManager>,
) -> SharedStorageBucketStore {
    let database = moli_sqlite::Database::from_state(
        test_runtime(),
        StorageBucketRegistry::in_memory_for_test(service.clone()),
    );
    Arc::new(StorageBucketRegistryHandle {
        runtime: test_runtime(),
        cache: moli_sqlite::Database::from_state(
            test_runtime(),
            cache::CacheRegistry::memory(service.clone()),
        ),
        database,
        service,
        indexed_db_manager: indexed_db_manager.cloned(),
        cache_write_gate: Default::default(),
        changes: Default::default(),
    })
}

#[cfg(any(test, feature = "test-support"))]
fn test_runtime() -> moli_sqlite::RuntimeHandle {
    static RUNTIME: std::sync::OnceLock<moli_sqlite::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| moli_sqlite::Runtime::new().expect("bucket fixture runtime"))
        .handle()
}

#[cfg(any(test, feature = "test-support"))]
pub fn new_test_sqlite_storage_bucket_store(
    path: impl AsRef<Path>,
    cache_storage_root: Option<&Path>,
    indexed_db_manager: Option<&SharedStorageBucketIndexedDbManager>,
    storage_service: SharedStorageService,
) -> Result<SharedStorageBucketStore> {
    let store = bucket_store(
        path.as_ref(),
        cache_storage_root,
        indexed_db_manager.cloned(),
        storage_service,
        test_runtime(),
        false,
    );
    // Disk fixtures inspect completed startup cleanup immediately. Cross-store
    // deletion runs asynchronously and may need an initialized registry.
    store.execute(|_| Ok(()))?;
    store.wait_for_cleanup()?;
    Ok(store)
}

/// Construct the partition's metadata handle without opening its database.
pub fn new_partition_storage_bucket_store(
    path: &Path,
    cache_storage_root: Option<&Path>,
    indexed_db_manager: &SharedStorageBucketIndexedDbManager,
    storage_service: SharedStorageService,
    runtime: moli_sqlite::RuntimeHandle,
    fresh_partition: bool,
) -> SharedStorageBucketStore {
    bucket_store(
        path,
        cache_storage_root,
        Some(indexed_db_manager.clone()),
        storage_service,
        runtime,
        fresh_partition,
    )
}

fn bucket_store(
    path: &Path,
    cache_storage_root: Option<&Path>,
    indexed_db_manager: Option<SharedStorageBucketIndexedDbManager>,
    service: SharedStorageService,
    runtime: moli_sqlite::RuntimeHandle,
    fresh: bool,
) -> SharedStorageBucketStore {
    let path = path.with_extension("sqlite");
    let cache_root = cache_storage_root.map(Path::to_path_buf);
    Arc::new_cyclic(|weak: &std::sync::Weak<StorageBucketRegistryHandle>| {
        let owner = weak.clone();
        let cache = moli_sqlite::Database::deferred_with(
            runtime.clone(),
            path.with_extension("cache.sqlite"),
            BucketDatabase::CONNECTION_OPTIONS,
            fresh,
            move |connection| {
                let store = owner.upgrade().context("CacheStorage closed during open")?;
                Ok(cache::CacheRegistry::new(
                    database::CacheDatabase::open(connection)?,
                    store.storage_service(),
                    Arc::downgrade(&store),
                ))
            },
        );
        let weak = weak.clone();
        let database = moli_sqlite::Database::deferred_with(
            runtime.clone(),
            path.clone(),
            BucketDatabase::CONNECTION_OPTIONS,
            fresh,
            move |connection| {
                let store = weak
                    .upgrade()
                    .context("storage bucket store closed during open")?;
                let database =
                    initialize_bucket_database(connection, &path, cache_root.as_deref(), fresh)?;
                let mut registry = StorageBucketRegistry::new(database, store.storage_service());
                if !fresh {
                    registry.revoke(
                        "expires IS NOT NULL AND expires <= ?1",
                        params![storage_bucket_current_unix_ms()],
                    )?;
                    if store.indexed_db_manager.is_some() {
                        store.schedule_recovery(registry.pending_deletions_checked()?)?;
                    }
                }
                Ok(registry)
            },
        );
        StorageBucketRegistryHandle {
            runtime,
            database,
            cache,

            service,
            indexed_db_manager,
            cache_write_gate: Default::default(),
            changes: Default::default(),
        }
    })
}

impl StorageBucketRegistryHandle {
    // Cleanup can require quota, OPFS and IndexedDB. Never wait for those
    // services while the SQL initializer owns the connection.
    fn schedule_recovery(self: &Arc<Self>, pending: Vec<StorageBucketIdentity>) -> Result<()> {
        for identity in pending {
            let store = self.clone();
            let cleanup = self.service.coordination.track_future(async move {
                if let Err(error) = store.complete_deletion(identity, None).await {
                    tracing::warn!(%error, "could not finish a recovered storage bucket deletion");
                }
            });
            self.spawn(cleanup)?;
        }
        Ok(())
    }
}

pub fn storage_bucket_indexed_db_storage_key(
    storage_key: &str,
    bucket_id: StorageBucketId,
) -> String {
    format!(
        "bucket:v2:{}:{}",
        sha256_hex(storage_key.as_bytes()),
        bucket_id.get()
    )
}

pub fn storage_bucket_origin_allows_storage(origin: &str) -> bool {
    !moli_storage_key::serialized_storage_key_has_opaque_origin(origin)
}

pub fn storage_bucket_quota_owner(
    store: &SharedStorageBucketStore,
    locator: &StorageBucketLocator,
) -> Option<StorageBucketQuotaOwner> {
    // A named OPFS handle is activated on the catalog before
    // requesting quota. Creating the owner must never do a cold SQL lookup.
    store
        .service
        .opfs_bucket_is_active(locator)
        .then(|| StorageBucketQuotaOwner {
            _lease: store.service.bucket_lease(locator),
            locator: locator.clone(),
            store: store.clone(),
            storage_service: store.storage_service(),
        })
}

/// Clear every backend owned by one durable named-bucket tombstone, then
/// remove that exact tombstone.
///
/// The registry mutex is never held while OPFS or IndexedDB performs IO. A
/// repeated call is idempotent: once the tombstone has been finished, the old
/// identity cannot clear a same-name replacement bucket because bucket IDs are
/// never reused.
pub fn complete_storage_bucket_deletion(
    store: &SharedStorageBucketStore,
    identity: &StorageBucketIdentity,
) -> Result<bool> {
    let owner = store.clone();
    let identity = identity.clone();
    let token = store.service.admit()?;
    store.runtime.wait(async move {
        let _token = token;
        owner.complete_deletion(identity, None).await
    })?
}

impl StorageBucketRegistryHandle {
    fn complete_deletion(
        self: &Arc<Self>,
        identity: StorageBucketIdentity,
        prepared: Option<moli_indexeddb::sqlite::service::OwnerClearRequest>,
    ) -> impl Future<Output = Result<bool>> + Send + use<> {
        let store = self.clone();
        let locator = identity.locator();
        let quota = self.service.reserve_quota_commit_async(locator.clone());
        async move {
            let _quota = quota.await?;
            let target = identity.clone();
            if !store
                .database
                .execute(move |registry| registry.bucket_deletion_is_pending(&target))
                .await?
            {
                return Ok(false);
            }
            // Keep the durable tombstone and the same quota reservation until
            // every backend acknowledges this exact identity.
            let retired = identity.clone();
            store
                .cache
                .execute_or(Some(()), move |registry| {
                    registry.remove_retired_cache_storage(&retired)
                })
                .await?;
            let clear = match (prepared, &store.indexed_db_manager) {
                (Some(clear), _) => Some(clear),
                (None, Some(manager)) => Some(
                    manager
                        .lock()
                        .sqlite_service()
                        .request_clear_owner(identity.indexed_db_storage_key().into_bytes())?,
                ),
                (None, None) => None,
            };
            if let Some(clear) = clear {
                clear.execute_async().await?;
            }
            store.service.clear_opfs_bucket_async(&locator).await?;
            store
                .database
                .execute(move |registry| registry.finish_bucket_deletion(&identity))
                .await
        }
    }
}

// Handle checks use the active identity and metadata only. An expired
// record remains visible here until the caller can schedule its cleanup.
impl StorageService {
    /// Keep a restored wrapper, its pending operations and its derived
    /// readers alive across SQL, OPFS and renderer completion. Only a
    /// successful catalog lookup may publish the associated metadata.
    pub fn retain_opfs_bucket(&self, locator: &StorageBucketLocator) -> Option<Arc<BucketLease>> {
        let id = locator.bucket_id()?;
        let mut active = self.active_buckets.lock();
        if let Some(entry) = active.get(&id) {
            if entry.storage_key != locator.storage_key() {
                return None;
            }
            if let Some(lease) = entry.lease.upgrade() {
                return Some(lease);
            }
        }
        let lease = Arc::new(BucketLease {
            id,
            buckets: Arc::downgrade(&self.active_buckets),
        });
        active.insert(
            id,
            ActiveBucket {
                storage_key: locator.storage_key().to_owned(),
                metadata: None,
                lease: Arc::downgrade(&lease),
            },
        );
        Some(lease)
    }

    // Publication is serialized with revocation on the catalog FIFO. Dropping
    // the last user only evicts metadata. Deletion invalidates all users.
    fn activate(&self, identity: &StorageBucketIdentity, record: BucketRecord) {
        let id = identity.bucket_id;
        let mut active = self.active_buckets.lock();
        let lease = identity.lease.get_or_init(|| {
            active
                .get(&id)
                .filter(|entry| entry.storage_key == identity.storage_key)
                .and_then(|entry| entry.lease.upgrade())
                .unwrap_or_else(|| {
                    Arc::new(BucketLease {
                        id,
                        buckets: Arc::downgrade(&self.active_buckets),
                    })
                })
        });
        active.insert(
            id,
            ActiveBucket {
                storage_key: identity.storage_key.clone(),
                metadata: Some((identity.name.clone(), record)),
                lease: Arc::downgrade(lease),
            },
        );
    }

    fn bucket_lease(&self, locator: &StorageBucketLocator) -> Option<Arc<BucketLease>> {
        let StorageBucketLocator::Named {
            storage_key,
            bucket_id,
        } = locator
        else {
            return None;
        };
        self.active_buckets
            .lock()
            .get(bucket_id)
            .filter(|entry| {
                entry.storage_key == *storage_key
                    && entry
                        .metadata
                        .as_ref()
                        .is_some_and(|(_, record)| record.is_live())
            })
            .and_then(|entry| entry.lease.upgrade())
    }

    fn record_for_identity(&self, identity: &StorageBucketIdentity) -> Option<BucketRecord> {
        self.active_buckets
            .lock()
            .get(&identity.bucket_id())
            .filter(|entry| entry.storage_key == identity.storage_key)
            .and_then(|entry| entry.metadata.as_ref())
            .filter(|(name, _)| *name == identity.name)
            .map(|(_, record)| *record)
    }

    pub fn bucket_locator_for_identity(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Option<StorageBucketLocator> {
        self.record_for_identity(identity)
            .map(|_| identity.locator())
    }

    pub fn bucket_identity_is_live(&self, identity: &StorageBucketIdentity) -> bool {
        self.record_for_identity(identity)
            .is_some_and(|record| record.is_live())
    }

    pub fn bucket_expires_for_identity(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Option<Option<f64>> {
        self.record_for_identity(identity)
            .map(|metadata| metadata.expires)
    }

    pub fn bucket_durability_for_identity(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Option<StorageBucketDurability> {
        self.record_for_identity(identity)
            .map(|metadata| metadata.durability)
    }

    pub fn bucket_persisted_for_identity(&self, identity: &StorageBucketIdentity) -> Option<bool> {
        self.record_for_identity(identity)
            .map(|metadata| metadata.persisted)
    }
}

#[cfg(test)]
impl Default for StorageBucketRegistry {
    fn default() -> Self {
        let service = StorageService::in_memory_for_test();
        let mut registry = Self::in_memory_for_test(service.clone());
        registry.cache.0 = Some(Box::new(Box::new(cache::CacheRegistry::memory(service))));
        registry
    }
}

impl StorageBucketRegistry {
    #[cfg(any(test, feature = "test-support"))]
    fn in_memory_for_test(storage_service: SharedStorageService) -> Self {
        Self::new(
            BucketDatabase::open_memory_for_test().expect("initialize test bucket SQLite"),
            storage_service,
        )
    }

    fn new(database: BucketDatabase, storage_service: SharedStorageService) -> Self {
        Self {
            database,
            reopening: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            cache: Default::default(),
            storage_service,
        }
    }

    fn close(self) -> Result<()> {
        self.storage_service.active_buckets.lock().clear();
        self.database.close()
    }

    fn read_named_bucket(
        &self,
        storage_key: &str,
        bucket_id: StorageBucketId,
    ) -> Result<Option<(StorageBucketIdentity, BucketRecord)>> {
        Ok(self
            .database
            .by_id(bucket_id)?
            .filter(|(identity, record)| identity.storage_key() == storage_key && record.is_live()))
    }

    fn live_named_record(
        &self,
        storage_key: &str,
        bucket_id: StorageBucketId,
    ) -> Result<Option<BucketRecord>> {
        let active = self
            .storage_service
            .active_bucket_record(storage_key, bucket_id);
        Ok(match active {
            Some(record) => record.is_live().then_some(record),
            None => self
                .read_named_bucket(storage_key, bucket_id)?
                .map(|(_, record)| record),
        })
    }

    /// Admit a restored handle by its exact persistent locator. Call this on
    /// the storage worker when the partition has no active record for it.
    fn activate_opfs_bucket(
        &self,
        locator: &StorageBucketLocator,
    ) -> Result<Option<Arc<BucketLease>>> {
        let StorageBucketLocator::Named {
            storage_key,
            bucket_id,
        } = locator
        else {
            return Ok(None);
        };
        let Some((identity, record)) = self.read_named_bucket(storage_key, *bucket_id)? else {
            return Ok(None);
        };
        self.storage_service.activate(&identity, record);
        Ok(identity.lease.into_inner())
    }

    fn quota_for_locator(
        &self,
        locator: &StorageBucketLocator,
    ) -> Result<(u64, Option<StorageBucketId>)> {
        match locator {
            StorageBucketLocator::Default { storage_key } => {
                let id = self
                    .database
                    .by_name(storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)?
                    .map(|(id, _)| id);
                Ok((DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES, id))
            }
            StorageBucketLocator::Named {
                storage_key,
                bucket_id,
            } => {
                let record = self
                    .live_named_record(storage_key, *bucket_id)?
                    .context("StorageBucket quota owner is no longer live")?;
                Ok((
                    record.quota.unwrap_or(DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES),
                    Some(*bucket_id),
                ))
            }
        }
    }

    pub fn open_bucket(&mut self, origin: &str, name: &str) -> Result<StorageBucketIdentity> {
        self.open_bucket_with_expires(origin, name, None)
    }

    pub fn open_bucket_with_expires(
        &mut self,
        origin: &str,
        name: &str,
        expires: Option<f64>,
    ) -> Result<StorageBucketIdentity> {
        self.open_bucket_with_options(origin, name, expires, None, None, None)
    }

    pub fn open_bucket_with_options(
        &mut self,
        origin: &str,
        name: &str,
        expires: Option<f64>,
        durability: Option<StorageBucketDurability>,
        quota: Option<u64>,
        persisted: Option<bool>,
    ) -> Result<StorageBucketIdentity> {
        let (identity, record) = self.database.open_bucket(
            origin,
            name,
            BucketOptions {
                expires,
                durability,
                quota,
                persisted,
            },
        )?;
        self.storage_service.activate(&identity, record);
        Ok(identity)
    }

    pub fn keys(&self, origin: &str) -> Vec<String> {
        self.keys_checked(origin).unwrap_or_default()
    }

    fn keys_checked(&self, origin: &str) -> Result<Vec<String>> {
        Ok(self
            .bucket_identities_checked(origin)?
            .into_iter()
            .map(|identity| identity.name)
            .collect())
    }

    pub fn bucket_id(&self, origin: &str, name: &str) -> Option<StorageBucketId> {
        self.database
            .by_name(origin, name)
            .ok()
            .flatten()
            .map(|(id, _)| id)
    }

    pub fn bucket_identity(&self, storage_key: &str, name: &str) -> Option<StorageBucketIdentity> {
        self.bucket_id(storage_key, name)
            .map(|bucket_id| StorageBucketIdentity::new(storage_key, name, bucket_id))
    }

    pub fn bucket_locator(&self, storage_key: &str, name: &str) -> Option<StorageBucketLocator> {
        self.bucket_id(storage_key, name)
            .map(|bucket_id| StorageBucketLocator::named(storage_key, bucket_id))
    }

    pub fn bucket_identities(&self, storage_key: &str) -> Vec<StorageBucketIdentity> {
        self.bucket_identities_checked(storage_key)
            .unwrap_or_default()
    }

    pub fn bucket_identities_checked(
        &self,
        storage_key: &str,
    ) -> Result<Vec<StorageBucketIdentity>> {
        self.database.identities(
            "storage_key = ?1 AND name != ?2 AND deleted = 0",
            params![storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME],
        )
    }

    pub fn delete_bucket_if_expired(
        &mut self,
        origin: &str,
        name: &str,
        now_ms: f64,
    ) -> Result<Option<StorageBucketIdentity>> {
        Ok(self
            .revoke(
                "storage_key = ?1 AND name = ?2 AND (deleted = 1 OR expires <= ?3)",
                params![origin, name, now_ms],
            )?
            .into_iter()
            .next())
    }

    pub fn delete_expired_buckets(
        &mut self,
        origin: &str,
        now_ms: f64,
    ) -> Result<Vec<StorageBucketIdentity>> {
        self.revoke(
            "storage_key = ?1 AND (deleted = 1 OR expires <= ?2)",
            params![origin, now_ms],
        )
    }

    pub fn delete_bucket(
        &mut self,
        origin: &str,
        name: &str,
    ) -> Result<Option<StorageBucketIdentity>> {
        let identity = self
            .revoke("storage_key = ?1 AND name = ?2", params![origin, name])?
            .into_iter()
            .next();
        #[cfg(test)]
        if identity.is_some() {
            fault_injection::crash_if_armed(fault_injection::CrashPoint::BucketTombstoneDurable);
        }
        Ok(identity)
    }

    pub fn clear_origin(&mut self, origin: &str) -> Result<Vec<StorageBucketIdentity>> {
        self.revoke("storage_key = ?1", params![origin])
    }

    pub fn clear_origin_areas(&mut self, origin: &str) -> Result<Vec<StorageBucketIdentity>> {
        let prefix = storage_key_prefix_for_origin(origin);
        let mut upper = prefix.clone();
        upper.pop();
        upper.push('>');
        self.revoke(
            "storage_key >= ?1 AND storage_key < ?2",
            params![prefix, upper],
        )
    }

    fn revoke(
        &mut self,
        filter: &'static str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<StorageBucketIdentity>> {
        let identities = self.database.revoke(filter, values)?;
        // Publish revocation for every handle as soon as SQLite commits.
        {
            let mut active = self.storage_service.active_buckets.lock();
            for identity in &identities {
                active.remove(&identity.bucket_id());
            }
        }
        #[cfg(test)]
        if self.cache.0.is_some() {
            for identity in &identities {
                self.cache.remove_retired_cache_storage(identity)?;
            }
        }
        Ok(identities)
    }

    pub fn finish_bucket_deletion(&mut self, identity: &StorageBucketIdentity) -> Result<bool> {
        #[cfg(test)]
        fault_injection::crash_if_armed(fault_injection::CrashPoint::BucketCleanupComplete);
        let removed = self.database.finish_deletion(identity)?;
        #[cfg(test)]
        if removed {
            fault_injection::crash_if_armed(
                fault_injection::CrashPoint::BucketTombstoneRemovedDurable,
            );
        }
        Ok(removed)
    }

    pub fn pending_deletions(&self) -> Vec<StorageBucketIdentity> {
        self.pending_deletions_checked().unwrap_or_default()
    }

    fn pending_deletions_checked(&self) -> Result<Vec<StorageBucketIdentity>> {
        self.database.identities("deleted = 1", [])
    }

    fn bucket_deletion_is_pending(&self, identity: &StorageBucketIdentity) -> Result<bool> {
        Ok(!self
            .database
            .identities(
                "storage_key = ?1 AND name = ?2 AND id = ?3 AND deleted = 1",
                params![
                    identity.storage_key(),
                    identity.name(),
                    identity.bucket_id().get().to_be_bytes()
                ],
            )?
            .is_empty())
    }

    pub fn bucket_expires(&self, origin: &str, name: &str) -> Option<f64> {
        self.database
            .by_name(origin, name)
            .ok()
            .flatten()
            .and_then(|(_, record)| record.expires)
    }

    pub fn bucket_durability(&self, origin: &str, name: &str) -> Option<StorageBucketDurability> {
        self.database
            .by_name(origin, name)
            .ok()
            .flatten()
            .map(|(_, record)| record.durability)
    }

    pub fn bucket_quota(&self, origin: &str, name: &str) -> Option<Option<u64>> {
        self.database
            .by_name(origin, name)
            .ok()
            .flatten()
            .map(|(_, record)| record.quota)
    }

    pub fn bucket_persisted(&self, origin: &str, name: &str) -> Option<bool> {
        self.database
            .by_name(origin, name)
            .ok()
            .flatten()
            .map(|(_, record)| record.persisted)
    }

    #[cfg(test)]
    pub(crate) fn open_cache_for_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        cache_name: &str,
    ) -> Result<bool> {
        if self.check_cache_bucket(identity).is_err() {
            return Ok(false);
        }
        self.cache
            .database
            .cache_open(identity.bucket_id(), cache_name)?;
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn cache_names_for_identity(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Option<Vec<String>> {
        self.check_cache_bucket(identity).ok()?;
        self.cache.database.cache_names(identity.bucket_id()).ok()
    }

    #[cfg(test)]
    pub(crate) fn delete_cache_for_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        cache_name: &str,
    ) -> Result<Option<bool>> {
        if self.check_cache_bucket(identity).is_err() {
            return Ok(None);
        }
        let Some(id) = self
            .cache
            .database
            .cache_named(identity.bucket_id(), cache_name)?
        else {
            return Ok(Some(false));
        };
        let retired = self.cache.database.cache_delete(id)?;
        self.cache.reclaim_cache_bodies_after_commit(retired);
        Ok(Some(true))
    }

    #[cfg(test)]
    pub(crate) fn match_cache_entry_for_identity(
        &self,
        identity: &StorageBucketIdentity,
        cache: &str,
        request_url: &str,
    ) -> Option<Option<StorageBucketCachedResponse>> {
        self.match_cache_entries_for_identity(identity, cache, &test_cache_query(request_url))
            .map(|entries| entries.into_iter().next().map(|matched| matched.response))
    }

    #[cfg(test)]
    fn match_cache_entries_for_identity(
        &self,
        identity: &StorageBucketIdentity,
        cache: &str,
        query: &StorageBucketCacheQuery,
    ) -> Option<Vec<StorageBucketCacheMatch>> {
        self.check_cache_bucket(identity).ok()?;
        let cache = self
            .cache
            .database
            .cache_named(identity.bucket_id(), cache)
            .ok()??;
        cache::select_entries(&self.cache, cache, Some(query), usize::MAX)
            .ok()?
            .into_iter()
            .map(|entry| {
                let body = self
                    .cache
                    .database
                    .read_cache_body(entry.body, 0..entry.body_length)
                    .ok()?;
                Some(StorageBucketCacheMatch {
                    request_url: entry.request_url,
                    request: entry.request,
                    response: entry.head.with_body(body),
                })
            })
            .collect()
    }

    #[cfg(test)]
    fn cache_request_keys_for_identity(
        &self,
        identity: &StorageBucketIdentity,
        cache: &str,
    ) -> Option<Vec<String>> {
        self.check_cache_bucket(identity).ok()?;
        let cache = self
            .cache
            .database
            .cache_named(identity.bucket_id(), cache)
            .ok()??;
        Some(
            self.cache
                .database
                .cache_request_keys(cache)
                .ok()?
                .into_iter()
                .map(|request| request.url)
                .collect(),
        )
    }

    #[cfg(test)]
    fn delete_cache_entry_for_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        cache: &str,
        request_url: &str,
    ) -> Result<Option<bool>> {
        if self.check_cache_bucket(identity).is_err() {
            return Ok(None);
        }
        let Some(cache) = self
            .cache
            .database
            .cache_named(identity.bucket_id(), cache)?
        else {
            return Ok(None);
        };
        let entries = cache::select_entries(
            &self.cache,
            cache,
            Some(&test_cache_query(request_url)),
            usize::MAX,
        )?;
        let retired = self
            .cache
            .database
            .delete_cache_entries(entries.into_iter().map(|entry| entry.id))?;
        let deleted = !retired.is_empty();
        self.cache.reclaim_cache_bodies_after_commit(retired);
        Ok(Some(deleted))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cache_usage_for_identity(&self, identity: &StorageBucketIdentity) -> Option<u64> {
        // Estimates and quota reports include the committed entries of a live record.
        self.database
            .by_id(identity.bucket_id())
            .ok()?
            .filter(|(current, _)| current == identity)?;
        self.cache.database.cache_usage(identity.bucket_id()).ok()
    }

    pub fn set_bucket_expires(&mut self, origin: &str, name: &str, expires: f64) -> Result<()> {
        let Some((id, _)) = self.database.by_name(origin, name)? else {
            bail!("Storage bucket `{name}` does not exist for origin `{origin}`");
        };
        let identity = StorageBucketIdentity::new(origin, name, id);
        self.set_bucket_expires_for_identity(&identity, Some(expires))?;
        Ok(())
    }

    pub fn set_bucket_expires_for_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        expires: Option<f64>,
    ) -> Result<bool> {
        let updated = self.database.set_expires(identity, expires)?;
        if updated
            && let Some((_, record)) = self
                .storage_service
                .active_buckets
                .lock()
                .get_mut(&identity.bucket_id())
                .and_then(|entry| entry.metadata.as_mut())
        {
            record.expires = expires;
        }
        Ok(updated)
    }
}
#[cfg(test)]
fn test_cache_query(url: &str) -> StorageBucketCacheQuery {
    StorageBucketCacheQuery {
        request_url: url.to_owned(),
        method: "GET".to_owned(),
        headers: Vec::new(),
        ignore_search: false,
        ignore_method: false,
        ignore_vary: true,
    }
}

fn cache_request_key_without_fragment(request_key: &str) -> &str {
    request_key
        .split_once('#')
        .map_or(request_key, |(without_fragment, _)| without_fragment)
}

fn cache_request_key_without_search_or_fragment(request_key: &str) -> &str {
    cache_request_key_without_fragment(request_key)
        .split_once('?')
        .map_or_else(
            || cache_request_key_without_fragment(request_key),
            |(without_search, _)| without_search,
        )
}

fn cache_header_value(headers: &[(String, String)], target: &str) -> String {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(target))
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn storage_bucket_current_unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1_000.0)
        .unwrap_or(0.0)
}

fn initialize_bucket_database(
    connection: rusqlite::Connection,
    path: &Path,
    root: Option<&Path>,
    fresh: bool,
) -> Result<BucketDatabase> {
    let mut database = BucketDatabase::on_disk(connection, fresh)?;
    if fresh {
        return Ok(database);
    }

    let legacy_path = path.with_extension("json");
    let mut layout = None;
    if database.needs_import()? {
        let (snapshot, legacy_layout) = read_legacy_snapshot(&legacy_path)?;
        let records = snapshot.origins.iter().flat_map(|(storage_key, buckets)| {
            buckets.iter().map(|(name, metadata)| {
                (
                    StorageBucketIdentity::new(
                        storage_key,
                        name,
                        metadata.bucket_id.expect("import assigned all bucket IDs"),
                    ),
                    metadata.record(),
                )
            })
        });
        database.import(
            snapshot.next_bucket_id,
            records,
            snapshot.pending_deletions.iter().cloned(),
        )?;
        layout = Some(legacy_layout);
    }
    if let Some(root) = root {
        cache_migration::migrate(root, &mut database, path, || {
            layout.map_or_else(
                || read_legacy_snapshot(&legacy_path).map(|(_, layout)| layout),
                Ok,
            )
        })?;
    }
    Ok(database)
}

fn read_legacy_snapshot(path: &Path) -> Result<(LegacyBucketSnapshot, LegacyCacheLayout)> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((
                LegacyBucketSnapshot::default(),
                LegacyCacheLayout::default(),
            ));
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!("failed to read legacy bucket metadata `{}`", path.display())
            });
        }
    };
    let version = storage_buckets_json_version(&bytes, path)?;
    let (mut snapshot, cache_paths_use_bucket_ids) = match version {
        1 => {
            let json: StorageBucketsV1Json = serde_json::from_slice(&bytes)?;
            (
                LegacyBucketSnapshot {
                    origins: json
                        .origins
                        .into_iter()
                        .map(|(storage_key, names)| {
                            (
                                storage_key,
                                names
                                    .into_iter()
                                    .map(|name| (name, StorageBucketMetadata::default()))
                                    .collect(),
                            )
                        })
                        .collect(),
                    ..Default::default()
                },
                false,
            )
        }
        2..=STORAGE_BUCKETS_JSON_VERSION => {
            let json: StorageBucketsJson = serde_json::from_slice(&bytes).with_context(|| {
                format!("failed to parse storage bucket store `{}`", path.display())
            })?;
            (
                LegacyBucketSnapshot {
                    origins: json.origins,
                    pending_deletions: json.pending_deletions,
                    next_bucket_id: json.next_bucket_id,
                },
                version >= 5 && json.cache_paths_use_bucket_ids,
            )
        }
        _ => bail!(
            "unsupported legacy bucket metadata version {version} in `{}`",
            path.display()
        ),
    };
    snapshot.assign_missing_bucket_ids()?;
    let layout = LegacyCacheLayout {
        by_bucket_id: cache_paths_use_bucket_ids,
        shared_default: version <= 3,
    };
    Ok((snapshot, layout))
}

impl LegacyBucketSnapshot {
    fn assign_missing_bucket_ids(&mut self) -> Result<bool> {
        let mut next_bucket_id = self.next_bucket_id.max(1);
        let mut seen_bucket_ids = BTreeSet::new();
        let mut pending_slots = BTreeSet::new();
        for identity in &self.pending_deletions {
            if !pending_slots.insert((identity.storage_key.clone(), identity.name.clone())) {
                bail!(
                    "duplicate pending storage bucket deletion for `{}` / `{}`",
                    identity.storage_key,
                    identity.name
                );
            }
            if !seen_bucket_ids.insert(identity.bucket_id) {
                bail!(
                    "duplicate persistent storage bucket ID {}",
                    identity.bucket_id.get()
                );
            }
            let after_bucket_id = identity
                .bucket_id
                .get()
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            next_bucket_id = next_bucket_id.max(after_bucket_id);
        }
        for (storage_key, buckets) in &self.origins {
            for name in buckets.keys() {
                if pending_slots.contains(&(storage_key.clone(), name.clone())) {
                    bail!(
                        "storage bucket `{name}` is both live and pending deletion for `{storage_key}`"
                    );
                }
            }
        }
        for bucket_id in self
            .origins
            .values()
            .flat_map(|buckets| buckets.values())
            .filter_map(|metadata| metadata.bucket_id)
        {
            if !seen_bucket_ids.insert(bucket_id) {
                bail!("duplicate persistent storage bucket ID {}", bucket_id.get());
            }
            let after_bucket_id = bucket_id
                .get()
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            next_bucket_id = next_bucket_id.max(after_bucket_id);
        }

        let mut changed = self.next_bucket_id != next_bucket_id;
        for metadata in self
            .origins
            .values_mut()
            .flat_map(|buckets| buckets.values_mut())
        {
            if metadata.bucket_id.is_some() {
                continue;
            }
            let bucket_id = StorageBucketId::new(next_bucket_id)
                .context("storage bucket ID allocator produced the reserved zero ID")?;
            next_bucket_id = next_bucket_id
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            metadata.bucket_id = Some(bucket_id);
            changed = true;
        }
        if self.next_bucket_id != next_bucket_id {
            self.next_bucket_id = next_bucket_id;
            changed = true;
        }
        Ok(changed)
    }
}

fn storage_buckets_json_version(bytes: &[u8], path: &Path) -> Result<u32> {
    #[derive(Deserialize)]
    struct VersionOnly {
        version: u32,
    }

    let version: VersionOnly = serde_json::from_slice(bytes).with_context(|| {
        format!(
            "failed to parse storage bucket store version `{}`",
            path.display()
        )
    })?;
    Ok(version.version)
}

#[cfg(test)]
mod tests {
    fn opfs_limit(owner: &super::StorageBucketQuotaOwner) -> anyhow::Result<u64> {
        let owner = owner.clone();
        super::test_runtime().wait(async move { owner.max_opfs_usage().await })?
    }
    use std::{
        collections::BTreeMap,
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::{Path, PathBuf},
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };

    use anyhow::Result;
    use moli_indexeddb::{IndexedDbManager, Key, ObjectStoreOptions};
    use parking_lot::Mutex;

    use crate::{StorageBucketId, StorageBucketLocator, StorageService};

    use super::{
        DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME,
        SharedStorageBucketIndexedDbManager, StorageBucketCacheEntry, StorageBucketCachePutOutcome,
        StorageBucketCacheQuery, StorageBucketCachedRequest, StorageBucketCachedResponse,
        StorageBucketDurability, StorageBucketIdentity, StorageBucketRegistry,
        StorageBucketUsageSnapshot,
        cache_migration::{
            STORAGE_BUCKET_CACHE_JSON_VERSION, encode_storage_bucket_cache_component,
            legacy_storage_bucket_cache_bucket_dir, save_storage_bucket_cache_file,
            storage_bucket_cache_file_path, storage_bucket_cache_replacement_paths,
        },
        complete_storage_bucket_deletion,
        fault_injection::{CrashPoint, arm},
        new_test_sqlite_storage_bucket_store, storage_bucket_indexed_db_storage_key,
        storage_bucket_origin_allows_storage, storage_bucket_quota_owner,
    };

    fn new_indexed_db_manager(
        root: Option<PathBuf>,
    ) -> std::result::Result<SharedStorageBucketIndexedDbManager, String> {
        use moli_indexeddb::sqlite::service::{Service, ServiceConfig};
        let config = ServiceConfig::default();

        let service = match root {
            Some(path) => Service::on_disk(path, config).map_err(|error| error.to_string())?,
            None => Service::in_memory_for_test(config).map_err(|error| error.to_string())?,
        };
        Ok(Arc::new(Mutex::new(IndexedDbManager::with_sqlite_service(
            service,
        ))))
    }

    fn clear_indexed_db_origin(
        manager: &SharedStorageBucketIndexedDbManager,
        origin: &str,
    ) -> std::result::Result<(), String> {
        let service = manager.lock().sqlite_service();
        service
            .request_clear_owner(origin.as_bytes().to_vec())
            .and_then(|clear| clear.execute())
            .map_err(|error| error.to_string())
    }

    fn indexed_db_origin_usage_bytes(
        manager: &SharedStorageBucketIndexedDbManager,
        origin: &str,
    ) -> std::result::Result<u64, String> {
        manager
            .lock()
            .origin_usage_bytes(origin)
            .map_err(|error| error.to_string())
    }

    struct TempStorePath {
        path: PathBuf,
    }

    impl TempStorePath {
        fn new(name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "moli-storage-buckets-{name}-{}-{nonce}.json",
                std::process::id()
            ));
            Self { path }
        }

        fn open(&self, cache_root: Option<&Path>) -> Result<super::SharedStorageBucketStore> {
            new_test_sqlite_storage_bucket_store(
                &self.path,
                cache_root,
                None,
                StorageService::in_memory_for_test(),
            )
        }

        fn cache_root(&self) -> PathBuf {
            self.path.with_extension("cache-storage")
        }

        fn indexed_db_root(&self) -> PathBuf {
            self.path.with_extension("idb-lite")
        }

        fn opfs_root(&self) -> PathBuf {
            self.path.with_extension("opfs")
        }
    }

    fn test_now_ms() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_secs_f64()
            * 1_000.0
    }

    #[test]
    fn implicit_default_bucket_is_hidden_and_distinct_from_named_default() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let storage_key = "https://a.test";

        let implicit_identity =
            store.open_bucket(storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)?;
        let named_identity = store.open_bucket(storage_key, "default")?;

        assert_ne!(implicit_identity, named_identity);
        assert_eq!(store.keys(storage_key), vec!["default"]);
        assert_ne!(
            store.bucket_id(storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME),
            store.bucket_id(storage_key, "default")
        );
        Ok(())
    }

    fn seed_indexed_db_record(
        manager: &SharedStorageBucketIndexedDbManager,
        origin: &str,
    ) -> Result<()> {
        use moli_indexeddb::sqlite::service::{Command, CommandResult, Completion, DatabaseClient};
        use std::{sync::mpsc, time::Duration};
        fn receive(receiver: mpsc::Receiver<Completion>) -> Result<Completion> {
            let reply = receiver.recv_timeout(Duration::from_secs(10))?;
            if let Err(error) = &reply.result {
                return Err(anyhow::anyhow!(error.clone()));
            }
            Ok(reply)
        }
        fn execute(client: &DatabaseClient, command: Command) -> Result<()> {
            let (sender, receiver) = mpsc::channel();
            client.submit(command, move |reply| {
                let _ = sender.send(reply);
            })?;
            receive(receiver)?;
            Ok(())
        }
        let service = manager.lock().sqlite_service();
        let (sender, receiver) = mpsc::channel();
        let client = service.resolve(
            origin.as_bytes().to_vec(),
            "bucket-db".into(),
            move |reply| {
                let _ = sender.send(reply);
            },
        )?;
        receive(receiver)?;
        let (sender, receiver) = mpsc::channel();
        client.open_connection(Arc::new(|| {}), move |reply| {
            let _ = sender.send(reply);
        })?;
        let CommandResult::Connection(connection) = receive(receiver)?.result? else {
            return Err(anyhow::anyhow!("expected connection receipt"));
        };
        let transaction = client.allocate_transaction_handle()?;
        let (sender, receiver) = mpsc::channel();
        connection.begin_upgrade(transaction, 1, move |reply| {
            let _ = sender.send(reply);
        })?;
        receive(receiver)?;
        let sql_store_id = client.allocate_store_id().unwrap();
        execute(
            &client,
            Command::CreateStore {
                store: sql_store_id,
                transaction,
                name: "items".into(),
                options: ObjectStoreOptions::default(),
            },
        )?;
        execute(
            &client,
            Command::Write {
                transaction,
                store: sql_store_id,
                key: Some(Key::from("alpha")),
                value: b"record".to_vec().into(),
                indexes: vec![],
                add_only: false,
                quota: None,
            },
        )?;
        execute(
            &client,
            Command::Commit {
                transaction,
                quota: None,
            },
        )?;
        let (sender, receiver) = mpsc::channel();
        connection.close(move |result| {
            let _ = sender.send(result);
        })?;
        receiver.recv_timeout(Duration::from_secs(10))??;
        Ok(())
    }

    fn indexed_db_usage(
        manager: &SharedStorageBucketIndexedDbManager,
        origin: &str,
    ) -> Result<u64> {
        indexed_db_origin_usage_bytes(manager, origin).map_err(anyhow::Error::msg)
    }

    impl Drop for TempStorePath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
            let cache_root = self.cache_root();
            let _ = fs::remove_dir_all(&cache_root);
            let _ = fs::remove_dir_all(self.indexed_db_root());
            let _ = fs::remove_dir_all(self.path.with_extension("legacy-idb"));
            let _ = fs::remove_dir_all(self.opfs_root());
            if let Ok((next, previous)) = storage_bucket_cache_replacement_paths(&cache_root) {
                let _ = fs::remove_dir_all(next);
                let _ = fs::remove_dir_all(previous);
            }
        }
    }

    #[test]
    fn storage_buckets_reject_opaque_serialized_storage_keys() {
        assert!(!storage_bucket_origin_allows_storage("null"));
        assert!(!storage_bucket_origin_allows_storage(
            "storage-key:v1;origin=null;top-level-site=https://app.example;opaque-nonce=7"
        ));
        assert!(storage_bucket_origin_allows_storage(
            "storage-key:v1;origin=https://cdn.example;top-level-site=https://app.example"
        ));
    }

    #[test]
    fn memory_storage_bucket_store_is_origin_partitioned_and_sorted() -> Result<()> {
        let mut store = StorageBucketRegistry::default();

        store.open_bucket("https://a.test", "b")?;
        store.open_bucket("https://a.test", "a")?;
        store.open_bucket("https://b.test", "c")?;

        assert_eq!(store.keys("https://a.test"), vec!["a", "b"]);
        assert_eq!(store.keys("https://b.test"), vec!["c"]);

        store.delete_bucket("https://a.test", "a")?;
        assert_eq!(store.keys("https://a.test"), vec!["b"]);
        Ok(())
    }

    #[test]
    fn renderer_neutral_quota_owner_aggregates_cache_indexed_db_and_opfs() -> Result<()> {
        let storage_service = StorageService::in_memory_for_test();
        let indexed_db_manager = new_indexed_db_manager(None).map_err(anyhow::Error::msg)?;
        let store = super::test_bucket_store(storage_service.clone(), Some(&indexed_db_manager));
        let storage_key = "storage-key:v1;origin=https://quota.test";
        let identity = store.lock().open_bucket_with_options(
            storage_key,
            "bucket",
            None,
            None,
            Some(DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES),
            None,
        )?;
        let locator = store
            .lock()
            .bucket_locator(storage_key, "bucket")
            .expect("opened bucket should have a locator");
        let cache_usage = 37;
        assert_eq!(
            store.lock().seed_cache_entry_for_test(
                &identity,
                "cache",
                "request",
                StorageBucketCachedResponse {
                    head: moli_fetch_types::FetchResponseHead {
                        metadata: moli_fetch_types::FetchResponseMetadata {
                            response_type: moli_fetch_types::FetchResponseType::Default,
                            timing_allow_passed: true,
                            url_list: vec![
                                ("https://quota.test/resource".to_owned())
                                    .parse()
                                    .expect("valid response URL")
                            ],
                            redirected: false
                        },
                        status: 200,
                        status_text: "OK".to_owned(),
                        headers: Vec::new()
                    },
                    body: b"cache".to_vec()
                },
                cache_usage,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );

        let indexed_db_key = storage_bucket_indexed_db_storage_key(
            locator.storage_key(),
            locator.bucket_id().expect("test locator should be named"),
        );
        seed_indexed_db_record(&indexed_db_manager, &indexed_db_key)?;
        let indexed_db_usage = indexed_db_usage(&indexed_db_manager, &indexed_db_key)?;
        let opfs_key = StorageService::opfs_bucket_key(&locator)?;
        let root = storage_service.ensure_opfs_root(&locator)?;
        let file =
            storage_service.with_opfs(|opfs| opfs.get_file(&opfs_key, &root, "file", true))?;
        storage_service.with_opfs(|opfs| opfs.write_file(&opfs_key, &file, b"opfs-bytes", None))?;
        let opfs_usage = storage_service.opfs_quota_usage(&locator)?;

        let owner = storage_bucket_quota_owner(&store, &locator)
            .expect("live named bucket should have a quota owner");
        assert_eq!(
            store.runtime.wait({
                let owner = owner.clone();
                async move { owner.quota_and_non_cache_usage().await }
            })??,
            (
                DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES,
                indexed_db_usage.saturating_add(opfs_usage),
            )
        );
        assert_eq!(
            store.runtime.wait({
                let owner = owner.clone();
                async move { owner.quota_and_non_indexed_db_usage().await }
            })??,
            (
                DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES,
                cache_usage.saturating_add(opfs_usage),
            )
        );
        assert_eq!(
            opfs_limit(&owner)?,
            DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES
                .saturating_sub(cache_usage.saturating_add(indexed_db_usage))
        );

        store.lock().delete_bucket(storage_key, "bucket")?;
        assert!(opfs_limit(&owner).is_err());
        Ok(())
    }

    #[test]
    fn default_bucket_quota_owner_aggregates_cache_indexed_db_and_opfs() -> Result<()> {
        let storage_service = StorageService::in_memory_for_test();
        let indexed_db_manager = new_indexed_db_manager(None).map_err(anyhow::Error::msg)?;
        let store = super::test_bucket_store(storage_service.clone(), Some(&indexed_db_manager));
        let storage_key = concat!(
            "storage-key:v1;origin=https://default-quota.test;",
            "top-level-site=https://default-quota.test"
        );
        let identity = store
            .lock()
            .open_bucket(storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)?;
        let cache_usage = 41;
        assert_eq!(
            store.lock().seed_cache_entry_for_test(
                &identity,
                "cache",
                "request",
                StorageBucketCachedResponse {
                    head: moli_fetch_types::FetchResponseHead {
                        metadata: moli_fetch_types::FetchResponseMetadata {
                            response_type: moli_fetch_types::FetchResponseType::Default,
                            timing_allow_passed: true,
                            url_list: vec![
                                ("https://default-quota.test/resource".to_owned())
                                    .parse()
                                    .expect("valid response URL")
                            ],
                            redirected: false
                        },
                        status: 200,
                        status_text: "OK".to_owned(),
                        headers: Vec::new()
                    },
                    body: b"cache".to_vec()
                },
                cache_usage,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );

        seed_indexed_db_record(&indexed_db_manager, storage_key)?;
        let indexed_db_usage = indexed_db_usage(&indexed_db_manager, storage_key)?;
        let locator = StorageBucketLocator::default_bucket(storage_key);
        let opfs_key = StorageService::opfs_bucket_key(&locator)?;
        let root = storage_service.ensure_opfs_root(&locator)?;
        let file =
            storage_service.with_opfs(|opfs| opfs.get_file(&opfs_key, &root, "file", true))?;
        storage_service
            .with_opfs(|opfs| opfs.write_file(&opfs_key, &file, b"default-opfs-bytes", None))?;
        let opfs_usage = storage_service.opfs_usage(&locator)?;

        let owner = storage_bucket_quota_owner(&store, &locator)
            .expect("default bucket should always have a quota owner");
        assert_eq!(
            store.runtime.wait(owner.clone().usage_snapshot())??,
            StorageBucketUsageSnapshot {
                quota: DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES,
                indexed_db: indexed_db_usage,
                cache_storage: cache_usage,
                opfs: opfs_usage,
            }
        );
        assert_eq!(
            opfs_limit(&owner)?,
            DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES
                .saturating_sub(cache_usage.saturating_add(indexed_db_usage))
        );
        Ok(())
    }

    #[test]
    fn default_bucket_quota_owner_exists_before_cache_storage_is_opened() -> Result<()> {
        let storage_service = StorageService::in_memory_for_test();
        let store = super::test_bucket_store(storage_service, None);
        let locator = StorageBucketLocator::default_bucket(concat!(
            "storage-key:v1;origin=https://empty-default.test;",
            "top-level-site=https://empty-default.test"
        ));

        let owner = storage_bucket_quota_owner(&store, &locator)
            .expect("default bucket quota does not depend on hidden cache metadata");
        assert_eq!(
            store.runtime.wait(owner.clone().usage_snapshot())??,
            StorageBucketUsageSnapshot {
                quota: DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES,
                indexed_db: 0,
                cache_storage: 0,
                opfs: 0,
            }
        );
        Ok(())
    }

    #[test]
    fn renderer_neutral_deletion_owner_clears_exact_backends_and_finishes_tombstone() -> Result<()>
    {
        let storage_service = StorageService::in_memory_for_test();
        let indexed_db_manager = new_indexed_db_manager(None).map_err(anyhow::Error::msg)?;
        let store = super::test_bucket_store(storage_service.clone(), Some(&indexed_db_manager));
        let storage_key = "storage-key:v1;origin=https://delete.test";
        let old_identity = store.lock().open_bucket(storage_key, "same-name-bucket")?;
        assert!(
            store
                .lock()
                .open_cache_for_identity(&old_identity, "old-cache")?
        );
        seed_indexed_db_record(&indexed_db_manager, &old_identity.indexed_db_storage_key())?;
        let old_key = StorageService::opfs_bucket_key(&old_identity.locator())?;
        let old_root = storage_service.ensure_opfs_root(&old_identity.locator())?;
        let old_file = storage_service
            .with_opfs(|opfs| opfs.get_file(&old_key, &old_root, "old.txt", true))?;
        storage_service
            .with_opfs(|opfs| opfs.write_file(&old_key, &old_file, b"old bytes", None))?;

        let cleanup = store
            .lock()
            .delete_bucket(storage_key, "same-name-bucket")?
            .expect("delete should publish an exact tombstone");
        assert_eq!(cleanup, old_identity);
        assert!(complete_storage_bucket_deletion(&store, &cleanup)?);
        assert!(store.lock().pending_deletions().is_empty());
        assert_eq!(
            indexed_db_usage(&indexed_db_manager, &old_identity.indexed_db_storage_key())?,
            0
        );
        assert_eq!(storage_service.opfs_usage(&old_identity.locator())?, 0);

        let replacement = store.lock().open_bucket(storage_key, "same-name-bucket")?;
        assert_ne!(replacement.bucket_id(), old_identity.bucket_id());
        seed_indexed_db_record(&indexed_db_manager, &replacement.indexed_db_storage_key())?;
        let replacement_key = StorageService::opfs_bucket_key(&replacement.locator())?;
        let replacement_root = storage_service.ensure_opfs_root(&replacement.locator())?;
        let replacement_file = storage_service.with_opfs(|opfs| {
            opfs.get_file(&replacement_key, &replacement_root, "new.txt", true)
        })?;
        storage_service.with_opfs(|opfs| {
            opfs.write_file(
                &replacement_key,
                &replacement_file,
                b"replacement bytes",
                None,
            )
        })?;

        assert!(!complete_storage_bucket_deletion(&store, &old_identity)?);
        assert!(indexed_db_usage(&indexed_db_manager, &replacement.indexed_db_storage_key())? > 0);
        assert!(storage_service.opfs_usage(&replacement.locator())? > 0);
        assert_eq!(
            store.lock().cache_names_for_identity(&replacement),
            Some(Vec::new())
        );
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_invalidates_deleted_bucket_identity() -> Result<()> {
        let mut store = StorageBucketRegistry::default();

        let first = store.open_bucket("https://a.test", "bucket")?;
        let first_id = store.bucket_id("https://a.test", "bucket").unwrap();
        let same = store.open_bucket("https://a.test", "bucket")?;

        assert_eq!(same, first);
        assert_eq!(store.bucket_id("https://a.test", "bucket"), Some(first_id));
        assert_eq!(
            store
                .storage_service
                .bucket_locator_for_identity(&first)
                .and_then(|locator| locator.bucket_id()),
            Some(first_id)
        );
        assert!(store.storage_service.bucket_identity_is_live(&first));

        let cleanup = store
            .delete_bucket("https://a.test", "bucket")?
            .expect("deleted bucket should produce cleanup identity");
        assert!(!store.storage_service.bucket_identity_is_live(&first));
        assert_eq!(store.bucket_locator("https://a.test", "bucket"), None);
        assert!(
            store
                .open_bucket("https://a.test", "bucket")
                .unwrap_err()
                .to_string()
                .contains("deletion is still pending")
        );
        assert!(store.finish_bucket_deletion(&cleanup)?);

        let recreated = store.open_bucket("https://a.test", "bucket")?;
        let recreated_id = store.bucket_id("https://a.test", "bucket").unwrap();
        assert_ne!(recreated, first);
        assert_ne!(recreated_id, first_id);
        assert!(!store.storage_service.bucket_identity_is_live(&first));
        assert!(store.storage_service.bucket_identity_is_live(&recreated));
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_prunes_expired_buckets() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let now = super::storage_bucket_current_unix_ms();

        let expired =
            store.open_bucket_with_expires("https://a.test", "expired", Some(now - 1_000.0))?;
        let live =
            store.open_bucket_with_expires("https://a.test", "live", Some(now + 60_000.0))?;
        store.open_bucket_with_expires("https://b.test", "expired", Some(now - 1_000.0))?;

        let cleanups = store.delete_expired_buckets("https://a.test", now)?;
        assert_eq!(
            cleanups
                .iter()
                .map(StorageBucketIdentity::name)
                .collect::<Vec<_>>(),
            vec!["expired"]
        );
        assert_eq!(store.keys("https://a.test"), vec!["live"]);
        assert_eq!(store.keys("https://b.test"), vec!["expired"]);
        assert!(!store.storage_service.bucket_identity_is_live(&expired));
        assert!(store.storage_service.bucket_identity_is_live(&live));

        assert!(store.finish_bucket_deletion(&cleanups[0])?);
        let recreated = store.open_bucket("https://a.test", "expired")?;
        assert_ne!(recreated, expired);
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_deletes_one_expired_bucket() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let now = super::storage_bucket_current_unix_ms();

        let expired =
            store.open_bucket_with_expires("https://a.test", "expired", Some(now - 1_000.0))?;
        let live =
            store.open_bucket_with_expires("https://a.test", "live", Some(now + 60_000.0))?;

        assert!(
            store
                .delete_bucket_if_expired("https://a.test", "live", now)?
                .is_none()
        );
        assert!(
            store
                .delete_bucket_if_expired("https://a.test", "expired", now)?
                .is_some()
        );
        assert_eq!(store.keys("https://a.test"), vec!["live"]);
        assert!(!store.storage_service.bucket_identity_is_live(&expired));
        assert!(store.storage_service.bucket_identity_is_live(&live));
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_matches_runtime_cache_entries() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let identity = store.open_bucket("https://a.test", "bucket")?;
        assert!(store.open_cache_for_identity(&identity, "cache")?);
        let response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 201,
                status_text: "Created".to_owned(),
                headers: vec![("x-cache".to_owned(), b"hit".to_vec())],
            },
            body: b"cached body".to_vec(),
        };

        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "/receipt",
                response.clone(),
                42,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );

        let matched = store
            .match_cache_entry_for_identity(&identity, "cache", "/receipt")
            .flatten()
            .expect("cache entry should match");
        assert_eq!(matched.head.status, response.head.status);
        assert_eq!(matched.head.status_text, response.head.status_text);
        assert_eq!(matched.head.headers, response.head.headers);
        assert_eq!(matched.body, response.body);
        assert_eq!(store.cache_usage_for_identity(&identity), Some(42));
        assert_eq!(store.cache_origin_usage("https://a.test")?, 42);
        assert_eq!(store.cache_origin_usage("https://b.test")?, 0);
        assert_eq!(
            store.match_cache_entry_for_identity(&identity, "cache", "/missing"),
            Some(None)
        );
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_normalizes_cache_request_fragments() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let identity = store.open_bucket("https://a.test", "bucket")?;
        assert!(store.open_cache_for_identity(&identity, "cache")?);
        let first_response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: b"first".to_vec(),
        };

        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "https://a.test/entry#put-fragment",
                first_response.clone(),
                42,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.cache_request_keys_for_identity(&identity, "cache"),
            Some(vec!["https://a.test/entry#put-fragment".to_owned()])
        );
        assert_eq!(
            store
                .match_cache_entry_for_identity(
                    &identity,
                    "cache",
                    "https://a.test/entry#match-fragment",
                )
                .flatten(),
            Some(first_response)
        );
        assert_eq!(
            store.delete_cache_entry_for_identity(
                &identity,
                "cache",
                "https://a.test/entry#delete-fragment",
            )?,
            Some(true)
        );
        assert_eq!(
            store.cache_request_keys_for_identity(&identity, "cache"),
            Some(Vec::new())
        );
        assert_eq!(
            store.delete_cache_entry_for_identity(
                &identity,
                "cache",
                "https://a.test/entry#again",
            )?,
            Some(false)
        );

        let replacement_response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 201,
                status_text: "Created".to_owned(),
                headers: Vec::new(),
            },
            body: b"replacement".to_vec(),
        };
        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "https://a.test/replaced#first",
                replacement_response.clone(),
                42,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "https://a.test/replaced#second",
                replacement_response.clone(),
                17,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.cache_request_keys_for_identity(&identity, "cache"),
            Some(vec!["https://a.test/replaced#second".to_owned()])
        );
        assert_eq!(store.cache_usage_for_identity(&identity), Some(17));
        assert_eq!(
            store
                .match_cache_entry_for_identity(
                    &identity,
                    "cache",
                    "https://a.test/replaced#query",
                )
                .flatten(),
            Some(replacement_response)
        );
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_applies_cache_query_options_and_vary() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let identity = store.open_bucket("https://a.test", "bucket")?;
        assert!(store.open_cache_for_identity(&identity, "cache")?);
        let response = |body: &str, headers: Vec<(String, Vec<u8>)>| StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers,
            },
            body: body.as_bytes().to_vec(),
        };
        for (request_url, request, response) in [
            (
                "https://a.test/resource?page=1",
                StorageBucketCachedRequest::default(),
                response("page-one", Vec::new()),
            ),
            (
                "https://a.test/resource?page=2",
                StorageBucketCachedRequest::default(),
                response("page-two", Vec::new()),
            ),
            (
                "https://a.test/resource?mode=vary",
                StorageBucketCachedRequest {
                    method: "GET".to_owned(),
                    headers: vec![("x-mode".to_owned(), "alpha".to_owned())],
                },
                response("vary-alpha", vec![("vary".to_owned(), b"X-Mode".to_vec())]),
            ),
        ] {
            assert_eq!(
                store.seed_cache_entry_with_request_for_test(
                    &identity,
                    "cache",
                    request_url,
                    request,
                    response,
                    10,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
        }

        let ignore_search = StorageBucketCacheQuery {
            request_url: "https://a.test/resource?page=99".to_owned(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            ignore_search: true,
            ignore_method: false,
            ignore_vary: false,
        };
        let matches = store
            .match_cache_entries_for_identity(&identity, "cache", &ignore_search)
            .expect("cache should remain live");
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].response.body, b"page-one");
        assert_eq!(matches[1].response.body, b"page-two");

        let vary_miss = StorageBucketCacheQuery {
            request_url: "https://a.test/resource?mode=vary".to_owned(),
            method: "GET".to_owned(),
            headers: vec![("X-Mode".to_owned(), "beta".to_owned())],
            ignore_search: false,
            ignore_method: false,
            ignore_vary: false,
        };
        assert_eq!(
            store.match_cache_entries_for_identity(&identity, "cache", &vary_miss),
            Some(Vec::new())
        );
        let vary_ignored = StorageBucketCacheQuery {
            ignore_vary: true,
            ..vary_miss
        };
        assert_eq!(
            store
                .match_cache_entries_for_identity(&identity, "cache", &vary_ignored)
                .expect("cache should remain live")[0]
                .response
                .body,
            b"vary-alpha"
        );
        Ok(())
    }

    #[test]
    fn deleted_cache_mapping_keeps_live_handle_and_reader_until_release() -> Result<()> {
        check_detached_cache_cleanup(false)
    }

    #[test]
    fn deleted_cache_retries_instance_cleanup_after_the_last_handle_drops() -> Result<()> {
        check_detached_cache_cleanup(true)
    }

    fn check_detached_cache_cleanup(fail_instance_delete: bool) -> Result<()> {
        let store = super::new_test_storage_bucket_store(None);
        let identity = store.lock().open_bucket("https://a.test", "bucket")?;
        let namespace = super::CacheStorageBucket::named(identity.clone());
        let client = super::CacheStorageClient::new(store.clone());
        use super::{CacheStorageOperation as Operation, CacheStorageResult as Outcome};
        let run = |operation| -> Result<_> {
            let (send, receive) = std::sync::mpsc::channel();
            client.dispatch(operation, move |result| {
                let _ = send.send(result);
            })?;
            receive
                .recv_timeout(std::time::Duration::from_secs(5))?
                .map_err(anyhow::Error::msg)
        };
        let request_url = "https://a.test/entry";
        let unleased_url = "https://a.test/unleased";
        for (url, body) in [
            (request_url, &b"before-delete"[..]),
            (unleased_url, &b"unleased"[..]),
        ] {
            assert_eq!(
                store.lock().seed_cache_entry_for_test(
                    &identity,
                    "cache",
                    url,
                    fixture_cache_response(body),
                    10,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
        }
        let Outcome::Opened(handle) = run(Operation::Open(namespace.clone(), "cache".to_owned()))?
        else {
            panic!("cache must open")
        };
        let previous = store
            .lock()
            .cache
            .database
            .cache_named(identity.bucket_id(), "cache")?
            .unwrap();
        let (leased_body, unleased_body) = {
            let registry = store.lock();
            let entries = super::cache::select_entries(&registry.cache, previous, None, 2)?;
            let body_for = |url: &str| {
                entries
                    .iter()
                    .find(|entry| entry.request_url == url)
                    .unwrap()
                    .body
            };
            (body_for(request_url), body_for(unleased_url))
        };
        assert!(matches!(
            run(Operation::DeleteCache(
                namespace.clone(),
                "cache".to_owned()
            ))?,
            Outcome::Boolean(true)
        ));
        assert_eq!(
            store.lock().cache_names_for_identity(&identity),
            Some(Vec::new())
        );
        let Outcome::Responses(responses) = run(Operation::Match(
            handle.clone(),
            Some(super::test_cache_query(request_url)),
            false,
        ))?
        else {
            panic!("detached cache must remain readable")
        };
        assert_eq!(responses.len(), 1);
        let body = responses.into_iter().next().unwrap().body;
        assert!(matches!(
            run(Operation::Open(namespace.clone(), "cache".to_owned()))?,
            Outcome::Opened(_)
        ));
        assert_ne!(
            store
                .lock()
                .cache
                .database
                .cache_named(identity.bucket_id(), "cache")?,
            Some(previous)
        );
        let Outcome::Responses(reopened) = run(Operation::StorageMatch(
            namespace.clone(),
            None,
            super::test_cache_query(request_url),
        ))?
        else {
            panic!("reopened cache must be queryable")
        };
        assert!(reopened.is_empty());

        if fail_instance_delete {
            store.lock().cache.database.execute_cache_fault_sql(
                "CREATE TEMP TRIGGER fail_detached_cache_delete BEFORE DELETE ON cache_instances
                 WHEN OLD.name IS NULL
                 BEGIN SELECT RAISE(FAIL, 'injected instance deletion error'); END;",
            )?;
        }
        drop(handle);
        store.cache.drain()?;
        if fail_instance_delete {
            {
                let registry = store.lock();
                assert!(
                    registry
                        .cache
                        .database
                        .cache_exists(identity.bucket_id(), previous)?
                );
                assert_eq!(
                    super::cache::select_entries(&registry.cache, previous, None, 2)?.len(),
                    2
                );
                assert_eq!(
                    registry
                        .cache
                        .database
                        .read_cache_body(unleased_body, 0..8)?,
                    b"unleased"
                );
                registry
                    .cache
                    .database
                    .execute_cache_fault_sql("DROP TRIGGER fail_detached_cache_delete;")?;
            }
            assert!(matches!(
                run(Operation::CacheNames(namespace))?,
                Outcome::CacheNames(names) if names == ["cache"]
            ));
        }
        {
            let registry = store.lock();
            assert!(
                !registry
                    .cache
                    .database
                    .cache_exists(identity.bucket_id(), previous)?
            );
            assert!(super::cache::select_entries(&registry.cache, previous, None, 1)?.is_empty());
            assert!(
                registry
                    .cache
                    .database
                    .cache_body_length(unleased_body)
                    .is_err()
            );
        }
        // A body already leased to a Response depends only on the cache.
        // A paused catalog and an outstanding coordinator do not hold up reads.
        let catalog = store.database.borrow_for_test()?;
        let coordination = store.service.admit()?;
        let (send, received) = std::sync::mpsc::channel();
        body.read_all(Box::new(move |bytes| {
            let _ = send.send(bytes);
        }));
        assert_eq!(
            received.recv_timeout(std::time::Duration::from_secs(5))??,
            b"before-delete"
        );
        drop(body);
        let gone = store.cache.execute_blocking(None, move |cache| {
            Ok(cache.database.cache_body_length(leased_body).is_err())
        })?;
        assert!(gone);
        drop(coordination);
        drop(catalog);
        Ok(())
    }

    fn fixture_cache_response(bytes: &[u8]) -> StorageBucketCachedResponse {
        StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata::default(),
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: bytes.to_vec(),
        }
    }

    #[test]
    fn memory_storage_bucket_store_enforces_cache_quota_without_clobbering_entries() -> Result<()> {
        let mut store = StorageBucketRegistry::default();
        let identity = store.open_bucket_with_options(
            "https://a.test",
            "bucket",
            None,
            None,
            Some(100),
            None,
        )?;
        assert!(store.open_cache_for_identity(&identity, "cache")?);
        let original = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: b"small".to_vec(),
        };
        let oversized = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: b"oversized".to_vec(),
        };

        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "/entry",
                original.clone(),
                40,
                50,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "/too-large",
                oversized.clone(),
                60,
                50,
            )?,
            StorageBucketCachePutOutcome::QuotaExceeded {
                quota: 100,
                requested: 150,
            }
        );
        assert_eq!(
            store.seed_cache_entry_for_test(&identity, "cache", "/entry", oversized, 60, 50,)?,
            StorageBucketCachePutOutcome::QuotaExceeded {
                quota: 100,
                requested: 110,
            }
        );

        let matched = store
            .match_cache_entry_for_identity(&identity, "cache", "/entry")
            .flatten()
            .expect("original cache entry should remain after quota rejection");
        assert_eq!(matched, original);
        assert_eq!(
            store.match_cache_entry_for_identity(&identity, "cache", "/too-large"),
            Some(None)
        );
        assert_eq!(store.cache_usage_for_identity(&identity), Some(40));
        Ok(())
    }

    #[test]
    fn memory_storage_bucket_store_clear_origin_keeps_other_origins() -> Result<()> {
        let mut store = StorageBucketRegistry::default();

        store.open_bucket("https://a.test", "bucket-a")?;
        store.open_bucket("https://a.test", "bucket-b")?;
        store.open_bucket("https://b.test", "bucket-c")?;

        store.clear_origin("https://a.test")?;

        assert_eq!(store.keys("https://a.test"), Vec::<String>::new());
        assert_eq!(store.keys("https://b.test"), vec!["bucket-c"]);
        Ok(())
    }

    fn import_timing_cache_fixture(
        temp: &TempStorePath,
        write: impl FnOnce(&std::path::Path) -> Result<()>,
    ) -> Result<super::SharedStorageBucketStore> {
        let cache_root = temp.cache_root();
        let path = storage_bucket_cache_file_path(
            &cache_root,
            "https://a.test",
            StorageBucketId::new(1).unwrap(),
            "cache",
        );
        fs::create_dir_all(path.parent().unwrap())?;
        write(&path)?;
        fs::write(
            &temp.path,
            br#"{"version":5,"nextBucketId":2,"cachePathsUseBucketIds":true,"origins":{"https://a.test":{"bucket":{"bucketId":1}}}}"#,
        )?;
        temp.open(Some(&cache_root))
    }

    #[test]
    fn legacy_cache_import_preserves_timing_authorization_without_tao_headers() -> Result<()> {
        let temp = TempStorePath::new("cache-timing");
        let entries: BTreeMap<_, _> = [
            ("default", true),
            ("basic", false),
            ("cors", true),
            ("cors", false),
            ("opaque", true),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (response_type, timing_allow_passed))| {
            (
                format!("https://cross.test/{index}"),
                StorageBucketCacheEntry {
                    usage_bytes: 4,
                    request: StorageBucketCachedRequest::default(),
                    response: StorageBucketCachedResponse {
                        head: moli_fetch_types::FetchResponseHead {
                            metadata: moli_fetch_types::FetchResponseMetadata {
                                response_type: (response_type.to_owned())
                                    .parse()
                                    .expect("valid response type"),
                                timing_allow_passed,
                                url_list: vec![
                                    format!("https://first.test/{index}").parse().unwrap(),
                                    format!("https://cross.test/{index}").parse().unwrap(),
                                ],
                                redirected: true,
                            },
                            status: if response_type == "opaque" { 0 } else { 200 },
                            status_text: String::new(),
                            headers: Vec::new(),
                        },
                        body: b"body".to_vec(),
                    },
                    insertion_order: index as u64 + 1,
                },
            )
        })
        .collect();
        let reopened = import_timing_cache_fixture(&temp, |path| {
            save_storage_bucket_cache_file(path, &entries)
        })?;
        let store = reopened.lock();
        let identity = store.bucket_identity("https://a.test", "bucket").unwrap();
        for (key, expected) in entries {
            assert_eq!(
                store.match_cache_entry_for_identity(&identity, "cache", &key),
                Some(Some(expected.response)),
                "{key}"
            );
        }
        Ok(())
    }

    #[test]
    fn legacy_cache_import_without_timing_flag_preserves_response_type_defaults() -> Result<()> {
        let temp = TempStorePath::new("cache-unmarked-timing");
        let entries: serde_json::Map<_, _> = ["default", "basic", "cors", "opaque"]
            .into_iter()
            .map(|response_type| {
                (
                    response_type.to_owned(),
                    serde_json::json!({
                        "usageBytes":4, "responseType":response_type,
                        "status":200, "statusText":"", "headers":[], "bodyBase64":"Ym9keQ=="
                    }),
                )
            })
            .collect();
        let reopened = import_timing_cache_fixture(&temp, |path| {
            fs::write(
                path,
                serde_json::to_vec(&serde_json::json!({
                    "version":STORAGE_BUCKET_CACHE_JSON_VERSION, "entries":entries
                }))?,
            )?;
            Ok(())
        })?;
        let store = reopened.lock();
        let identity = store.bucket_identity("https://a.test", "bucket").unwrap();
        for (response_type, allowed) in [
            ("default", true),
            ("basic", true),
            ("cors", false),
            ("opaque", false),
        ] {
            assert_eq!(
                store
                    .match_cache_entry_for_identity(&identity, "cache", response_type)
                    .flatten()
                    .expect("imported cache response")
                    .head
                    .metadata
                    .timing_allow_passed,
                allowed,
                "{response_type}"
            );
        }
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_names_by_origin() -> Result<()> {
        let temp = TempStorePath::new("persist");
        let bucket_a_id;
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "bucket-b")?;
            store.open_bucket("https://a.test", "bucket-a")?;
            store.open_bucket("https://b.test", "bucket-c")?;
            bucket_a_id = store.bucket_id("https://a.test", "bucket-a").unwrap();
        }

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(store.keys("https://a.test"), vec!["bucket-a", "bucket-b"]);
        assert_eq!(store.keys("https://b.test"), vec!["bucket-c"]);
        assert_eq!(
            store.bucket_id("https://a.test", "bucket-a"),
            Some(bucket_a_id)
        );
        Ok(())
    }

    #[test]
    fn json_v3_migrates_legacy_global_cache_to_hidden_implicit_default() -> Result<()> {
        let temp = TempStorePath::new("migrate-v3-implicit-default");
        let cache_root = temp.cache_root();
        let path = storage_bucket_cache_file_path(
            &cache_root,
            "https://a.test",
            StorageBucketId::new(1).unwrap(),
            "global-cache",
        );
        fs::create_dir_all(path.parent().unwrap())?;
        let response = fixture_cache_response(b"legacy");
        save_storage_bucket_cache_file(
            &path,
            &BTreeMap::from([(
                "/entry".to_owned(),
                StorageBucketCacheEntry {
                    usage_bytes: 6,
                    request: StorageBucketCachedRequest::default(),
                    response: response.clone(),
                    insertion_order: 1,
                },
            )]),
        )?;
        let legacy = br#"{"version":3,"nextBucketId":2,"origins":{"https://a.test":{"default":{"bucketId":1}}}}"#;
        fs::write(&temp.path, legacy)?;

        let metadata_only = temp.open(None)?;
        assert_eq!(
            metadata_only.lock().bucket_id("https://a.test", "default"),
            StorageBucketId::new(1)
        );
        drop(metadata_only);
        assert!(path.exists());

        let store = temp.open(Some(&cache_root))?;
        let mut store = store.lock();
        let implicit_identity = store
            .bucket_identity("https://a.test", IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)
            .expect("migration should create the implicit default bucket");
        assert_eq!(
            store.cache_names_for_identity(&implicit_identity),
            Some(vec!["global-cache".to_owned()])
        );
        assert_eq!(
            store.match_cache_entry_for_identity(&implicit_identity, "global-cache", "/entry"),
            Some(Some(response))
        );
        assert!(!cache_root.exists());
        let named_identity = store.open_bucket("https://a.test", "default")?;
        assert_eq!(named_identity.bucket_id().get(), 1);
        assert_eq!(
            store.cache_names_for_identity(&named_identity),
            Some(Vec::new())
        );
        drop(store);
        assert_eq!(fs::read(&temp.path)?, legacy);
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_does_not_reuse_deleted_bucket_id_after_restart() -> Result<()> {
        let temp = TempStorePath::new("persistent-bucket-id-recreate");
        let cache_root = temp.cache_root();
        let indexed_db_manager =
            new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
        let storage_service = StorageService::on_disk(temp.opfs_root())?;
        let first_id;
        {
            let store = new_test_sqlite_storage_bucket_store(
                &temp.path,
                Some(&cache_root),
                Some(&indexed_db_manager),
                storage_service.clone(),
            )?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "bucket")?;
            first_id = store.bucket_id("https://a.test", "bucket").unwrap();
            store.delete_bucket("https://a.test", "bucket")?;
        }

        let recreated_id;
        {
            let store = new_test_sqlite_storage_bucket_store(
                &temp.path,
                Some(&cache_root),
                Some(&indexed_db_manager),
                storage_service.clone(),
            )?;
            let mut store = store.lock();
            assert_eq!(store.keys("https://a.test"), Vec::<String>::new());
            store.open_bucket("https://a.test", "bucket")?;
            recreated_id = store.bucket_id("https://a.test", "bucket").unwrap();
            assert_ne!(recreated_id, first_id);
        }

        let store = new_test_sqlite_storage_bucket_store(
            &temp.path,
            Some(&cache_root),
            Some(&indexed_db_manager),
            storage_service,
        )?;
        assert_eq!(
            store.lock().bucket_id("https://a.test", "bucket"),
            Some(recreated_id)
        );
        Ok(())
    }

    #[test]
    fn sqlite_pending_bucket_deletion_recovers_idb_and_opfs_before_same_name_recreate() -> Result<()>
    {
        let temp = TempStorePath::new("pending-delete-recovery");
        let cache_root = temp.cache_root();
        let indexed_db_manager =
            new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
        let storage_service = StorageService::on_disk(temp.opfs_root())?;
        let storage_key = "https://a.test";
        let first_identity = {
            let store = new_test_sqlite_storage_bucket_store(
                &temp.path,
                Some(&cache_root),
                Some(&indexed_db_manager),
                storage_service.clone(),
            )?;
            let mut store = store.lock();
            store.open_bucket(storage_key, "bucket")?;
            let identity = store
                .bucket_identity(storage_key, "bucket")
                .expect("opened bucket should have identity");
            seed_indexed_db_record(&indexed_db_manager, &identity.indexed_db_storage_key())?;
            let locator = identity.locator();
            let bucket_key = StorageService::opfs_bucket_key(&locator)?;
            let root = storage_service.ensure_opfs_root(&locator)?;
            let file = storage_service
                .with_opfs(|opfs| opfs.get_file(&bucket_key, &root, "old.txt", true))?;
            storage_service
                .with_opfs(|opfs| opfs.write_file(&bucket_key, &file, b"old bucket", None))?;
            assert!(indexed_db_usage(&indexed_db_manager, &identity.indexed_db_storage_key())? > 0);
            assert!(storage_service.opfs_usage(&locator)? > 0);

            let cleanup = store
                .delete_bucket(storage_key, "bucket")?
                .expect("delete should capture cleanup identity");
            assert_eq!(cleanup, identity);
            assert!(store.activate_opfs_bucket(&locator)?.is_none());
            assert!(
                store
                    .open_bucket(storage_key, "bucket")
                    .unwrap_err()
                    .to_string()
                    .contains("deletion is still pending")
            );
            identity
        };

        {
            let partial_store = temp.open(Some(&cache_root))?;
            let mut partial_store = partial_store.lock();
            assert_eq!(partial_store.pending_deletions().len(), 1);
            assert!(
                partial_store
                    .open_bucket(storage_key, "bucket")
                    .unwrap_err()
                    .to_string()
                    .contains("deletion is still pending")
            );
        }
        let store = new_test_sqlite_storage_bucket_store(
            &temp.path,
            Some(&cache_root),
            Some(&indexed_db_manager),
            storage_service.clone(),
        )?;
        let mut store = store.lock();
        assert!(store.pending_deletions().is_empty());
        assert_eq!(
            indexed_db_usage(
                &indexed_db_manager,
                &first_identity.indexed_db_storage_key()
            )?,
            0
        );
        assert_eq!(storage_service.opfs_usage(&first_identity.locator())?, 0);

        store.open_bucket(storage_key, "bucket")?;
        let recreated = store
            .bucket_identity(storage_key, "bucket")
            .expect("recreated bucket should have identity");
        assert_ne!(recreated.bucket_id(), first_identity.bucket_id());
        assert_eq!(
            indexed_db_usage(&indexed_db_manager, &recreated.indexed_db_storage_key())?,
            0
        );
        assert_eq!(storage_service.opfs_usage(&recreated.locator())?, 0);
        drop(store);

        Ok(())
    }

    #[test]
    fn sqlite_named_bucket_tombstone_crash_points_replay_cleanup() -> Result<()> {
        for point in [
            CrashPoint::BucketTombstoneDurable,
            CrashPoint::BucketCleanupComplete,
            CrashPoint::BucketTombstoneRemovedDurable,
        ] {
            let temp = TempStorePath::new("tombstone-crash-window");
            let cache_root = temp.cache_root();
            let indexed_db_manager =
                new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
            let storage_service = StorageService::on_disk(temp.opfs_root())?;
            let storage_key = "https://a.test";
            let old_identity;
            {
                let handle = new_test_sqlite_storage_bucket_store(
                    &temp.path,
                    Some(&cache_root),
                    Some(&indexed_db_manager),
                    storage_service.clone(),
                )?;
                let mut store = handle.lock();
                old_identity = store.open_bucket(storage_key, "bucket")?;
                seed_indexed_db_record(
                    &indexed_db_manager,
                    &old_identity.indexed_db_storage_key(),
                )?;
                let locator = old_identity.locator();
                let bucket_key = StorageService::opfs_bucket_key(&locator)?;
                let root = storage_service.ensure_opfs_root(&locator)?;
                let file = storage_service
                    .with_opfs(|opfs| opfs.get_file(&bucket_key, &root, "old.txt", true))?;
                storage_service
                    .with_opfs(|opfs| opfs.write_file(&bucket_key, &file, b"old bucket", None))?;
                assert!(store.open_cache_for_identity(&old_identity, "cache")?);
                assert_eq!(
                    store.seed_cache_entry_for_test(
                        &old_identity,
                        "cache",
                        "/cached.txt",
                        StorageBucketCachedResponse {
                            head: moli_fetch_types::FetchResponseHead {
                                metadata: moli_fetch_types::FetchResponseMetadata {
                                    response_type: moli_fetch_types::FetchResponseType::Default,
                                    timing_allow_passed: true,
                                    url_list: Vec::new(),
                                    redirected: false
                                },
                                status: 200,
                                status_text: "OK".to_owned(),
                                headers: Vec::new()
                            },
                            body: b"old cache".to_vec()
                        },
                        32,
                        0,
                    )?,
                    StorageBucketCachePutOutcome::Stored
                );

                if point == CrashPoint::BucketTombstoneDurable {
                    // Return the two physical databases to their production
                    // handles before interrupting the catalog transaction. The
                    // combined fixture would also clean the cache inline.
                    drop(store);
                    handle.execute(move |catalog| {
                        let crash = catch_unwind(AssertUnwindSafe(|| {
                            let _armed = arm(point);
                            catalog.delete_bucket(storage_key, "bucket").unwrap();
                        }));
                        assert!(crash.is_err(), "catalog did not reach {point:?}");
                        Ok(())
                    })?;
                    let bucket = old_identity.bucket_id();
                    handle.cache.execute_blocking(None, move |cache| {
                        assert_eq!(cache.database.cache_names(bucket)?, vec!["cache"]);
                        assert_eq!(cache.database.cache_usage(bucket)?, 32);
                        Ok(())
                    })?;
                } else {
                    let cleanup = store
                        .delete_bucket(storage_key, "bucket")?
                        .expect("delete should return its cleanup identity");
                    assert_eq!(cleanup, old_identity);
                    storage_service.clear_opfs_bucket(&cleanup.locator())?;
                    clear_indexed_db_origin(&indexed_db_manager, &cleanup.indexed_db_storage_key())
                        .map_err(anyhow::Error::msg)?;
                    let crash = catch_unwind(AssertUnwindSafe(|| {
                        let _armed = arm(point);
                        store
                            .finish_bucket_deletion(&cleanup)
                            .expect("finish should reach the armed crash point");
                    }));
                    assert!(crash.is_err(), "{point:?} should interrupt bucket deletion");
                }
            }

            let interrupted_pending = {
                let snapshot = temp.open(None)?;
                let pending = snapshot.lock().pending_deletions();
                if let Some(identity) = pending.first() {
                    assert_eq!(identity, &old_identity);
                }
                pending.len()
            };
            let expected_pending = usize::from(point != CrashPoint::BucketTombstoneRemovedDurable);
            assert_eq!(
                interrupted_pending, expected_pending,
                "unexpected durable tombstone state at {point:?}"
            );

            drop(storage_service);
            drop(indexed_db_manager);
            let indexed_db_manager =
                new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
            let storage_service = StorageService::on_disk(temp.opfs_root())?;
            let store = new_test_sqlite_storage_bucket_store(
                &temp.path,
                Some(&cache_root),
                Some(&indexed_db_manager),
                storage_service.clone(),
            )?;
            let mut store = store.lock();
            assert!(store.pending_deletions().is_empty());
            assert_eq!(
                indexed_db_usage(&indexed_db_manager, &old_identity.indexed_db_storage_key())?,
                0
            );
            assert_eq!(storage_service.opfs_usage(&old_identity.locator())?, 0);
            assert!(
                store
                    .activate_opfs_bucket(&old_identity.locator())?
                    .is_none()
            );
            let recreated = store.open_bucket(storage_key, "bucket")?;
            assert_ne!(recreated.bucket_id(), old_identity.bucket_id());
            assert_eq!(store.cache_names_for_identity(&recreated), Some(Vec::new()));
            assert_eq!(
                store.cache.database.cache_names(old_identity.bucket_id())?,
                Vec::<String>::new()
            );
        }
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_cache_entries() -> Result<()> {
        let temp = TempStorePath::new("cache-persist");
        let cache_root = temp.cache_root();
        let response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 202,
                status_text: "Accepted".to_owned(),
                headers: vec![
                    ("x-cache".to_owned(), b"persisted".to_vec()),
                    ("x-bytes".to_owned(), b"\xff\x80\xa0".to_vec()),
                    ("x-bytes".to_owned(), b"\xc3\xbf".to_vec()),
                    ("x-empty".to_owned(), Vec::new()),
                ],
            },
            body: b"profile cache body".to_vec(),
        };
        {
            let store = temp.open(Some(&cache_root))?;
            let mut store = store.lock();
            let identity = store.open_bucket("https://a.test", "bucket")?;
            assert!(store.open_cache_for_identity(&identity, "cache")?);
            assert_eq!(
                store.seed_cache_entry_for_test(
                    &identity,
                    "cache",
                    "/cached.txt",
                    response.clone(),
                    64,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
        }

        assert!(!cache_root.exists());
        assert!(temp.path.with_extension("sqlite").exists());

        {
            let store = temp.open(Some(&cache_root))?;
            let mut store = store.lock();
            let identity = store.open_bucket("https://a.test", "bucket")?;
            assert_eq!(
                store.cache_names_for_identity(&identity),
                Some(vec!["cache".to_owned()])
            );
            let matched = store
                .match_cache_entry_for_identity(&identity, "cache", "/cached.txt")
                .flatten()
                .expect("cache entry should persist across reopen");
            assert_eq!(matched, response);
            assert_eq!(store.cache_usage_for_identity(&identity), Some(64));
            assert_eq!(
                store.delete_cache_for_identity(&identity, "cache")?,
                Some(true)
            );
        }

        let store = temp.open(Some(&cache_root))?;
        let mut store = store.lock();
        let identity = store.open_bucket("https://a.test", "bucket")?;
        assert_eq!(store.cache_names_for_identity(&identity), Some(Vec::new()));
        Ok(())
    }

    #[test]
    fn sqlite_cache_publication_failure_keeps_the_committed_entry() -> Result<()> {
        let temp = TempStorePath::new("cache-publish-failure");
        let store = temp.open(None)?;
        let identity = store.lock().open_bucket("https://a.test", "bucket")?;
        let original = fixture_cache_response(b"old committed body");
        let replacement = fixture_cache_response(b"staged replacement body");
        {
            let mut store = store.lock();
            assert_eq!(
                store.seed_cache_entry_for_test(
                    &identity,
                    "cache",
                    "/cached",
                    original.clone(),
                    32,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
            store.cache.database.execute_cache_fault_sql(
                "CREATE TEMP TRIGGER fail_cache_publish BEFORE INSERT ON cache_entries
                 BEGIN SELECT RAISE(ABORT, 'injected cache publication failure'); END",
            )?;
            assert!(
                store
                    .seed_cache_entry_for_test(
                        &identity,
                        "cache",
                        "/cached",
                        replacement.clone(),
                        64,
                        0,
                    )
                    .is_err()
            );
        }
        drop(store);
        let store = temp.open(None)?;
        let mut store = store.lock();
        assert_eq!(
            store.match_cache_entry_for_identity(&identity, "cache", "/cached"),
            Some(Some(original))
        );
        assert_eq!(store.cache_usage_for_identity(&identity), Some(32));
        assert_eq!(
            store.seed_cache_entry_for_test(
                &identity,
                "cache",
                "/cached",
                replacement.clone(),
                64,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.match_cache_entry_for_identity(&identity, "cache", "/cached"),
            Some(Some(replacement))
        );
        Ok(())
    }

    #[test]
    fn import_recovers_interrupted_legacy_cache_root() -> Result<()> {
        for has_replacement in [true, false] {
            let temp = TempStorePath::new("recover-legacy-cache-root");
            let cache_root = temp.cache_root();
            let (next, previous) = storage_bucket_cache_replacement_paths(&cache_root)?;
            let recovered = if has_replacement { &next } else { &previous };
            let bucket_id = StorageBucketId::new(1).unwrap();
            let path =
                storage_bucket_cache_file_path(recovered, "https://a.test", bucket_id, "cache");
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(
                &temp.path,
                br#"{"version":5,"nextBucketId":2,"cachePathsUseBucketIds":true,"origins":{"https://a.test":{"bucket":{"bucketId":1}}}}"#,
            )?;
            let response = fixture_cache_response(b"committed legacy cache");
            save_storage_bucket_cache_file(
                &path,
                &BTreeMap::from([(
                    "/cached.txt".to_owned(),
                    StorageBucketCacheEntry {
                        usage_bytes: 82,
                        request: StorageBucketCachedRequest::default(),
                        response: response.clone(),
                        insertion_order: 1,
                    },
                )]),
            )?;
            drop(temp.open(None)?);
            assert!(path.exists());

            let store = temp.open(Some(&cache_root))?;
            let store = store.lock();
            let identity = store.bucket_identity("https://a.test", "bucket").unwrap();
            assert_eq!(
                store.match_cache_entry_for_identity(&identity, "cache", "/cached.txt"),
                Some(Some(response))
            );
            assert!(!cache_root.exists());
            assert!(!next.exists());
            assert!(!previous.exists());
        }
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_prunes_expired_buckets_on_open() -> Result<()> {
        let temp = TempStorePath::new("expires-open");
        let cache_root = temp.cache_root();
        let now_ms = test_now_ms();
        let indexed_db_manager = new_indexed_db_manager(None).map_err(anyhow::Error::msg)?;
        let storage_service = StorageService::on_disk(temp.opfs_root())?;
        let response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: Vec::new(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: b"expired cache body".to_vec(),
        };
        let (expired_indexed_db_key, live_indexed_db_key) = {
            let store = temp.open(Some(&cache_root))?;
            let mut store = store.lock();
            let expired_identity = store.open_bucket("https://a.test", "expired")?;
            store.open_bucket_with_expires("https://a.test", "live", Some(now_ms + 60_000.0))?;
            let sibling_expired_identity = store.open_bucket("https://b.test", "expired")?;
            assert!(store.open_cache_for_identity(&expired_identity, "cache")?);
            assert_eq!(
                store.seed_cache_entry_for_test(
                    &expired_identity,
                    "cache",
                    "/expired.txt",
                    response,
                    72,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
            assert!(store.open_cache_for_identity(&sibling_expired_identity, "cache")?);
            assert_eq!(store.cache_usage_for_identity(&expired_identity), Some(72));
            store.set_bucket_expires_for_identity(&expired_identity, Some(now_ms - 1_000.0))?;
            store.set_bucket_expires_for_identity(
                &sibling_expired_identity,
                Some(now_ms - 1_000.0),
            )?;
            (
                store
                    .bucket_identity("https://a.test", "expired")
                    .expect("expired bucket should have identity")
                    .indexed_db_storage_key(),
                store
                    .bucket_identity("https://a.test", "live")
                    .expect("live bucket should have identity")
                    .indexed_db_storage_key(),
            )
        };
        seed_indexed_db_record(&indexed_db_manager, &expired_indexed_db_key)?;
        seed_indexed_db_record(&indexed_db_manager, &live_indexed_db_key)?;

        assert!(indexed_db_usage(&indexed_db_manager, &expired_indexed_db_key)? > 0);
        assert!(indexed_db_usage(&indexed_db_manager, &live_indexed_db_key)? > 0);

        let store = new_test_sqlite_storage_bucket_store(
            &temp.path,
            Some(&cache_root),
            Some(&indexed_db_manager),
            storage_service,
        )?;
        let store = store.lock();
        assert_eq!(store.keys("https://a.test"), vec!["live"]);
        assert_eq!(store.keys("https://b.test"), Vec::<String>::new());
        assert_eq!(store.cache_origin_usage("https://a.test")?, 0);
        assert_eq!(
            indexed_db_usage(&indexed_db_manager, &expired_indexed_db_key)?,
            0
        );
        assert!(indexed_db_usage(&indexed_db_manager, &live_indexed_db_key)? > 0);
        assert!(!cache_root.exists());
        assert!(store.bucket_id("https://a.test", "live").is_some());
        assert!(store.bucket_id("https://a.test", "expired").is_none());
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_bucket_expiration_metadata() -> Result<()> {
        let temp = TempStorePath::new("expires");
        let first_expires = test_now_ms().floor() + 60_000.0;
        let second_expires = first_expires + 60_000.0;
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "bucket-a")?;
            store.set_bucket_expires("https://a.test", "bucket-a", first_expires)?;
            store.open_bucket_with_expires("https://a.test", "bucket-b", Some(second_expires))?;
        }

        assert!(!temp.path.exists());

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(
            store.bucket_expires("https://a.test", "bucket-a"),
            Some(first_expires)
        );
        assert_eq!(
            store.bucket_expires("https://a.test", "bucket-b"),
            Some(second_expires)
        );
        assert_eq!(store.keys("https://a.test"), vec!["bucket-a", "bucket-b"]);
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_bucket_durability_metadata() -> Result<()> {
        let temp = TempStorePath::new("durability");
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "default")?;
            store.open_bucket_with_options(
                "https://a.test",
                "strict",
                None,
                Some(StorageBucketDurability::Strict),
                None,
                None,
            )?;
        }

        assert!(!temp.path.exists());

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(
            store.bucket_durability("https://a.test", "default"),
            Some(StorageBucketDurability::Relaxed)
        );
        assert_eq!(
            store.bucket_durability("https://a.test", "strict"),
            Some(StorageBucketDurability::Strict)
        );
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_bucket_quota_metadata() -> Result<()> {
        let temp = TempStorePath::new("quota");
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "default")?;
            store.open_bucket_with_options(
                "https://a.test",
                "quota",
                None,
                None,
                Some(4096),
                None,
            )?;
        }

        assert!(!temp.path.exists());

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(store.bucket_quota("https://a.test", "default"), Some(None));
        assert_eq!(
            store.bucket_quota("https://a.test", "quota"),
            Some(Some(4096))
        );
        Ok(())
    }

    #[test]
    fn sqlite_storage_bucket_store_persists_bucket_persisted_metadata() -> Result<()> {
        let temp = TempStorePath::new("persisted");
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "default")?;
            store.open_bucket_with_options(
                "https://a.test",
                "persisted",
                None,
                None,
                None,
                Some(true),
            )?;
        }

        assert!(!temp.path.exists());

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(
            store.bucket_persisted("https://a.test", "default"),
            Some(false)
        );
        assert_eq!(
            store.bucket_persisted("https://a.test", "persisted"),
            Some(true)
        );
        Ok(())
    }

    #[test]
    fn json_storage_bucket_store_reads_v1_name_lists() -> Result<()> {
        let temp = TempStorePath::new("v1");
        fs::write(
            &temp.path,
            br#"{"version":1,"origins":{"https://a.test":["bucket-b","bucket-a"]}}"#,
        )?;

        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            assert_eq!(store.keys("https://a.test"), vec!["bucket-a", "bucket-b"]);
            assert_eq!(store.bucket_expires("https://a.test", "bucket-a"), None);
            store.set_bucket_expires("https://a.test", "bucket-a", 5678.0)?;
        }

        let store = temp.open(None)?;
        let mut store = store.lock();
        assert_eq!(store.keys("https://a.test"), ["bucket-b"]);
        assert_eq!(store.pending_deletions().len(), 1);
        assert_eq!(
            store
                .open_bucket("https://a.test", "next")?
                .bucket_id()
                .get(),
            3
        );
        assert!(fs::read_to_string(&temp.path)?.contains(r#""version":1"#));
        Ok(())
    }

    #[test]
    fn json_storage_bucket_store_migrates_v2_identity_on_open() -> Result<()> {
        let temp = TempStorePath::new("v2-bucket-id");
        fs::write(
            &temp.path,
            br#"{"version":2,"origins":{"https://a.test":{"bucket-b":{},"bucket-a":{}}}}"#,
        )?;

        let bucket_a_id;
        let bucket_b_id;
        {
            let store = temp.open(None)?;
            let store = store.lock();
            bucket_a_id = store.bucket_id("https://a.test", "bucket-a").unwrap();
            bucket_b_id = store.bucket_id("https://a.test", "bucket-b").unwrap();
            assert_ne!(bucket_a_id, bucket_b_id);
        }

        let store = temp.open(None)?;
        let mut store = store.lock();
        assert_eq!(
            store.bucket_id("https://a.test", "bucket-a"),
            Some(bucket_a_id)
        );
        assert_eq!(
            store.bucket_id("https://a.test", "bucket-b"),
            Some(bucket_b_id)
        );
        assert_eq!(
            store
                .open_bucket("https://a.test", "next")?
                .bucket_id()
                .get(),
            3
        );
        Ok(())
    }

    #[test]
    fn json_v4_keeps_bucket_identity_without_reading_legacy_indexed_db() -> Result<()> {
        let temp = TempStorePath::new("v4-no-idb-import");
        let legacy = temp.path.with_extension("legacy-idb");
        fs::create_dir_all(&legacy)?;
        fs::write(legacy.join("broken.json"), b"invalid old IndexedDB JSON")?;
        let manager =
            new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
        fs::write(&temp.path, br#"{"version":4,"nextBucketId":18,"origins":{"https://a.test":{"bucket":{"bucketId":17}}}}"#)?;
        let store = new_test_sqlite_storage_bucket_store(
            &temp.path,
            Some(&temp.cache_root()),
            Some(&manager),
            StorageService::on_disk(temp.opfs_root())?,
        )?;
        let identity = store
            .lock()
            .bucket_identity("https://a.test", "bucket")
            .unwrap();
        assert_eq!(identity.bucket_id().get(), 17);
        assert_eq!(
            indexed_db_usage(&manager, &identity.indexed_db_storage_key())?,
            0
        );
        assert_eq!(
            fs::read(legacy.join("broken.json"))?,
            b"invalid old IndexedDB JSON"
        );
        assert_eq!(
            store
                .lock()
                .open_bucket("https://a.test", "next")?
                .bucket_id()
                .get(),
            18
        );
        Ok(())
    }

    #[test]
    fn json_v5_pending_deletion_recovers_sql_without_touching_legacy_idb() -> Result<()> {
        let temp = TempStorePath::new("v5-pending-no-idb-import");
        let manager =
            new_indexed_db_manager(Some(temp.indexed_db_root())).map_err(anyhow::Error::msg)?;
        let storage_service = StorageService::on_disk(temp.opfs_root())?;
        let identity = StorageBucketIdentity::new(
            "https://a.test",
            "bucket",
            StorageBucketId::new(17).unwrap(),
        );
        seed_indexed_db_record(&manager, &identity.indexed_db_storage_key())?;
        assert!(indexed_db_usage(&manager, &identity.indexed_db_storage_key())? > 0);
        let legacy = temp.path.with_extension("legacy-idb");
        fs::create_dir_all(&legacy)?;
        fs::write(legacy.join("broken.json"), b"untouched old IDB")?;
        let locator = identity.locator();
        let bucket_key = StorageService::opfs_bucket_key(&locator)?;
        let root = storage_service.ensure_opfs_root(&locator)?;
        let file =
            storage_service.with_opfs(|opfs| opfs.get_file(&bucket_key, &root, "old.txt", true))?;
        storage_service
            .with_opfs(|opfs| opfs.write_file(&bucket_key, &file, b"old bucket", None))?;
        fs::write(&temp.path,br#"{"version":5,"nextBucketId":18,"indexedDbKeysUseBucketIds":false,"cachePathsUseBucketIds":true,"pendingDeletions":[{"storageKey":"https://a.test","name":"bucket","bucketId":17}],"origins":{}}"#)?;
        let store = new_test_sqlite_storage_bucket_store(
            &temp.path,
            Some(&temp.cache_root()),
            Some(&manager),
            storage_service.clone(),
        )?;
        assert!(store.lock().pending_deletions().is_empty());
        assert_eq!(
            indexed_db_usage(&manager, &identity.indexed_db_storage_key())?,
            0
        );
        assert_eq!(storage_service.opfs_usage(&locator)?, 0);
        assert_eq!(fs::read(legacy.join("broken.json"))?, b"untouched old IDB");
        assert_eq!(
            store
                .lock()
                .open_bucket("https://a.test", "bucket")?
                .bucket_id()
                .get(),
            18
        );
        Ok(())
    }

    #[test]
    fn json_v5_resumes_legacy_cache_path_migration() -> Result<()> {
        let temp = TempStorePath::new("v5-cache-path-recovery");
        let cache_root = temp.cache_root();
        let storage_key = "https://a.test";
        let bucket_name = "bucket";
        let bucket_id = StorageBucketId::new(17).unwrap();
        let response = StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                metadata: moli_fetch_types::FetchResponseMetadata {
                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: vec![
                        ("https://a.test/cached".to_owned())
                            .parse()
                            .expect("valid response URL"),
                    ],
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("x-cache".to_owned(), b"legacy-path".to_vec())],
            },
            body: b"legacy cache path".to_vec(),
        };
        let entries = [("/cached", 9), ("/first", 3)]
            .into_iter()
            .map(|(key, insertion_order)| {
                (
                    key.to_owned(),
                    StorageBucketCacheEntry {
                        usage_bytes: 17,
                        request: StorageBucketCachedRequest::default(),
                        response: response.clone(),
                        insertion_order,
                    },
                )
            })
            .collect();
        let legacy_dir =
            legacy_storage_bucket_cache_bucket_dir(&cache_root, storage_key, bucket_name);
        fs::create_dir_all(&legacy_dir)?;
        save_storage_bucket_cache_file(
            &legacy_dir.join(format!(
                "{}.json",
                encode_storage_bucket_cache_component("cache")
            )),
            &entries,
        )?;
        fs::write(
            &temp.path,
            br#"{"version":5,"nextBucketId":18,"indexedDbKeysUseBucketIds":true,"cachePathsUseBucketIds":false,"origins":{"https://a.test":{"bucket":{"bucketId":17}}}}"#,
        )?;

        let store = temp.open(Some(&cache_root))?;
        let mut store = store.lock();
        let identity = store.open_bucket(storage_key, bucket_name)?;
        let matched = store
            .match_cache_entry_for_identity(&identity, "cache", "/cached")
            .flatten()
            .expect("legacy CacheStorage path should be recovered");
        assert_eq!(matched, response);
        assert_eq!(
            store.seed_cache_entry_for_test(&identity, "cache", "/added", response, 17, 0)?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(
            store.cache_request_keys_for_identity(&identity, "cache"),
            Some(vec![
                "/first".to_owned(),
                "/cached".to_owned(),
                "/added".to_owned()
            ])
        );
        drop(store);

        assert_eq!(identity.bucket_id(), bucket_id);
        assert!(!cache_root.exists());
        assert!(!legacy_dir.exists());
        Ok(())
    }

    #[test]
    fn json_storage_bucket_store_clear_origin_persists() -> Result<()> {
        let temp = TempStorePath::new("clear-origin");
        {
            let store = temp.open(None)?;
            let mut store = store.lock();
            store.open_bucket("https://a.test", "bucket-a")?;
            store.open_bucket("https://b.test", "bucket-b")?;
            store.clear_origin("https://a.test")?;
        }

        let store = temp.open(None)?;
        let store = store.lock();
        assert_eq!(store.keys("https://a.test"), Vec::<String>::new());
        assert_eq!(store.keys("https://b.test"), vec!["bucket-b"]);
        Ok(())
    }

    #[test]
    fn json_storage_bucket_store_rejects_unknown_version() -> Result<()> {
        let temp = TempStorePath::new("unknown-version");
        fs::write(
            &temp.path,
            br#"{"version":999,"origins":{"https://a.test":{"bucket":{}}}}"#,
        )?;

        let error = temp
            .open(None)
            .expect_err("unknown storage bucket store version should fail");
        assert!(
            error
                .to_string()
                .contains("unsupported legacy bucket metadata version 999")
        );
        Ok(())
    }

    #[test]
    fn json_storage_bucket_store_rejects_duplicate_persistent_bucket_ids() -> Result<()> {
        let temp = TempStorePath::new("duplicate-bucket-id");
        fs::write(
            &temp.path,
            br#"{"version":3,"nextBucketId":2,"origins":{"https://a.test":{"one":{"bucketId":1},"two":{"bucketId":1}}}}"#,
        )?;

        let error = temp
            .open(None)
            .expect_err("duplicate persistent bucket IDs should fail profile open");
        assert!(
            error
                .to_string()
                .contains("duplicate persistent storage bucket ID 1")
        );
        Ok(())
    }
}
