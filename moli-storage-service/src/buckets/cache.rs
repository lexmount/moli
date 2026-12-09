use super::{
    StorageBucketCacheId, StorageBucketCachePutOutcome, StorageBucketCacheQuery,
    StorageBucketCachedRequest, StorageBucketIdentity, StorageBucketRegistry, cache_header_value,
    cache_request_key_without_fragment, cache_request_key_without_search_or_fragment,
    database::{CacheBodyId, StagedCacheEntry, StoredCacheEntry},
    storage_bucket_current_unix_ms, storage_bucket_quota_owner,
};
use crate::{
    IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME, SharedStorageBucketStore, SharedStorageService,
    StorageBucketLocator, StorageServiceDispatchError, io_queue::StorageIoQueue,
};
use anyhow::{Context, Result, ensure};
use moli_fetch_types::FetchResponseHead;
use moli_file_api::{BlobData, BlobReadCompletion, BlobSource};
use parking_lot::Mutex;
use std::{
    collections::{HashMap, VecDeque},
    fmt, io,
    ops::Range,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

const MAX_ACTIVE_WRITES: usize = 32;
const MAX_PENDING_WRITE_BYTES: usize = 8 * 1024 * 1024;

/// A Handle pins a namespace only after its first operation reaches storage.
/// Holding a CacheStorage object across a clear retains its old identity.
#[derive(Clone, Debug)]
pub struct CacheStorageBucket {
    storage_key: String,
    identity: Arc<OnceLock<StorageBucketIdentity>>,
}

impl CacheStorageBucket {
    pub fn default_for(storage_key: String) -> Self {
        Self {
            storage_key,
            identity: Arc::new(OnceLock::new()),
        }
    }

    pub fn named(identity: StorageBucketIdentity) -> Self {
        Self {
            storage_key: identity.storage_key().to_owned(),
            identity: Arc::new(OnceLock::from(identity)),
        }
    }

    fn resolve(&self, registry: &mut StorageBucketRegistry) -> Result<StorageBucketIdentity> {
        let identity = match self.identity.get() {
            Some(identity) => identity.clone(),
            None => {
                let identity = registry
                    .open_bucket(&self.storage_key, IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME)?;
                self.identity.get_or_init(|| identity).clone()
            }
        };
        registry.check_cache_bucket(&identity)?;
        Ok(identity)
    }

    fn locator(&self) -> StorageBucketLocator {
        self.identity
            .get()
            .map(cache_quota_locator)
            .unwrap_or_else(|| StorageBucketLocator::default_bucket(&self.storage_key))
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
    Open(CacheStorageBucket, String),
    Has(CacheStorageBucket, String),
    CacheNames(CacheStorageBucket),
    DeleteCache(CacheStorageBucket, String),
    StorageMatch(CacheStorageBucket, Option<String>, StorageBucketCacheQuery),
    Match(CacheStorageCache, Option<StorageBucketCacheQuery>, bool),
    RequestKeys(CacheStorageCache, Option<StorageBucketCacheQuery>),
    DeleteEntries(CacheStorageCache, StorageBucketCacheQuery),
    BeginWrite(
        CacheStorageCache,
        String,
        StorageBucketCachedRequest,
        FetchResponseHead,
    ),
    Append(CacheStorageWrite, Vec<u8>),
    Commit(CacheStorageWrite, Vec<u8>),
}

#[derive(Debug)]
pub enum CacheStorageResult {
    Estimate(super::StorageBucketUsageSnapshot),
    Opened(CacheStorageCache),
    Boolean(bool),
    CacheNames(Vec<String>),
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
            | Self::BeginWrite(cache, ..) => cache_quota_locator(&cache.bucket),
            Self::Append(write, _) | Self::Commit(write, _) => {
                cache_quota_locator(&write.0.cache.bucket)
            }
        }
    }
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
        let finish =
            move |result: Result<Result<CacheStorageResult>, crate::StorageServiceTaskError>| {
                complete(
                    result
                        .map_err(|error| error.to_string())
                        .and_then(|result| result.map_err(|error| error.to_string())),
                );
            };
        if let CacheStorageOperation::Commit(write, tail) = operation {
            let locator = cache_quota_locator(&write.0.cache.bucket);
            return self.service.dispatch_quota_commit(
                locator,
                move |_reservation| client.commit(write, tail),
                finish,
            );
        }
        if let CacheStorageOperation::BeginWrite(cache, url, request, head) = operation {
            let queue = self.service.maintenance_queue.clone();
            let store = Arc::downgrade(&self.store);
            queue.ensure_started()?;
            self.store.cache_write_gate.admit(move |permit| {
                let completion = Arc::new(Mutex::new(Some(finish)));
                let delivered = completion.clone();
                let result = queue.dispatch(
                    move || {
                        let store = store.upgrade().context("CacheStorage is closed")?;
                        CacheStorageClient::new(store)
                            .begin_write(cache, url, request, head, permit)
                    },
                    move |result| {
                        if let Some(complete) = delivered.lock().take() {
                            complete(result);
                        }
                    },
                );
                if let Err(error) = result
                    && let Some(complete) = completion.lock().take()
                {
                    complete(Err(crate::StorageServiceTaskError::Dispatch(
                        error.to_string(),
                    )));
                }
            });
            return Ok(());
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
                finish(Ok(Err(anyhow::anyhow!(
                    "CacheStorage pending write limit reached"
                ))));
                return Ok(());
            }
            Some(PendingBytes { pending, size })
        } else {
            None
        };
        self.service.maintenance_queue.dispatch(
            move || {
                let _permit = permit;
                client.execute(operation)
            },
            finish,
        )
    }

    fn execute(&self, operation: CacheStorageOperation) -> Result<CacheStorageResult> {
        if let CacheStorageOperation::Estimate(locator) = operation {
            let owner = storage_bucket_quota_owner(&self.store, &locator)
                .context("CacheStorage bucket no longer exists")?;
            return owner.usage_snapshot().map(CacheStorageResult::Estimate);
        }
        let mut registry = self.store.lock();
        registry.retry_cache_reclamation();
        match operation {
            CacheStorageOperation::Open(bucket, name) => {
                let bucket = bucket.resolve(&mut registry)?;
                let id = registry.database.cache_open(bucket.bucket_id(), &name)?;
                let lease = self.acquire_lease(&mut registry, CacheLeaseKey::Instance(id));
                Ok(CacheStorageResult::Opened(CacheStorageCache {
                    bucket,
                    id,
                    _lease: lease,
                }))
            }
            CacheStorageOperation::Has(bucket, name) => {
                let bucket = bucket.resolve(&mut registry)?;
                Ok(CacheStorageResult::Boolean(
                    registry
                        .database
                        .cache_named(bucket.bucket_id(), &name)?
                        .is_some(),
                ))
            }
            CacheStorageOperation::CacheNames(bucket) => {
                let bucket = bucket.resolve(&mut registry)?;
                Ok(CacheStorageResult::CacheNames(
                    registry.database.cache_names(bucket.bucket_id())?,
                ))
            }
            CacheStorageOperation::DeleteCache(bucket, name) => {
                let bucket = bucket.resolve(&mut registry)?;
                let Some(id) = registry.database.cache_named(bucket.bucket_id(), &name)? else {
                    return Ok(CacheStorageResult::Boolean(false));
                };
                if registry.has_cache_lease(CacheLeaseKey::Instance(id)) {
                    registry.database.cache_detach(id)?;
                } else {
                    let retired = registry.database.cache_delete(id)?;
                    registry.reclaim_cache_bodies_after_commit(retired);
                }
                Ok(CacheStorageResult::Boolean(true))
            }
            CacheStorageOperation::StorageMatch(bucket, name, query) => {
                let bucket = bucket.resolve(&mut registry)?;
                let names = match name {
                    Some(name) => vec![name],
                    None => registry.database.cache_names(bucket.bucket_id())?,
                };
                for name in names {
                    let Some(id) = registry.database.cache_named(bucket.bucket_id(), &name)? else {
                        continue;
                    };
                    let entries = select_entries(&registry, id, Some(&query), 1)?;
                    if !entries.is_empty() {
                        return Ok(CacheStorageResult::Responses(
                            self.responses(&mut registry, entries),
                        ));
                    }
                }
                Ok(CacheStorageResult::Responses(Vec::new()))
            }
            CacheStorageOperation::Match(cache, query, all) => {
                registry.check_cache(&cache)?;
                let limit = if all { usize::MAX } else { 1 };
                let entries = select_entries(&registry, cache.id, query.as_ref(), limit)?;
                Ok(CacheStorageResult::Responses(
                    self.responses(&mut registry, entries),
                ))
            }
            CacheStorageOperation::RequestKeys(cache, query) => {
                registry.check_cache(&cache)?;
                if query.is_none() {
                    return Ok(CacheStorageResult::Requests(
                        registry.database.cache_request_keys(cache.id)?,
                    ));
                }
                let entries = select_entries(&registry, cache.id, query.as_ref(), usize::MAX)?;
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
                let entries = select_entries(&registry, cache.id, Some(&query), usize::MAX)?;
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
            | CacheStorageOperation::Estimate(_)
            | CacheStorageOperation::BeginWrite(..) => {
                unreachable!("cache commits and estimates reserve their own storage access")
            }
        }
    }

    fn begin_write(
        &self,
        cache: CacheStorageCache,
        request_url: String,
        request: StorageBucketCachedRequest,
        head: FetchResponseHead,
        permit: CacheWritePermit,
    ) -> Result<CacheStorageResult> {
        let mut registry = self.store.lock();
        registry.retry_cache_reclamation();
        registry.check_cache(&cache)?;
        let body = registry
            .database
            .begin_cache_body(cache.bucket.bucket_id())?;
        let body = self.acquire_lease(&mut registry, CacheLeaseKey::Body(body));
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

    fn commit(&self, write: CacheStorageWrite, tail: Vec<u8>) -> Result<CacheStorageResult> {
        let state = write.0.as_ref();
        let locator = cache_quota_locator(&state.cache.bucket);
        let owner = storage_bucket_quota_owner(&self.store, &locator)
            .context("StorageBucket quota owner is no longer live")?;
        let (quota, non_cache_usage) = owner.quota_and_non_cache_usage()?;
        let mut registry = self.store.lock();
        registry.check_cache(&state.cache)?;
        let bucket = state.cache.bucket.bucket_id();
        let body = state.body.key.body();
        if !tail.is_empty() {
            registry
                .database
                .append_cache_body(body, std::iter::once(tail))?;
        }
        let usage_bytes = cache_metadata_size(&state.request_url, &state.request, &state.head)
            .saturating_add(registry.database.cache_body_length(body)?);
        let url_without_fragment = cache_request_key_without_fragment(&state.request_url);
        let outcome = registry.publish_cache_entry_with_quota(
            bucket,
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
                legacy_position: None,
            },
        )?;
        Ok(CacheStorageResult::WriteFinished(outcome))
    }

    fn acquire_lease(
        &self,
        registry: &mut StorageBucketRegistry,
        key: CacheLeaseKey,
    ) -> Arc<CacheLease> {
        if let Some(lease) = registry.cache_leases.get(&key).and_then(Weak::upgrade) {
            return lease;
        }
        let lease = Arc::new(CacheLease {
            key,
            store: Arc::downgrade(&self.store),
            queue: self.service.maintenance_queue.clone(),
        });
        registry.cache_leases.insert(key, Arc::downgrade(&lease));
        lease
    }

    fn responses(
        &self,
        registry: &mut StorageBucketRegistry,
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

impl StorageBucketRegistry {
    pub(super) fn publish_cache_entry_with_quota(
        &mut self,
        bucket: super::StorageBucketId,
        quota: u64,
        non_cache_usage: u64,
        entry: StagedCacheEntry<'_>,
    ) -> Result<StorageBucketCachePutOutcome> {
        let replaced = self
            .database
            .cache_entry_usage(entry.cache, entry.url_without_fragment)?;
        let requested = non_cache_usage
            .saturating_add(self.database.cache_usage(bucket)?.saturating_sub(replaced))
            .saturating_add(entry.usage_bytes);
        if requested > quota {
            return Ok(StorageBucketCachePutOutcome::QuotaExceeded { quota, requested });
        }
        let retired = self.database.publish_cache_entry(entry)?;
        self.reclaim_cache_bodies_after_commit(retired);
        Ok(StorageBucketCachePutOutcome::Stored)
    }

    pub(super) fn check_cache_bucket(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Result<super::BucketRecord> {
        let (current, record) = self
            .database
            .by_id(identity.bucket_id())?
            .filter(|(current, record)| {
                current == identity
                    && record
                        .expires
                        .is_none_or(|expires| expires > storage_bucket_current_unix_ms())
            })
            .context("CacheStorage bucket no longer exists")?;
        debug_assert_eq!(&current, identity);
        Ok(record)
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
        for key in std::mem::take(&mut self.pending_cache_reaps) {
            self.reclaim_unleased_cache_storage(key);
        }
    }

    pub(super) fn reclaim_cache_bodies_after_commit(
        &mut self,
        bodies: impl IntoIterator<Item = CacheBodyId>,
    ) {
        for body in bodies {
            self.reclaim_unleased_cache_storage(CacheLeaseKey::Body(body));
        }
    }

    fn reclaim_unleased_cache_storage(&mut self, key: CacheLeaseKey) {
        if self.has_cache_lease(key) {
            return;
        }
        self.cache_leases.remove(&key);
        let result = match key {
            CacheLeaseKey::Instance(id) => self
                .database
                .cache_delete_detached(id)
                .map(|retired| self.reclaim_cache_bodies_after_commit(retired)),
            CacheLeaseKey::Body(id) => self.database.reap_cache_body(id),
        };
        if result.is_err() {
            self.pending_cache_reaps.insert(key);
        } else {
            self.pending_cache_reaps.remove(&key);
        }
    }
}

type BeginAdmittedWrite = Box<dyn FnOnce(CacheWritePermit) + Send>;

#[derive(Default)]
pub(super) struct CacheWriteGate(Mutex<CacheWriteAdmission>);

#[derive(Default)]
struct CacheWriteAdmission {
    active: usize,
    waiting: VecDeque<BeginAdmittedWrite>,
    ready: VecDeque<BeginAdmittedWrite>,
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
        if admission.active == MAX_ACTIVE_WRITES {
            admission.waiting.push_back(Box::new(begin));
            return;
        }
        admission.active += 1;
        drop(admission);
        begin(CacheWritePermit(self.clone()));
    }

    fn release(self: &Arc<Self>) {
        let drain = {
            let mut admission = self.0.lock();
            let Some(waiting) = admission.waiting.pop_front() else {
                admission.active -= 1;
                return;
            };
            admission.ready.push_back(waiting);
            !std::mem::replace(&mut admission.draining, true)
        };
        if drain {
            loop {
                let ready = {
                    let mut admission = self.0.lock();
                    let ready = admission.ready.pop_front();
                    if ready.is_none() {
                        admission.draining = false;
                    }
                    ready
                };
                let Some(ready) = ready else { return };
                ready(CacheWritePermit(self.clone()));
            }
        }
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
    queue: StorageIoQueue,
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
        let store = self.store.clone();
        let key = self.key;
        let _ = self.queue.dispatch(
            move || {
                if let Some(store) = store.upgrade() {
                    store.lock().reclaim_unleased_cache_storage(key);
                }
            },
            |_| {},
        );
    }
}

impl BlobSource for CacheLease {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        let store = self.store.clone();
        let body = self.key.body();
        let completion = Arc::new(Mutex::new(Some(complete)));
        let dispatched = completion.clone();
        if let Err(error) = self.queue.dispatch(
            move || {
                let store = store
                    .upgrade()
                    .ok_or_else(|| io::Error::other("CacheStorage is closed"))?;
                store
                    .lock()
                    .database
                    .read_cache_body(body, range)
                    .map_err(io::Error::other)
            },
            move |result| {
                if let Some(complete) = dispatched.lock().take() {
                    complete(result.map_err(io::Error::other).and_then(|result| result));
                }
            },
        ) && let Some(complete) = completion.lock().take()
        {
            complete(Err(io::Error::other(error)));
        }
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
    registry: &StorageBucketRegistry,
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
            Ok(query
                .is_none_or(|query| {
                    (query.ignore_method
                        || entry.request.method.eq_ignore_ascii_case(&query.method))
                        && (query.ignore_vary || vary_matches(&entry, query))
                })
                .then_some(entry))
        },
        limit,
    )
}

