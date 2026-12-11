//! Bucket metadata and cleanup run on the existing maintenance sequence.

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

pub struct SqlBucketMaintenance {
    store: SharedStorageBucketStore,
    sql: Option<ServiceClient>,
    operation: SqlBucketOperation,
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
    })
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

    fn execute(self, store: &SharedStorageBucketStore) -> Result<SqlBucketOperationValue> {
        match self {
            Self::Open {
                storage_key,
                name,
                expires,
                durability,
                quota,
                persisted,
            } => {
                let expired = store.registry()?.delete_bucket_if_expired(
                    &storage_key,
                    &name,
                    storage_bucket_current_unix_ms(),
                )?;
                if let Some(identity) = expired {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                let identity = store.registry()?.open_bucket_with_options(
                    &storage_key,
                    &name,
                    expires,
                    durability,
                    quota,
                    persisted,
                )?;
                Ok(SqlBucketOperationValue::Opened(identity))
            }
            Self::Keys { storage_key } => {
                let expired = store
                    .registry()?
                    .delete_expired_buckets(&storage_key, storage_bucket_current_unix_ms())?;
                for identity in expired {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                let store = store.registry()?;
                Ok(SqlBucketOperationValue::Keys {
                    names: store.keys_checked(&storage_key)?,
                })
            }
            Self::Delete { storage_key, name } => {
                let identity = store.registry()?.delete_bucket(&storage_key, &name)?;
                if let Some(identity) = identity {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                Ok(SqlBucketOperationValue::Complete)
            }
            Self::SetExpires { identity, expires } => {
                let mut store = store.registry()?;
                if !store.storage_service.bucket_identity_is_live(&identity) {
                    return Ok(SqlBucketOperationValue::Stale);
                }
                Ok(
                    if store.set_bucket_expires_for_identity(&identity, expires)? {
                        SqlBucketOperationValue::Complete
                    } else {
                        SqlBucketOperationValue::Stale
                    },
                )
            }
            Self::Expire { identity } => {
                let expired = {
                    let mut store = store.registry()?;
                    if store.bucket_deletion_is_pending(&identity)? {
                        Some(identity)
                    } else if store
                        .bucket_identity(identity.storage_key(), identity.name())
                        .as_ref()
                        == Some(&identity)
                    {
                        store.delete_bucket_if_expired(
                            identity.storage_key(),
                            identity.name(),
                            storage_bucket_current_unix_ms(),
                        )?
                    } else {
                        None
                    }
                };
                if let Some(identity) = expired {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                Ok(SqlBucketOperationValue::Complete)
            }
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

    pub fn execute(self) -> SqlBucketOperationResult {
        let result = if self.sql.as_ref().is_some_and(ServiceClient::is_closed) {
            Err("IndexedDB storage service is closed".into())
        } else {
            self.operation
                .execute(&self.store)
                .map_err(|error| error.to_string())
        };
        SqlBucketOperationResult { result }
    }

    pub fn dispatch(
        self,
        completion: impl FnOnce(SqlBucketOperationResult) + Send + 'static,
    ) -> std::result::Result<(), crate::StorageServiceDispatchError> {
        let service = self.store.storage_service();
        service.maintenance_queue.dispatch(
            move || self.execute(),
            move |result| {
                completion(result.unwrap_or_else(|error| SqlBucketOperationResult {
                    result: Err(error.to_string()),
                }));
            },
        )
    }
}
