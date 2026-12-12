//! Metadata runs on the database FIFO. Cross-store cleanup uses maintenance.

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

// CacheStorage can trust a hot identity except while a submitted operation
// may change that particular name. The SQL turn owns the name until commit
// or rollback. Rejection drops it too, without mutating the active snapshot.
type BucketName = (String, String);

#[derive(Default)]
pub(super) struct PendingBucketChanges(Mutex<Vec<std::sync::Weak<BucketName>>>);

impl PendingBucketChanges {
    fn begin(&self, op: &SqlBucketOperation) -> Option<Arc<BucketName>> {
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
        let bucket = Arc::new((op.storage_key().to_owned(), name.to_owned()));
        let mut pending = self.0.lock();
        pending.retain(|entry| entry.strong_count() > 0);
        pending.push(Arc::downgrade(&bucket));
        Some(bucket)
    }

    pub(super) fn affects(&self, id: &StorageBucketIdentity) -> bool {
        id.name() != IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME
            && self
                .0
                .lock()
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .any(|key| key.0 == id.storage_key() && key.1 == id.name())
    }
}

pub struct SqlBucketMaintenance {
    store: SharedStorageBucketStore,
    sql: Option<ServiceClient>,
    operation: SqlBucketOperation,
    pending_change: Option<Arc<BucketName>>,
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
    Reopen(Arc<StorageBucketIdentity>, BucketOptions),
    AfterReopen(Arc<StorageBucketIdentity>, SqlBucketMaintenance),
}

impl BucketChange {
    fn finish(self, store: &SharedStorageBucketStore) -> Result<SqlBucketOperationValue> {
        match self {
            Self::Ready(value) => Ok(value),
            Self::Retire(deleted, value) => {
                for identity in deleted {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                value
            }
            Self::Reopen(old, options) => {
                complete_storage_bucket_deletion(store, &old)?;
                store.execute(move |registry| {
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
            }
            Self::AfterReopen(_name, job) => job.run(),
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
                Self::Expire { .. } | Self::SetExpires { .. } => false,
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
                        Arc::new(expired),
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
                if registry.storage_service.bucket_identity_is_live(&identity)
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

    fn run(self) -> Result<SqlBucketOperationValue> {
        let store = self.store.clone();
        store
            .execute(move |registry| self.apply(registry))?
            .finish(&store)
    }

    pub fn execute(mut self) -> SqlBucketOperationResult {
        self.pending_change = self.store.changes.begin(&self.operation);
        SqlBucketOperationResult::from_result(self.run())
    }

    pub fn dispatch(
        mut self,
        completion: impl FnOnce(SqlBucketOperationResult) + Send + 'static,
    ) -> std::result::Result<(), crate::StorageServiceDispatchError> {
        let store = self.store.clone();
        let reply = Arc::new(Mutex::new(Some(completion)));
        let cleanup = reply.clone();
        self.pending_change = store.changes.begin(&self.operation);
        store.submit_sql(
            move |registry| {
                let owner = self.store.clone();
                registry.reopening.retain(|name| name.strong_count() > 0);
                let change = if let Some(name) = registry
                    .reopening
                    .iter()
                    .filter_map(std::sync::Weak::upgrade)
                    .find(|name| self.operation.follows_reopen(name))
                {
                    BucketChange::AfterReopen(name, self)
                } else {
                    self.apply(registry)?
                };
                match change {
                    BucketChange::Ready(value) => return Ok(Some(value)),
                    BucketChange::Reopen(ref name, _) => {
                        registry.reopening.push(Arc::downgrade(name))
                    }
                    _ => {}
                }
                // Transfer responsibility before yielding the SQL turn. The
                // shutdown barrier can then drain all producers of cleanup.
                let finish = cleanup.lock().take().expect("bucket cleanup reply");
                registry
                    .storage_service
                    .maintenance_queue
                    .dispatch_or_complete(
                        move || change.finish(&owner),
                        move |result| {
                            finish(SqlBucketOperationResult::from_result(
                                result.unwrap_or_else(|error| Err(error.into())),
                            ))
                        },
                    );
                Ok(None)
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
}

impl SqlBucketOperationResult {
    fn from_result(result: Result<SqlBucketOperationValue>) -> Self {
        Self {
            result: result.map_err(|error| error.to_string()),
        }
    }
}
