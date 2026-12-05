use super::{
    StorageBucketCacheId, StorageBucketCacheName, StorageBucketCachePut,
    StorageBucketCachePutOutcome, StorageBucketCacheQuery, StorageBucketCachedRequest,
    StorageBucketIdentity, cache_header_value, cache_request_key_without_fragment,
    cache_request_key_without_search_or_fragment,
    database::{CacheBodyId, StagedCacheEntry, StoredCacheEntry},
    storage_bucket_quota_owner,
};
use crate::{
    IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME, SharedStorageBucketStore, SharedStorageService,
    StorageBucketLocator, StorageServiceDispatchError,
};
use anyhow::{Context, Result, ensure};
use moli_fetch_types::FetchResponseHead;
use moli_file_api::{BlobData, BlobReadCompletion, BlobSource};
use parking_lot::Mutex;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt, io,
    ops::Range,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

const MAX_ACTIVE_WRITES: usize = 32;
const MAX_PENDING_WRITE_BYTES: usize = 8 * 1024 * 1024;

/// A named bucket retains its identity. The global namespace follows the
/// storage key if its implicit bucket is replaced.
#[derive(Clone, Debug)]
pub struct CacheStorageBucket(Arc<CacheNamespace>);

#[derive(Debug)]
enum CacheNamespace {
    Default {
        storage_key: String,
        identity: Mutex<Option<StorageBucketIdentity>>,
    },
    Named(StorageBucketIdentity),
}

impl CacheStorageBucket {
    pub fn default_for(storage_key: String) -> Self {
        Self(Arc::new(CacheNamespace::Default {
            storage_key,
            identity: Mutex::new(None),
        }))
    }

    pub fn named(identity: StorageBucketIdentity) -> Self {
        Self(Arc::new(CacheNamespace::Named(identity)))
    }

    fn live_identity(&self, service: &SharedStorageService) -> Option<StorageBucketIdentity> {
        let id = match self.0.as_ref() {
            CacheNamespace::Named(identity) => identity.clone(),
            CacheNamespace::Default { identity, .. } => identity.lock().clone()?,
        };
        service.bucket_identity_is_live(&id).then_some(id)
    }

    fn resolve(&self, registry: &CacheRegistry) -> Result<StorageBucketIdentity> {
        let identity = match self.0.as_ref() {
            CacheNamespace::Named(identity) => identity.clone(),
            CacheNamespace::Default { identity, .. } => identity
                .lock()
                .clone()
                .context("missing CacheStorage identity")?,
        };
        registry.check_cache_bucket(&identity)?;
        Ok(identity)
    }

    fn prepare(&self, registry: &mut super::StorageBucketRegistry) -> Result<()> {
        match self.0.as_ref() {
            CacheNamespace::Named(identity) => {
                let (_, record) = registry
                    .database
                    .by_id(identity.bucket_id())?
                    .filter(|(current, record)| current == identity && record.is_live())
                    .context("CacheStorage bucket no longer exists")?;
                registry.storage_service.activate(identity, record);
            }
            CacheNamespace::Default {
                storage_key,
                identity,
            } => {
                let current =
                    registry.open_bucket(storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)?;
                *identity.lock() = Some(current);
            }
        }
        Ok(())
    }

    fn locator(&self) -> StorageBucketLocator {
        match self.0.as_ref() {
            CacheNamespace::Named(identity) => cache_quota_locator(identity),
            CacheNamespace::Default { storage_key, .. } => {
                StorageBucketLocator::default_bucket(storage_key)
            }
        }
    }
}

/// Cache operations carry this exact ID across a same-name delete and reopen.
/// The last handle releases a detached cache's storage.
#[derive(Clone, Debug)]
pub struct CacheStorageCache {
    bucket: StorageBucketIdentity,
    id: StorageBucketCacheId,
    _lease: Arc<CacheLease>,
}

#[derive(Clone, Debug)]
pub struct CacheStorageWrite(Arc<CacheWrite>);

#[derive(Debug)]
struct CacheWrite {
    cache: CacheStorageCache,
    body: Arc<CacheLease>,
    request_url: String,
    request: StorageBucketCachedRequest,
    head: FetchResponseHead,
    _permit: CacheWritePermit,
}

#[derive(Debug)]
pub struct CacheStorageResponse {
    pub head: FetchResponseHead,
    pub body: BlobData,
}

#[derive(Debug)]
pub struct CacheStorageRequest {
    pub url: String,
    pub request: StorageBucketCachedRequest,
}

#[derive(Clone)]
pub struct CacheStorageClient {
    store: SharedStorageBucketStore,
    service: SharedStorageService,
}

#[derive(Debug)]
pub enum CacheStorageOperation {
    Estimate(StorageBucketLocator),
    Open(CacheStorageBucket, StorageBucketCacheName),
    Has(CacheStorageBucket, StorageBucketCacheName),
    CacheNames(CacheStorageBucket),
    DeleteCache(CacheStorageBucket, StorageBucketCacheName),
    StorageMatch(
        CacheStorageBucket,
        Option<StorageBucketCacheName>,
        StorageBucketCacheQuery,
    ),
    Match(CacheStorageCache, Option<StorageBucketCacheQuery>, bool),
    RequestKeys(CacheStorageCache, Option<StorageBucketCacheQuery>),
    DeleteEntries(CacheStorageCache, StorageBucketCacheQuery),
    BeginWrite(
        CacheStorageCache,
        Box<CacheStorageRequest>,
        FetchResponseHead,
    ),
    Append(CacheStorageWrite, Vec<u8>),
    Commit(CacheStorageWrite, Vec<u8>),
    PutBatch(CacheStorageCache, Vec<StorageBucketCachePut>),
}

