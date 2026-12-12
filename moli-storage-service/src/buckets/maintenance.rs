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

struct BucketList {
    names: Result<Vec<String>>,
    expired: Vec<StorageBucketIdentity>,
}

impl BucketList {
    fn read(registry: &mut StorageBucketRegistry, key: &str) -> Result<Self> {
        let expired = registry.delete_expired_buckets(key, storage_bucket_current_unix_ms())?;
        // Revocation hides tombstones. Read the names in the same SQL turn,
        // even when cleanup must continue on the maintenance sequence.
        Ok(Self {
            names: registry.keys_checked(key),
            expired,
        })
    }

    fn finish(self, store: &SharedStorageBucketStore) -> Result<SqlBucketOperationValue> {
        for identity in self.expired {
            complete_storage_bucket_deletion(store, &identity)?;
        }
        Ok(SqlBucketOperationValue::Keys { names: self.names? })
    }
}

fn set_expires(
    registry: &mut StorageBucketRegistry,
    identity: StorageBucketIdentity,
    expires: Option<f64>,
) -> Result<SqlBucketOperationValue> {
    Ok(
        if registry.storage_service.bucket_identity_is_live(&identity)
            && registry.set_bucket_expires_for_identity(&identity, expires)?
        {
            SqlBucketOperationValue::Complete
        } else {
            SqlBucketOperationValue::Stale
        },
    )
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
                let open = move |registry: &mut StorageBucketRegistry, key: &str, name: &str| {
                    registry
                        .open_bucket_with_options(key, name, expires, durability, quota, persisted)
                };
                let opened = store.execute(move |registry| {
                    if let Some(expired) = registry.delete_bucket_if_expired(
                        &storage_key,
                        &name,
                        storage_bucket_current_unix_ms(),
                    )? {
                        return Ok(Err(expired));
                    }
                    open(registry, &storage_key, &name).map(Ok)
                })?;
                let identity = match opened {
                    Ok(identity) => identity,
                    Err(expired) => {
                        complete_storage_bucket_deletion(store, &expired)?;
                        store.execute(move |registry| {
                            open(registry, expired.storage_key(), expired.name())
                        })?
                    }
                };
                Ok(SqlBucketOperationValue::Opened(identity))
            }
            Self::Keys { storage_key } => store
                .execute(move |registry| BucketList::read(registry, &storage_key))?
                .finish(store),
            Self::Delete { storage_key, name } => {
                let identity =
                    store.execute(move |registry| registry.delete_bucket(&storage_key, &name))?;
                if let Some(identity) = identity {
                    complete_storage_bucket_deletion(store, &identity)?;
                }
                Ok(SqlBucketOperationValue::Complete)
            }
            Self::SetExpires { identity, expires } => {
                store.execute(move |registry| set_expires(registry, identity, expires))
            }
            Self::Expire { identity } => {
                let expired = store.execute(move |store| {
                    if store.bucket_deletion_is_pending(&identity)? {
                        Ok(Some(identity))
                    } else if store
                        .database
                        .by_name(identity.storage_key(), identity.name())?
                        .is_some_and(|(id, _)| id == identity.bucket_id())
                    {
                        store.delete_bucket_if_expired(
                            identity.storage_key(),
                            identity.name(),
                            storage_bucket_current_unix_ms(),
                        )
                    } else {
                        Ok(None)
                    }
                })?;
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
        let reply = move |result: Result<SqlBucketOperationValue>| {
            completion(SqlBucketOperationResult {
                result: result.map_err(|error| error.to_string()),
            });
        };
        let sql = self.sql;
        let check = move || {
            if sql.as_ref().is_some_and(ServiceClient::is_closed) {
                bail!("IndexedDB storage service is closed");
            }
            Ok(())
        };
        let store = self.store;
        match self.operation {
            SqlBucketOperation::Keys { storage_key } => {
                let owner = store.clone();
                store.submit_sql(
                    move |registry| {
                        check()?;
                        BucketList::read(registry, &storage_key)
                    },
                    move |result| match result {
                        Err(error) => reply(Err(error)),
                        Ok(list) if list.expired.is_empty() => reply(list.finish(&owner)),
                        Ok(list) => service.maintenance_queue.dispatch_or_complete(
                            move || list.finish(&owner),
                            move |result| reply(result.unwrap_or_else(|error| Err(error.into()))),
                        ),
                    },
                );
            }
            SqlBucketOperation::SetExpires { identity, expires } => {
                store.submit_sql(
                    move |registry| {
                        check()?;
                        set_expires(registry, identity, expires)
                    },
                    reply,
                );
            }
            operation => {
                return service.maintenance_queue.dispatch(
                    move || {
                        check()?;
                        operation.execute(&store)
                    },
                    move |result| reply(result.unwrap_or_else(|error| Err(error.into()))),
                );
            }
        }
        Ok(())
    }
}
