//! Metadata runs on the database FIFO. Only a pending reopen spans multiple turns.

use super::*;

#[cfg(test)]
mod tests;
use moli_indexeddb::sqlite::service::ServiceClient;

#[derive(Debug)]
pub enum SqlBucketOperation {
    Open {
        storage_key: String,
        name: String,
        expires: Option<f64>,
        durability: Option<StorageBucketDurability>,
        quota: Option<u64>,
        persisted: Option<bool>,
    },
    Keys {
        storage_key: String,
    },
    Delete {
        storage_key: String,
        name: String,
    },
    SetExpires {
        identity: StorageBucketIdentity,
        expires: Option<f64>,
    },
    Expire {
        identity: StorageBucketIdentity,
    },
}

#[derive(Debug)]
pub enum SqlBucketOperationValue {
    Opened(StorageBucketIdentity),
    Keys { names: Vec<String> },
    Complete,
    Stale,
}

#[derive(Debug)]
pub struct SqlBucketOperationResult {
    pub result: std::result::Result<SqlBucketOperationValue, String>,
}

// A cache request follows the last mutation already admitted for its name,
// even if that mutation has to resume after a two-turn reopen.
type Handoff = Box<dyn FnOnce() + Send>;
type Mutations = BTreeMap<u64, Vec<Handoff>>;
type BucketNames = BTreeMap<Arc<str>, BTreeMap<Arc<str>, Mutations>>;

#[derive(Default, Clone)]
pub(super) struct PendingBucketChanges(Arc<Mutex<BucketNames>>);

struct PendingChange {
    changes: PendingBucketChanges,
    storage_key: Arc<str>,
    name: Arc<str>,
    order: u64,
}

pub(super) struct PendingCache<'a>(parking_lot::MappedMutexGuard<'a, Vec<Handoff>>);

impl PendingCache<'_> {
    pub(super) fn defer(mut self, submit: impl FnOnce() + Send + 'static) {
        self.0.push(Box::new(submit));
    }
}

impl PendingBucketChanges {
    fn begin(&self, op: &SqlBucketOperation) -> Option<PendingChange> {
        let name = match op {
            // An ordinary open preserves the quota and lifetime of a live
            // identity. A new identity cannot have any existing cache handles.
            SqlBucketOperation::Open {
                expires: None,
                quota: None,
                ..
            } => return None,
            SqlBucketOperation::Open { name, .. } | SqlBucketOperation::Delete { name, .. } => name,
            SqlBucketOperation::Expire { identity }
            | SqlBucketOperation::SetExpires { identity, .. } => identity.name(),
            // Enumeration only retires identities already rejected by is_live.
            SqlBucketOperation::Keys { .. } => return None,
        };
        let storage_key = Arc::<str>::from(op.storage_key());
        let name = Arc::<str>::from(name);
        let mut active = self.0.lock();
        let pending = active
            .entry(storage_key.clone())
            .or_default()
            .entry(name.clone())
            .or_default();
        let order = pending.last_key_value().map_or(0, |(id, _)| id + 1);
        pending.insert(order, Vec::new());
        Some(PendingChange {
            changes: self.clone(),
            storage_key,
            name,
            order,
        })
    }

    pub(super) fn pending(&self, id: &StorageBucketIdentity) -> Option<PendingCache<'_>> {
        if id.name() == IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME {
            return None;
        }
        parking_lot::MutexGuard::try_map(self.0.lock(), |active| {
            let pending = active.get_mut(id.storage_key())?.get_mut(id.name())?;
            Some(pending.last_entry()?.into_mut())
        })
        .ok()
        .map(PendingCache)
    }
}

impl Drop for PendingChange {
    fn drop(&mut self) {
        loop {
            let mut active = self.changes.0.lock();
            let names = active
                .get_mut(&self.storage_key)
                .expect("pending storage key");
            let pending = names.get_mut(&self.name).expect("pending bucket");
            let waiters = std::mem::take(pending.get_mut(&self.order).expect("pending change"));
            // A rejected or concurrent submission may finish out of order.
            if let Some((_, earlier)) = pending.range_mut(..self.order).next_back() {
                earlier.extend(waiters);
            } else if !waiters.is_empty() {
                // Leave this entry visible during handoff so later cache calls
                // cannot overtake these submissions. Never submit under the lock.
                drop(active);
                for submit in waiters {
                    submit();
                }
                continue;
            }
            pending.remove(&self.order);
            if pending.is_empty() {
                names.remove(&self.name);
                if names.is_empty() {
                    active.remove(&self.storage_key);
                }
            }
            return;
        }
    }
}