#[derive(Debug)]
pub enum CacheStorageResult {
    Estimate(super::StorageBucketUsageSnapshot),
    Opened(CacheStorageCache),
    Boolean(bool),
    CacheNames(Vec<StorageBucketCacheName>),
    Requests(Vec<CacheStorageRequest>),
    Responses(Vec<CacheStorageResponse>),
    WriteStarted(CacheStorageWrite),
    WriteFinished(StorageBucketCachePutOutcome),
    Complete,
}

impl CacheStorageOperation {
    pub fn locator(&self) -> StorageBucketLocator {
        match self {
            Self::Estimate(locator) => locator.clone(),
            Self::Open(bucket, _)
            | Self::Has(bucket, _)
            | Self::CacheNames(bucket)
            | Self::DeleteCache(bucket, _)
            | Self::StorageMatch(bucket, ..) => bucket.locator(),
            Self::Match(cache, ..)
            | Self::RequestKeys(cache, _)
            | Self::DeleteEntries(cache, _)
            | Self::BeginWrite(cache, ..)
            | Self::PutBatch(cache, _) => cache_quota_locator(&cache.bucket),
            Self::Append(write, _) | Self::Commit(write, _) => {
                cache_quota_locator(&write.0.cache.bucket)
            }
        }
    }
}

enum CacheTarget<'a> {
    Known(Option<super::maintenance::PendingCache<'a>>),
    Resolve(CacheStorageBucket),
}

impl CacheStorageClient {
    pub fn new(store: SharedStorageBucketStore) -> Self {
        let service = store.service.clone();
        Self { store, service }
    }