fn vary_matches(entry: &StoredCacheEntry, query: &StorageBucketCacheQuery) -> bool {
    entry
        .head
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("vary"))
        .flat_map(|(_, fields)| fields.split(|byte| *byte == b','))
        .filter_map(|field| std::str::from_utf8(field.trim_ascii()).ok())
        .filter(|name| !name.is_empty())
        .all(|name| {
            name != "*"
                && cache_header_value(&entry.request.headers, name)
                    == cache_header_value(&query.headers, name)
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
        .saturating_add(request_headers)
        .saturating_add(response_headers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn cache_entry_commit_is_independent_of_retired_body_reclamation() -> Result<()> {
        let mut registry = StorageBucketRegistry::default();
        let bucket = registry
            .open_bucket("https://gc.test", "bucket")?
            .bucket_id();
        let cache = registry.database.cache_open(bucket, "cache")?;
        let url = "https://gc.test/entry";
        let request = StorageBucketCachedRequest {
            method: "GET".into(),
            headers: Vec::new(),
        };
        let head = FetchResponseHead {
            metadata: Default::default(),
            status: 200,
            status_text: "OK".into(),
            headers: Vec::new(),
        };
        let publish = |registry: &mut StorageBucketRegistry, body| {
            registry.publish_cache_entry_with_quota(
                bucket,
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
                    legacy_position: None,
                },
            )
        };
        let current = |registry: &StorageBucketRegistry| {
            Ok::<_, anyhow::Error>(select_entries(registry, cache, None, 1)?[0].body)
        };
        let old = registry.database.begin_cache_body(bucket)?;
        registry
            .database
            .append_cache_body(old, std::iter::once(b"old"))?;
        assert_eq!(
            publish(&mut registry, old)?,
            StorageBucketCachePutOutcome::Stored
        );
        let new = registry.database.begin_cache_body(bucket)?;
        registry
            .database
            .append_cache_body(new, std::iter::once(b"new"))?;

        registry.database.execute_cache_fault_sql(
            "CREATE TEMP TRIGGER fail_entry BEFORE INSERT ON cache_entries
             BEGIN SELECT RAISE(FAIL, 'injected entry transaction error'); END;",
        )?;
        assert!(publish(&mut registry, new).is_err());
        assert_eq!(current(&registry)?, old);
        registry.database.execute_cache_fault_sql(
            "DROP TRIGGER fail_entry;
             CREATE TEMP TRIGGER fail_reap BEFORE DELETE ON cache_bodies
             BEGIN SELECT RAISE(FAIL, 'injected retired body reclamation error'); END;",
        )?;

        assert_eq!(
            publish(&mut registry, new)?,
            StorageBucketCachePutOutcome::Stored
        );
        assert_eq!(current(&registry)?, new);
        assert_eq!(registry.database.read_cache_body(new, 0..3)?, b"new");
        assert_eq!(registry.database.cache_body_length(old)?, 3);
        assert!(
            registry
                .pending_cache_reaps
                .contains(&CacheLeaseKey::Body(old))
        );
        registry
            .database
            .execute_cache_fault_sql("DROP TRIGGER fail_reap;")?;
        registry.retry_cache_reclamation();
        assert!(registry.database.cache_body_length(old).is_err());
        assert!(registry.pending_cache_reaps.is_empty());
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
            registry.put_cache_entry_for_identity(
                &identity,
                "cache",
                "https://bucket-gc.test/entry",
                super::super::StorageBucketCachedResponse {
                    head: FetchResponseHead {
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
            .database
            .cache_named(bucket, "cache")?
            .expect("stored cache");
        let body = select_entries(&registry, cache, None, 1)?[0].body;
        registry.database.execute_cache_fault_sql(
            "CREATE TEMP TRIGGER fail_bucket_reap BEFORE DELETE ON cache_bodies
             BEGIN SELECT RAISE(FAIL, 'injected bucket body reclamation error'); END;",
        )?;

        assert_eq!(
            registry.delete_bucket(origin, "bucket")?,
            Some(identity.clone())
        );
        assert!(registry.database.cache_named(bucket, "cache")?.is_none());
        assert!(registry.finish_bucket_deletion(&identity)?);
        assert_eq!(registry.database.read_cache_body(body, 0..3)?, b"old");
        assert!(
            registry
                .pending_cache_reaps
                .contains(&CacheLeaseKey::Body(body))
        );

        registry
            .database
            .execute_cache_fault_sql("DROP TRIGGER fail_bucket_reap;")?;
        assert_eq!(registry.delete_bucket(origin, "bucket")?, None);
        assert!(registry.database.cache_body_length(body).is_err());
        assert!(registry.database.read_cache_body(body, 0..3).is_err());
        assert!(registry.pending_cache_reaps.is_empty());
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