pub struct SqlBucketMaintenance {
    store: SharedStorageBucketStore,
    sql: Option<ServiceClient>,
    operation: SqlBucketOperation,
    pending_change: Option<PendingChange>,
}

pub fn prepare_sql_bucket_maintenance(
    store: &SharedStorageBucketStore,
    operation: SqlBucketOperation,
) -> Result<SqlBucketMaintenance> {
    let sql = store
        .indexed_db_manager
        .as_ref()
        .map(|manager| manager.lock().sqlite_service());
    if sql.as_ref().is_some_and(ServiceClient::is_closed) {
        bail!("IndexedDB storage service is closed");
    }
    Ok(SqlBucketMaintenance {
        store: store.clone(),
        sql,
        operation,
        pending_change: None,
    })
}

// A committed tombstone hides the old identity immediately. A replacement
// cannot claim its name until all backends have released the tombstone.
enum BucketChange {
    Ready(SqlBucketOperationValue),
    Retire(Vec<StorageBucketIdentity>, Result<SqlBucketOperationValue>),
    Reopen(StorageBucketIdentity, BucketOptions),
}

impl BucketChange {
    async fn finish(self, store: &SharedStorageBucketStore) -> Result<SqlBucketOperationValue> {
        match self {
            Self::Ready(value) => Ok(value),
            Self::Retire(deleted, value) => {
                for identity in deleted {
                    store.complete_deletion(identity, None).await?;
                }
                value
            }
            Self::Reopen(old, options) => {
                store.complete_deletion(old.clone(), None).await?;
                store
                    .database
                    .execute(move |registry| {
                        registry
                            .open_bucket_with_options(
                                old.storage_key(),
                                old.name(),
                                options.expires,
                                options.durability,
                                options.quota,
                                options.persisted,
                            )
                            .map(SqlBucketOperationValue::Opened)
                    })
                    .await
            }
        }
    }
}

impl SqlBucketOperation {
    fn storage_key(&self) -> &str {
        match self {
            Self::Open { storage_key, .. }
            | Self::Keys { storage_key }
            | Self::Delete { storage_key, .. } => storage_key,
            Self::SetExpires { identity, .. } | Self::Expire { identity } => identity.storage_key(),
        }
    }

    // A name can span two SQL turns only when an expired or previously
    // deleted bucket is reopened. Keep just that name ordered until the
    // replacement has been published, even for open/delete/open sequences.
    fn follows_reopen(&self, id: &StorageBucketIdentity) -> bool {
        self.storage_key() == id.storage_key()
            && match self {
                Self::Open { name, .. } | Self::Delete { name, .. } => name == id.name(),
                Self::Keys { .. } => true,
                Self::Expire { identity } | Self::SetExpires { identity, .. } => {
                    identity.name() == id.name()
                }
            }
    }

    fn apply(self, registry: &mut StorageBucketRegistry) -> Result<BucketChange> {
        use SqlBucketOperationValue::{Complete, Keys, Opened, Stale};
        let now = storage_bucket_current_unix_ms();
        let mut deleted = Vec::new();
        let value = match self {
            Self::Open {
                storage_key,
                name,
                expires,
                durability,
                quota,
                persisted,
            } => {
                if let Some(expired) =
                    registry.delete_bucket_if_expired(&storage_key, &name, now)?
                {
                    return Ok(BucketChange::Reopen(
                        expired,
                        BucketOptions {
                            expires,
                            durability,
                            quota,
                            persisted,
                        },
                    ));
                }
                registry
                    .open_bucket_with_options(
                        &storage_key,
                        &name,
                        expires,
                        durability,
                        quota,
                        persisted,
                    )
                    .map(Opened)
            }
            Self::Keys { storage_key } => {
                deleted = registry.delete_expired_buckets(&storage_key, now)?;
                // Preserve cleanup even if enumerating the remaining names fails.
                registry
                    .keys_checked(&storage_key)
                    .map(|names| Keys { names })
            }
            Self::Delete { storage_key, name } => {
                deleted.extend(registry.delete_bucket(&storage_key, &name)?);
                Ok(Complete)
            }
            Self::SetExpires { identity, expires } => Ok(
                if registry
                    .live_named_record(identity.storage_key(), identity.bucket_id())?
                    .is_some()
                    && registry.set_bucket_expires_for_identity(&identity, expires)?
                {
                    Complete
                } else {
                    Stale
                },
            ),
            Self::Expire { identity } => {
                if registry.bucket_deletion_is_pending(&identity)? {
                    deleted.push(identity);
                } else if registry
                    .database
                    .by_name(identity.storage_key(), identity.name())?
                    .is_some_and(|(id, _)| id == identity.bucket_id())
                {
                    deleted.extend(registry.delete_bucket_if_expired(
                        identity.storage_key(),
                        identity.name(),
                        now,
                    )?);
                }
                Ok(Complete)
            }
        };
        if deleted.is_empty() {
            value.map(BucketChange::Ready)
        } else {
            Ok(BucketChange::Retire(deleted, value))
        }
    }
}