    pub fn dispatch(
        &self,
        operation: CacheStorageOperation,
        complete: impl FnOnce(Result<CacheStorageResult, String>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        let client = self.clone();
        let finish = move |result: Result<CacheStorageResult>| {
            complete(result.map_err(|error| error.to_string()));
        };
        match operation {
            CacheStorageOperation::Commit(write, tail) => {
                let locator = cache_quota_locator(&write.0.cache.bucket);
                return self.dispatch_commit(
                    locator,
                    async move { client.commit(write, tail).await },
                    finish,
                );
            }
            CacheStorageOperation::PutBatch(cache, entries) => {
                let locator = cache_quota_locator(&cache.bucket);
                return self.dispatch_commit(
                    locator,
                    async move { client.put_batch(cache, entries).await },
                    finish,
                );
            }
            CacheStorageOperation::Estimate(locator) => {
                let token = self.service.admit()?;
                return self.store.spawn(async move {
                    let _token = token;
                    let result = async {
                        let owner = storage_bucket_quota_owner(&client.store, &locator)
                            .context("CacheStorage bucket no longer exists")?;
                        owner
                            .usage_snapshot()
                            .await
                            .map(CacheStorageResult::Estimate)
                    }
                    .await;
                    finish(result);
                });
            }
            CacheStorageOperation::BeginWrite(cache, request, head) => {
                let CacheStorageRequest { url, request } = *request;
                let store = Arc::downgrade(&self.store);
                self.store.cache_write_gate.admit(move |permit| {
                    let Some(store) = store.upgrade() else {
                        finish(Err(anyhow::anyhow!("CacheStorage is closed")));
                        return;
                    };
                    let client = CacheStorageClient::new(store.clone());
                    let pending = store.changes.pending(&cache.bucket);
                    Self::submit(
                        &store,
                        CacheTarget::Known(pending),
                        move |registry| {
                            client.begin_write(registry, cache, url, request, head, permit)
                        },
                        finish,
                    );
                });
                return Ok(());
            }
            _ => {}
        }
        let permit = if let CacheStorageOperation::Append(_, bytes) = &operation {
            let size = bytes.len();
            let pending = self.service.cache_pending_write_bytes.clone();
            if pending
                .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                    used.checked_add(size)
                        .filter(|total| *total <= MAX_PENDING_WRITE_BYTES)
                })
                .is_err()
            {
                finish(Err(anyhow::anyhow!(
                    "CacheStorage pending write limit reached"
                )));
                return Ok(());
            }
            Some(PendingBytes { pending, size })
        } else {
            None
        };
        let target = match &operation {
            CacheStorageOperation::Open(bucket, _)
            | CacheStorageOperation::Has(bucket, _)
            | CacheStorageOperation::CacheNames(bucket)
            | CacheStorageOperation::DeleteCache(bucket, _)
            | CacheStorageOperation::StorageMatch(bucket, ..) => {
                match bucket.live_identity(&self.service) {
                    Some(id) => CacheTarget::Known(self.store.changes.pending(&id)),
                    _ => CacheTarget::Resolve(bucket.clone()),
                }
            }
            CacheStorageOperation::Match(cache, ..)
            | CacheStorageOperation::RequestKeys(cache, ..)
            | CacheStorageOperation::DeleteEntries(cache, ..) => {
                CacheTarget::Known(self.store.changes.pending(&cache.bucket))
            }
            CacheStorageOperation::Append(write, _) => {
                CacheTarget::Known(self.store.changes.pending(&write.0.cache.bucket))
            }
            _ => unreachable!("dedicated admission"),
        };
        Self::submit(
            &self.store,
            target,
            move |registry| {
                let _permit = permit;
                client.execute_sql(registry, operation)
            },
            finish,
        );
        Ok(())
    }

    fn dispatch_commit(
        &self,
        locator: StorageBucketLocator,
        commit: impl Future<Output = Result<CacheStorageResult>> + Send + 'static,
        finish: impl FnOnce(Result<CacheStorageResult>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        let token = self.service.admit()?;
        let reservation = self.service.reserve_quota_commit_async(locator);
        self.store.spawn(async move {
            let _token = token;
            let result = match reservation.await {
                Ok(_quota) => commit.await,
                Err(error) => Err(error.into()),
            };
            finish(result);
        })
    }

    fn submit(
        store: &SharedStorageBucketStore,
        target: CacheTarget<'_>,
        run: impl FnOnce(&mut CacheRegistry) -> Result<CacheStorageResult> + Send + 'static,
        finish: impl FnOnce(Result<CacheStorageResult>) + Send + 'static,
    ) {
        let bucket = match target {
            CacheTarget::Known(None) => return store.submit_cache(run, finish),
            CacheTarget::Known(Some(pending)) => {
                // CacheRegistry verifies the exact live identity after the mutation.
                let store = store.clone();
                return pending.defer(move || store.submit_cache(run, finish));
            }
            CacheTarget::Resolve(bucket) => bucket,
        };
        // Transfer to the cache FIFO before returning the metadata turn.
        // On shutdown the catalog barrier must cover this handoff as well.
        let cache = store.cache.clone();
        let reply = Arc::new(Mutex::new(Some(finish)));
        let accepted = reply.clone();
        store.submit_sql(
            move |registry| {
                bucket.prepare(registry)?;
                cache.submit(None, run, move |result| {
                    let finish = accepted.lock().take().expect("cache reply");
                    finish(result);
                })?;
                Ok(())
            },
            move |result| {
                if let Err(error) = result {
                    let finish = reply.lock().take().expect("bucket resolution failed");
                    finish(Err(error));
                }
            },
        );
    }

    fn execute_sql(
        &self,
        registry: &mut CacheRegistry,
        operation: CacheStorageOperation,
    ) -> Result<CacheStorageResult> {
        registry.retry_cache_reclamation();
        match operation {
            CacheStorageOperation::Open(bucket, name) => {
                let bucket = bucket.resolve(registry)?;
                let id = registry.database.cache_open(bucket.bucket_id(), &name)?;
                let lease = self.acquire_lease(registry, CacheLeaseKey::Instance(id));
                Ok(CacheStorageResult::Opened(CacheStorageCache {
                    bucket,
                    id,
                    _lease: lease,
                }))
            }
            CacheStorageOperation::Has(bucket, name) => {
                let bucket = bucket.resolve(registry)?;
                Ok(CacheStorageResult::Boolean(
                    registry
                        .database
                        .cache_named(bucket.bucket_id(), &name)?
                        .is_some(),
                ))
            }
            CacheStorageOperation::CacheNames(bucket) => {
                let bucket = bucket.resolve(registry)?;
                Ok(CacheStorageResult::CacheNames(
                    registry.database.cache_names(bucket.bucket_id())?,
                ))
            }
            CacheStorageOperation::DeleteCache(bucket, name) => {
                let bucket = bucket.resolve(registry)?;
                let Some(id) = registry.database.cache_named(bucket.bucket_id(), &name)? else {
                    return Ok(CacheStorageResult::Boolean(false));
                };
                registry.database.cache_detach(id)?;
                registry.reclaim_unleased_cache_storage(CacheLeaseKey::Instance(id));
                Ok(CacheStorageResult::Boolean(true))
            }
            CacheStorageOperation::StorageMatch(bucket, name, query) => {
                let bucket = bucket.resolve(registry)?;
                let names = match name {
                    Some(name) => vec![name],
                    None => registry.database.cache_names(bucket.bucket_id())?,
                };
                for name in names {
                    let Some(id) = registry.database.cache_named(bucket.bucket_id(), &name)? else {
                        continue;
                    };
                    let entries = select_entries(registry, id, Some(&query), 1)?;
                    if !entries.is_empty() {
                        return Ok(CacheStorageResult::Responses(
                            self.responses(registry, entries),
                        ));
                    }
                }
                Ok(CacheStorageResult::Responses(Vec::new()))
            }
            CacheStorageOperation::Match(cache, query, all) => {
                registry.check_cache(&cache)?;
                let limit = if all { usize::MAX } else { 1 };
                let entries = select_entries(registry, cache.id, query.as_ref(), limit)?;
                Ok(CacheStorageResult::Responses(
                    self.responses(registry, entries),
                ))
            }
            CacheStorageOperation::RequestKeys(cache, query) => {
                registry.check_cache(&cache)?;
                if query.is_none() {
                    return Ok(CacheStorageResult::Requests(
                        registry.database.cache_request_keys(cache.id)?,
                    ));
                }
                let entries = select_entries(registry, cache.id, query.as_ref(), usize::MAX)?;
                let keys = entries
                    .into_iter()
                    .map(|entry| CacheStorageRequest {
                        url: entry.request_url,
                        request: entry.request,
                    })
                    .collect();
                Ok(CacheStorageResult::Requests(keys))
            }
            CacheStorageOperation::DeleteEntries(cache, query) => {
                registry.check_cache(&cache)?;
                let entries = select_entries(registry, cache.id, Some(&query), usize::MAX)?;
                let ids = entries.into_iter().map(|entry| entry.id);
                let retired = registry.database.delete_cache_entries(ids)?;
                let deleted = !retired.is_empty();
                registry.reclaim_cache_bodies_after_commit(retired);
                Ok(CacheStorageResult::Boolean(deleted))
            }
            CacheStorageOperation::Append(write, chunk) => {
                let state = write.0.as_ref();
                let record = registry.check_cache(&state.cache)?;
                let quota = record
                    .quota
                    .unwrap_or(super::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES);
                let body = state.body.key.body();
                let length = registry.database.cache_body_length(body)?;
                if length.saturating_add(chunk.len() as u64) > quota {
                    return Ok(CacheStorageResult::WriteFinished(
                        StorageBucketCachePutOutcome::QuotaExceeded {
                            quota,
                            requested: length.saturating_add(chunk.len() as u64),
                        },
                    ));
                }
                registry
                    .database
                    .append_cache_body(body, std::iter::once(chunk))?;
                Ok(CacheStorageResult::Complete)
            }
            CacheStorageOperation::Commit(..)
            | CacheStorageOperation::PutBatch(..)
            | CacheStorageOperation::Estimate(_)
            | CacheStorageOperation::BeginWrite(..) => {
                unreachable!("cache commits and estimates reserve their own storage access")
            }
        }
    }

    fn begin_write(
        &self,
        registry: &mut CacheRegistry,
        cache: CacheStorageCache,
        request_url: String,
        request: StorageBucketCachedRequest,
        head: FetchResponseHead,
        permit: CacheWritePermit,
    ) -> Result<CacheStorageResult> {
        registry.retry_cache_reclamation();
        registry.check_cache(&cache)?;
        let body = registry
            .database
            .begin_cache_body(cache.bucket.bucket_id())?;
        let body = self.acquire_lease(registry, CacheLeaseKey::Body(body));
        Ok(CacheStorageResult::WriteStarted(CacheStorageWrite(
            Arc::new(CacheWrite {
                cache,
                body,
                request_url,
                request,
                head,
                _permit: permit,
            }),
        )))
    }

    async fn commit(&self, write: CacheStorageWrite, tail: Vec<u8>) -> Result<CacheStorageResult> {
        let state = write.0.as_ref();
        let locator = cache_quota_locator(&state.cache.bucket);
        let owner = storage_bucket_quota_owner(&self.store, &locator)
            .context("StorageBucket quota owner is no longer live")?;
        let (quota, non_cache_usage) = owner.quota_and_non_cache_usage().await?;
        self.store
            .cache
            .execute(move |registry| {
                let state = write.0.as_ref();
                let record = registry.check_cache(&state.cache)?;
                let bucket = state.cache.bucket.bucket_id();
                let body = state.body.key.body();
                if !tail.is_empty() {
                    registry
                        .database
                        .append_cache_body(body, std::iter::once(tail))?;
                }
                let usage_bytes =
                    cache_metadata_size(&state.request_url, &state.request, &state.head)
                        .saturating_add(registry.database.cache_body_length(body)?);
                let url_without_fragment = cache_request_key_without_fragment(&state.request_url);
                let outcome = registry.publish_cache_entry_with_quota(
                    bucket,
                    record.durability,
                    quota,
                    non_cache_usage,
                    StagedCacheEntry {
                        cache: state.cache.id,
                        body,
                        url: &state.request_url,
                        url_without_fragment,
                        url_without_search: cache_request_key_without_search_or_fragment(
                            &state.request_url,
                        ),
                        request: &state.request,
                        response_head: &state.head,
                        usage_bytes,
                    },
                )?;
                Ok(CacheStorageResult::WriteFinished(outcome))
            })
            .await
    }

    async fn put_batch(
        &self,
        cache: CacheStorageCache,
        mut entries: Vec<StorageBucketCachePut>,
    ) -> Result<CacheStorageResult> {
        let owner = storage_bucket_quota_owner(&self.store, &cache_quota_locator(&cache.bucket))
            .context("StorageBucket quota owner is no longer live")?;
        let (quota, non_cache_usage) = owner.quota_and_non_cache_usage().await?;
        self.store
            .cache
            .execute(move |registry| {
                let record = registry.check_cache(&cache)?;
                for entry in &mut entries {
                    entry.usage_bytes = cache_metadata_size(
                        &entry.request_url,
                        &entry.request,
                        &entry.response.head,
                    )
                    .saturating_add(entry.response.body.len() as u64);
                }
                registry
                    .put_cache_batch(
                        cache.bucket.bucket_id(),
                        record.durability,
                        cache.id,
                        quota,
                        non_cache_usage,
                        entries,
                    )
                    .map(CacheStorageResult::WriteFinished)
            })
            .await
    }

    fn acquire_lease(&self, registry: &mut CacheRegistry, key: CacheLeaseKey) -> Arc<CacheLease> {
        if let Some(lease) = registry.cache_leases.get(&key).and_then(Weak::upgrade) {
            return lease;
        }
        let lease = Arc::new(CacheLease {
            key,
            store: Arc::downgrade(&self.store),
        });
        registry.cache_leases.insert(key, Arc::downgrade(&lease));
        lease
    }

    fn responses(
        &self,
        registry: &mut CacheRegistry,
        entries: Vec<StoredCacheEntry>,
    ) -> Vec<CacheStorageResponse> {
        entries
            .into_iter()
            .map(|entry| {
                let lease = self.acquire_lease(registry, CacheLeaseKey::Body(entry.body));
                let body = BlobData::from_source(lease, entry.body_length);
                CacheStorageResponse {
                    head: entry.head,
                    body,
                }
            })
            .collect()
    }
}

pub(super) struct CacheRegistry {
    pub(super) database: super::database::CacheDatabase,
    service: SharedStorageService,
    cache_leases: CacheLeases,
    pending_cache_reaps: VecDeque<CacheLeaseKey>,
    owner: Weak<super::StorageBucketRegistryHandle>,
    reap_scheduled: bool,
}

impl CacheRegistry {
    pub(super) fn new(
        database: super::database::CacheDatabase,
        service: SharedStorageService,
        owner: Weak<super::StorageBucketRegistryHandle>,
    ) -> Self {
        Self {
            database,
            service,
            cache_leases: Default::default(),
            pending_cache_reaps: Default::default(),
            owner,
            reap_scheduled: false,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn memory(service: SharedStorageService) -> Self {
        let conn =
            moli_sqlite::open_private_memory(super::BucketDatabase::CONNECTION_OPTIONS).unwrap();
        Self::new(
            super::database::CacheDatabase::open(conn, moli_sqlite::DatabaseLifetime::Temporary)
                .unwrap(),
            service,
            Weak::new(),
        )
    }

    pub(super) fn remove_retired_cache_storage(
        &mut self,
        identity: &StorageBucketIdentity,
    ) -> Result<()> {
        let retired = self.database.cache_delete_bucket(identity.bucket_id())?;
        self.reclaim_cache_bodies_after_commit(retired);
        Ok(())
    }

    pub(super) fn publish_cache_entry_with_quota(
        &mut self,
        bucket: super::StorageBucketId,
        durability: super::StorageBucketDurability,
        quota: u64,
        non_cache_usage: u64,
        entry: StagedCacheEntry<'_>,
    ) -> Result<StorageBucketCachePutOutcome> {
        self.publish_cache_entries_with_quota(bucket, durability, quota, non_cache_usage, &[entry])
    }

    pub(super) fn put_cache_batch(
        &mut self,
        bucket: super::StorageBucketId,
        durability: super::StorageBucketDurability,
        cache: StorageBucketCacheId,
        quota: u64,
        non_cache_usage: u64,
        entries: Vec<StorageBucketCachePut>,
    ) -> Result<StorageBucketCachePutOutcome> {
        let mut staged = Vec::with_capacity(entries.len());
        let mut bodies = Vec::with_capacity(entries.len());
        let result = (|| {
            for entry in &entries {
                let body = self.database.begin_cache_body(bucket)?;
                bodies.push(body);
                self.database
                    .append_cache_body(body, std::iter::once(&entry.response.body))?;
                staged.push(StagedCacheEntry {
                    cache,
                    body,
                    url: &entry.request_url,
                    url_without_fragment: cache_request_key_without_fragment(&entry.request_url),
                    url_without_search: cache_request_key_without_search_or_fragment(
                        &entry.request_url,
                    ),
                    request: &entry.request,
                    response_head: &entry.response.head,
                    usage_bytes: entry.usage_bytes,
                });
            }
            self.publish_cache_entries_with_quota(
                bucket,
                durability,
                quota,
                non_cache_usage,
                &staged,
            )
        })();
        if !matches!(result, Ok(StorageBucketCachePutOutcome::Stored)) {
            self.reclaim_cache_bodies_after_commit(bodies);
        }
        result
    }

    fn publish_cache_entries_with_quota(
        &mut self,
        bucket: super::StorageBucketId,
        durability: super::StorageBucketDurability,
        quota: u64,
        non_cache_usage: u64,
        staged: &[StagedCacheEntry<'_>],
    ) -> Result<StorageBucketCachePutOutcome> {
        let Some(first) = staged.first() else {
            return Ok(StorageBucketCachePutOutcome::Stored);
        };
        let mut by_url = HashMap::<_, Vec<&StagedCacheEntry<'_>>>::new();
        let mut replacements = HashSet::new();
        let mut added_usage = 0u64;
        let mut replaced_usage = 0u64;
        for entry in staged {
            let previous = by_url.entry(entry.url_without_fragment).or_default();
            if previous.iter().any(|other| {
                vary_matches(other.response_head, other.request, &entry.request.headers)
                    || vary_matches(entry.response_head, entry.request, &other.request.headers)
            }) {
                return Ok(StorageBucketCachePutOutcome::Duplicate);
            }
            previous.push(entry);
            added_usage = added_usage.saturating_add(entry.usage_bytes);
            for stored in self.database.scan_cache_entries(
                first.cache,
                Some((entry.url_without_fragment, false)),
                |stored| {
                    stored
                        .request
                        .method
                        .eq_ignore_ascii_case(&entry.request.method)
                        && vary_matches(&stored.head, &stored.request, &entry.request.headers)
                },
                usize::MAX,
            )? {
                if replacements.insert(stored.id) {
                    replaced_usage = replaced_usage.saturating_add(stored.usage_bytes);
                }
            }
        }
        let requested = non_cache_usage
            .saturating_add(
                self.database
                    .cache_usage(bucket)?
                    .saturating_sub(replaced_usage),
            )
            .saturating_add(added_usage);
        if requested > quota {
            return Ok(StorageBucketCachePutOutcome::QuotaExceeded { quota, requested });
        }
        let retired =
            self.database
                .publish_cache_entries(durability, first.cache, staged, replacements)?;
        self.reclaim_cache_bodies_after_commit(retired);
        Ok(StorageBucketCachePutOutcome::Stored)
    }

    fn check_cache_bucket(&self, identity: &StorageBucketIdentity) -> Result<super::BucketRecord> {
        self.service
            .record_for_identity(identity)
            .filter(|record| record.is_live())
            .context("CacheStorage bucket no longer exists")
    }

    fn check_cache(&self, cache: &CacheStorageCache) -> Result<super::BucketRecord> {
        let record = self.check_cache_bucket(&cache.bucket)?;
        ensure!(
            self.database
                .cache_exists(cache.bucket.bucket_id(), cache.id)?,
            "Cache no longer exists"
        );
        Ok(record)
    }

    fn has_cache_lease(&self, key: CacheLeaseKey) -> bool {
        self.cache_leases
            .get(&key)
            .is_some_and(|lease| lease.strong_count() != 0)
    }

    pub(super) fn retry_cache_reclamation(&mut self) {
        // Retry each failed key at most once in this pass. A failure at the
        // head must not starve newer work, nor force every query to drain it.
        let mut retry = Vec::new();
        let mut progress = false;
        for _ in 0..4 {
            let key = match self.pending_cache_reaps.pop_front() {
                Some(key) => key,
                None => match self.database.next_abandoned() {
                    Ok(Some(key)) => key,
                    Ok(None) | Err(_) => break,
                },
            };
            if self.has_cache_lease(key) {
                continue;
            }
            self.cache_leases.remove(&key);
            let result = match key {
                CacheLeaseKey::Instance(id) => {
                    self.database.reap_instance(id).map(|(retired, more)| {
                        self.pending_cache_reaps
                            .extend(retired.into_iter().map(CacheLeaseKey::Body));
                        more
                    })
                }
                CacheLeaseKey::Body(id) => self.database.reap_body_step(id),
            };
            progress |= result.is_ok();
            if !matches!(result, Ok(false)) {
                retry.push(key);
            }
        }
        self.pending_cache_reaps.extend(retry);
        // Yield to previously admitted work between bounded passes. Persistent
        // failures wait for a later operation instead of spinning.
        if progress
            && !self.reap_scheduled
            && (!self.pending_cache_reaps.is_empty() || self.database.has_abandoned())
            && let Some(store) = self.owner.upgrade()
        {
            self.reap_scheduled = true;
            store.submit_cache(
                |cache| {
                    cache.reap_scheduled = false;
                    cache.retry_cache_reclamation();
                    Ok(())
                },
                |_| {},
            );
        }
    }

    pub(super) fn reclaim_cache_bodies_after_commit(
        &mut self,
        bodies: impl IntoIterator<Item = CacheBodyId>,
    ) {
        self.pending_cache_reaps
            .extend(bodies.into_iter().map(CacheLeaseKey::Body));
        self.retry_cache_reclamation();
    }

    fn reclaim_unleased_cache_storage(&mut self, key: CacheLeaseKey) {
        self.pending_cache_reaps.push_back(key);
        self.retry_cache_reclamation();
    }
}

type BeginAdmittedWrite = Box<dyn FnOnce(CacheWritePermit) + Send>;

#[derive(Default)]
pub(super) struct CacheWriteGate(Mutex<CacheWriteAdmission>);

#[derive(Default)]
struct CacheWriteAdmission {
    active: usize,
    waiting: VecDeque<BeginAdmittedWrite>,
    draining: bool,
}

impl fmt::Debug for CacheWriteGate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let admission = self.0.lock();
        formatter
            .debug_struct("CacheWriteGate")
            .field("active", &admission.active)
            .field("waiting", &admission.waiting.len())
            .finish()
    }
}

impl CacheWriteGate {
    fn admit(self: &Arc<Self>, begin: impl FnOnce(CacheWritePermit) + Send + 'static) {
        let mut admission = self.0.lock();
        if admission.active == MAX_ACTIVE_WRITES || admission.draining {
            admission.waiting.push_back(Box::new(begin));
            return;
        }
        admission.active += 1;
        drop(admission);
        begin(CacheWritePermit(self.clone()));
    }