impl SqlBucketMaintenance {
    pub fn locator(&self) -> StorageBucketLocator {
        StorageBucketLocator::default_bucket(self.operation.storage_key().to_owned())
    }

    pub fn needs_background_dispatch(&self) -> bool {
        self.sql.is_some()
    }

    fn apply(self, registry: &mut StorageBucketRegistry) -> Result<BucketChange> {
        if self.sql.as_ref().is_some_and(ServiceClient::is_closed) {
            bail!("IndexedDB storage service is closed");
        }
        self.operation.apply(registry)
    }

    pub fn execute(self) -> SqlBucketOperationResult {
        // Standalone hosts share dispatch and ordering, waiting only off-runtime.
        if self.store.runtime.is_current() {
            return SqlBucketOperationResult::from_result(Err(
                moli_sqlite::RuntimeError::OwnRuntime.into(),
            ));
        }
        let (send, receipt) = std::sync::mpsc::channel();
        if let Err(error) = self.dispatch(move |result| {
            let _ = send.send(result);
        }) {
            return SqlBucketOperationResult::from_result(Err(error.into()));
        }
        receipt
            .recv()
            .unwrap_or_else(|error| SqlBucketOperationResult::from_result(Err(error.into())))
    }

    pub fn dispatch(
        mut self,
        completion: impl FnOnce(SqlBucketOperationResult) + Send + 'static,
    ) -> std::result::Result<(), crate::StorageServiceDispatchError> {
        if self.store.service.coordination.is_closed() {
            return Err(crate::StorageServiceDispatchError::QueueClosed);
        }
        let store = self.store.clone();
        let reply = Arc::new(Mutex::new(Some(completion)));
        let deferred = reply.clone();
        self.pending_change = store.changes.begin(&self.operation);
        store.submit_sql(
            move |registry| {
                self.start(registry, move |result| {
                    let finish = deferred.lock().take().expect("bucket cleanup reply");
                    finish(SqlBucketOperationResult::from_result(result));
                })
            },
            move |result| {
                if let Some(result) = result.transpose() {
                    let finish = reply.lock().take().expect("bucket SQL reply");
                    finish(SqlBucketOperationResult::from_result(result));
                }
            },
        );
        Ok(())
    }

    fn start(
        self,
        registry: &mut StorageBucketRegistry,
        finish: impl FnOnce(Result<SqlBucketOperationValue>) + Send + 'static,
    ) -> Result<Option<SqlBucketOperationValue>> {
        let owner = self.store.clone();
        let mut previous = Vec::new();
        let mut release = Vec::new();
        // Keep only unfinished two-turn opens. Append conflicting requests
        // in SQL admission order. Enumeration joins every such name in scope.
        registry.reopening.retain_mut(|(id, tail)| {
            if !matches!(
                tail.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ) {
                return false;
            }
            if self.operation.follows_reopen(id) {
                let (done, next) = tokio::sync::oneshot::channel();
                previous.push(std::mem::replace(tail, next));
                release.push(done);
            }
            true
        });
        let change = if previous.is_empty() {
            let change = self.apply(registry)?;
            if let BucketChange::Ready(value) = change {
                return Ok(Some(value));
            }
            if let BucketChange::Reopen(ref id, _) = change {
                let (done, next) = tokio::sync::oneshot::channel();
                registry.reopening.push((id.clone(), next));
                release.push(done);
            }
            Continuation::Cleanup(change)
        } else {
            Continuation::Resume(self)
        };
        let store = owner.clone();
        let task = owner.service.coordination.track_future(async move {
            let result = async move {
                let _release = release;
                for receipt in previous {
                    let _ = receipt.await;
                }
                let change = match change {
                    Continuation::Cleanup(change) => change,
                    Continuation::Resume(job) => {
                        store
                            .database
                            .execute(move |registry| job.apply(registry))
                            .await?
                    }
                };
                change.finish(&store).await
            }
            .await;
            finish(result);
        });
        owner.spawn(task)?;
        Ok(None)
    }
}

enum Continuation {
    Cleanup(BucketChange),
    Resume(SqlBucketMaintenance),
}

impl SqlBucketOperationResult {
    fn from_result(result: Result<SqlBucketOperationValue>) -> Self {
        Self {
            result: result.map_err(|error| error.to_string()),
        }
    }
}