    fn release(self: &Arc<Self>) {
        let mut admission = self.0.lock();
        admission.active -= 1;
        if admission.draining || admission.waiting.is_empty() {
            return;
        }

        // Dispatch outside the lock. A rejected queued write can drop its
        // permit synchronously, so let the current drainer admit the next one.
        admission.draining = true;
        while admission.active < MAX_ACTIVE_WRITES {
            let Some(begin) = admission.waiting.pop_front() else {
                break;
            };
            admission.active += 1;
            drop(admission);
            begin(CacheWritePermit(self.clone()));
            admission = self.0.lock();
        }
        admission.draining = false;
    }
}

#[derive(Debug)]
struct CacheWritePermit(Arc<CacheWriteGate>);

impl Drop for CacheWritePermit {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct PendingBytes {
    pending: Arc<AtomicUsize>,
    size: usize,
}

impl Drop for PendingBytes {
    fn drop(&mut self) {
        self.pending.fetch_sub(self.size, Ordering::AcqRel);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum CacheLeaseKey {
    Instance(StorageBucketCacheId),
    Body(CacheBodyId),
}

impl CacheLeaseKey {
    fn body(self) -> CacheBodyId {
        let Self::Body(id) = self else {
            unreachable!("body leases carry a body ID")
        };
        id
    }
}

pub(super) type CacheLeases = HashMap<CacheLeaseKey, Weak<CacheLease>>;

pub(super) struct CacheLease {
    key: CacheLeaseKey,
    store: Weak<super::StorageBucketRegistryHandle>,
}

impl fmt::Debug for CacheLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CacheLease")
            .field("key", &self.key)
            .finish()
    }
}

impl Drop for CacheLease {
    fn drop(&mut self) {
        if let Some(store) = self.store.upgrade() {
            let key = self.key;
            store.submit_cache(
                move |registry| {
                    registry.reclaim_unleased_cache_storage(key);
                    Ok(())
                },
                |_| {},
            );
        }
    }
}

impl BlobSource for CacheLease {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        let Some(store) = self.store.upgrade() else {
            complete(Err(io::Error::other("CacheStorage is closed")));
            return;
        };
        let body = self.key.body();
        store.submit_cache(
            move |registry| registry.database.read_cache_body(body, range),
            move |result| complete(result.map_err(io::Error::other)),
        );
    }
}

fn cache_quota_locator(bucket: &StorageBucketIdentity) -> StorageBucketLocator {
    if bucket.name() == IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME {
        StorageBucketLocator::default_bucket(bucket.storage_key())
    } else {
        bucket.locator()
    }
}

pub(super) fn select_entries(
    registry: &CacheRegistry,
    id: StorageBucketCacheId,
    query: Option<&StorageBucketCacheQuery>,
    limit: usize,
) -> Result<Vec<StoredCacheEntry>> {
    if query.is_some_and(|query| !query.ignore_method && !query.method.eq_ignore_ascii_case("GET"))
    {
        return Ok(Vec::new());
    }
    let url = query.map(|query| {
        let url = if query.ignore_search {
            cache_request_key_without_search_or_fragment(&query.request_url)
        } else {
            cache_request_key_without_fragment(&query.request_url)
        };
        (url, query.ignore_search)
    });
    registry.database.scan_cache_entries(
        id,
        url,
        |entry| {
            query.is_none_or(|query| {
                (query.ignore_method || entry.request.method.eq_ignore_ascii_case(&query.method))
                    && (query.ignore_vary
                        || vary_matches(&entry.head, &entry.request, &query.headers))
            })
        },
        limit,
    )
}

fn vary_matches(
    head: &FetchResponseHead,
    request: &StorageBucketCachedRequest,
    query_headers: &[(String, String)],
) -> bool {
    if !head.exposes_header("vary") {
        return true;
    }
    head.headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("vary"))
        .flat_map(|(_, fields)| fields.split(|byte| *byte == b','))
        .filter_map(|field| std::str::from_utf8(field.trim_ascii()).ok())
        .filter(|name| !name.is_empty())
        .all(|name| {
            name != "*"
                && cache_header_value(&request.headers, name)
                    == cache_header_value(query_headers, name)
        })
}

fn cache_metadata_size(
    url: &str,
    request: &StorageBucketCachedRequest,
    head: &FetchResponseHead,
) -> u64 {
    let request_headers = request
        .headers
        .iter()
        .map(|(name, value)| name.len() as u64 + value.len() as u64)
        .sum::<u64>();
    let response_headers = head
        .headers
        .iter()
        .map(|(name, value)| name.len() as u64 + value.len() as u64)
        .sum::<u64>();
    1u64.saturating_add(url.len() as u64)
        .saturating_add(request.method.len() as u64)
        .saturating_add(request.metadata.estimated_size_bytes())
        .saturating_add(request_headers)
        .saturating_add(response_headers)
}

#[cfg(test)]
mod tests {
    use super::super::StorageBucketRegistry;
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn cache_entry_commit_is_independent_of_retired_body_reclamation() -> Result<()> {
        let mut registry = StorageBucketRegistry::default();
        let bucket = registry
            .open_bucket("https://gc.test", "bucket")?
            .bucket_id();
        let cache = registry.cache.database.cache_open(bucket, "cache")?;
        let url = "https://gc.test/entry";
        let request = StorageBucketCachedRequest::default();
        let head = FetchResponseHead {
            body_is_null: false,
            metadata: Default::default(),
            status: 200,
            status_text: "OK".into(),
            headers: Vec::new(),
        };
        let publish = |registry: &mut StorageBucketRegistry, body| {
            registry.cache.publish_cache_entry_with_quota(
                bucket,
                Default::default(),
                u64::MAX,
                0,
                StagedCacheEntry {
                    cache,
                    body,
                    url,
                    url_without_fragment: url,
                    url_without_search: url,
                    request: &request,
                    response_head: &head,
                    usage_bytes: 3,
                },
            )
        };
        let current = |registry: &StorageBucketRegistry| {
            Ok::<_, anyhow::Error>(select_entries(&registry.cache, cache, None, 1)?[0].body)
        };
        let old = registry.cache.database.begin_cache_body(bucket)?;
        registry
            .cache
            .database
            .append_cache_body(old, std::iter::once(b"old"))?;
        assert_eq!(
            publish(&mut registry, old)?,
            StorageBucketCachePutOutcome::Stored
        );
        let new = registry.cache.database.begin_cache_body(bucket)?;
        registry
            .cache
            .database
            .append_cache_body(new, std::iter::once(b"new"))?;

        registry.cache.database.execute_cache_fault_sql(
            "CREATE TEMP TRIGGER fail_entry BEFORE INSERT ON cache_entries
             BEGIN SELECT RAISE(FAIL, 'injected entry transaction error'); END;",
        )?;
        assert!(publish(&mut registry, new).is_err());
        assert_eq!(current(&registry)?, old);
        registry.cache.database.execute_cache_fault_sql(
            "DROP TRIGGER fail_entry;
             CREATE TEMP TRIGGER fail_reap BEFORE DELETE ON cache_bodies
             BEGIN SELECT RAISE(FAIL, 'injected retired body reclamation error'); END;",
        )?;

        assert_eq!(
            publish(&mut registry, new)?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(current(&registry)?, new);
        assert_eq!(registry.cache.database.read_cache_body(new, 0..3)?, b"new");
        assert_eq!(registry.cache.database.cache_body_length(old)?, 3);
        assert!(
            registry
                .cache
                .pending_cache_reaps
                .contains(&CacheLeaseKey::Body(old))
        );
        registry
            .cache
            .database
            .execute_cache_fault_sql("DROP TRIGGER fail_reap;")?;
        registry.cache.retry_cache_reclamation();
        assert!(registry.cache.database.cache_body_length(old).is_err());
        assert!(registry.cache.pending_cache_reaps.is_empty());
        assert_eq!(current(&registry)?, new);
        Ok(())
    }

    #[test]
    fn bucket_delete_retries_body_reclamation_after_revocation() -> Result<()> {
        let origin = "https://bucket-gc.test";
        let mut registry = StorageBucketRegistry::default();
        let identity = registry.open_bucket(origin, "bucket")?;
        let bucket = identity.bucket_id();
        assert_eq!(
            registry.seed_cache_entry_for_test(
                &identity,
                "cache",
                "https://bucket-gc.test/entry",
                super::super::StorageBucketCachedResponse {
                    head: FetchResponseHead {
                        body_is_null: false,
                        metadata: Default::default(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: Vec::new(),
                    },
                    body: b"old".to_vec(),
                },
                3,
                0,
            )?,
            StorageBucketCachePutOutcome::Stored
        );
        let cache = registry
            .cache
            .database
            .cache_named(bucket, "cache")?
            .expect("stored cache");
        let body = select_entries(&registry.cache, cache, None, 1)?[0].body;
        registry.cache.database.execute_cache_fault_sql(
            "CREATE TEMP TRIGGER fail_bucket_reap BEFORE DELETE ON cache_bodies
             BEGIN SELECT RAISE(FAIL, 'injected bucket body reclamation error'); END;",
        )?;

        assert_eq!(
            registry.delete_bucket(origin, "bucket")?,
            Some(identity.clone())
        );
        assert!(
            registry
                .cache
                .database
                .cache_named(bucket, "cache")?
                .is_none()
        );
        assert!(registry.finish_bucket_deletion(&identity)?);
        assert_eq!(registry.cache.database.read_cache_body(body, 0..3)?, b"old");
        assert!(
            registry
                .cache
                .pending_cache_reaps
                .contains(&CacheLeaseKey::Body(body))
        );

        registry
            .cache
            .database
            .execute_cache_fault_sql("DROP TRIGGER fail_bucket_reap;")?;
        registry.cache.retry_cache_reclamation();
        assert!(registry.cache.database.cache_body_length(body).is_err());
        assert!(registry.cache.database.read_cache_body(body, 0..3).is_err());
        assert!(registry.cache.pending_cache_reaps.is_empty());
        Ok(())
    }

    #[test]
    fn pending_cache_writer_waits_for_a_slot() {
        let gate = Arc::new(CacheWriteGate::default());
        let (send, receive) = mpsc::channel();
        let admit = |gate: &Arc<CacheWriteGate>| {
            let send = send.clone();
            gate.admit(move |permit| send.send(permit).unwrap());
        };
        let mut active = Vec::new();
        for _ in 0..MAX_ACTIVE_WRITES {
            admit(&gate);
            active.push(receive.recv_timeout(Duration::from_secs(2)).unwrap());
        }
        // A failed deferred submission drops its permit synchronously. Each
        // release must leave the next waiter with the same drainer.
        for _ in 0..2 * MAX_ACTIVE_WRITES {
            gate.admit(drop);
        }
        admit(&gate);
        assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(active.pop());
        let waiting = receive.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(gate.0.lock().active, MAX_ACTIVE_WRITES);
        drop(waiting);
        drop(active);
        assert_eq!(gate.0.lock().active, 0);
    }
}
