use super::IndexedDbManager;
use moli_indexeddb::sqlite::service::{Service, ServiceConfig};
use parking_lot::Mutex;
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, Weak},
};

pub type SharedIndexedDbManager = Arc<Mutex<IndexedDbManager>>;

#[derive(Clone)]
pub struct WeakIndexedDbManager {
    inner: Weak<Mutex<IndexedDbManager>>,
}

impl WeakIndexedDbManager {
    pub(crate) fn upgrade(&self) -> Option<SharedIndexedDbManager> {
        self.inner.upgrade()
    }
}

impl fmt::Debug for WeakIndexedDbManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WeakIndexedDbManager")
            .field("is_alive", &self.inner.strong_count().gt(&0))
            .finish()
    }
}

pub fn new_indexed_db_manager(
    root: PathBuf,
) -> std::result::Result<SharedIndexedDbManager, String> {
    new_sqlite_indexed_db_manager(root, Default::default())
}

/// Initialize and recover storage before starting its Page/Worker event loops.
pub fn new_sqlite_indexed_db_manager(
    root: PathBuf,
    config: ServiceConfig,
) -> std::result::Result<SharedIndexedDbManager, String> {
    Service::on_disk(root, config)
        .map(shared_indexed_db_manager)
        .map_err(|error| error.to_string())
}

/// Defer recovery on the enclosing partition's SQL executor.
pub fn new_sqlite_indexed_db_manager_with_runtime(
    root: PathBuf,
    config: ServiceConfig,
    runtime: moli_sqlite::RuntimeHandle,
    fresh_partition: bool,
) -> std::result::Result<SharedIndexedDbManager, String> {
    Service::deferred_on_disk(root, config, runtime, fresh_partition)
        .map(shared_indexed_db_manager)
        .map_err(|error| error.to_string())
}

fn shared_indexed_db_manager(service: Service) -> SharedIndexedDbManager {
    Arc::new(Mutex::new(IndexedDbManager::with_sqlite_service(service)))
}

#[cfg(test)]
pub(crate) fn new_test_indexed_db_manager() -> SharedIndexedDbManager {
    let service =
        Service::in_memory_for_test(ServiceConfig::default()).expect("test IndexedDB manager");
    shared_indexed_db_manager(service)
}

pub fn downgrade_indexed_db_manager(manager: &SharedIndexedDbManager) -> WeakIndexedDbManager {
    WeakIndexedDbManager {
        inner: Arc::downgrade(manager),
    }
}

/// Host-side cleanup, called outside V8. Native SQL work runs on storage workers.
pub fn clear_indexed_db_origin(
    manager: &SharedIndexedDbManager,
    origin: &str,
) -> std::result::Result<(), String> {
    let sql = manager.lock().sqlite_service();
    sql.prepare_clear_owner(origin.as_bytes().to_vec())
        .and_then(|clear| clear.execute())
        .map_err(|error| error.to_string())
}

/// Host-side cleanup; the scope fence also excludes newly created owners.
pub fn clear_indexed_db_origins_with_prefix(
    manager: &SharedIndexedDbManager,
    origin_prefix: &str,
) -> std::result::Result<(), String> {
    let sql = manager.lock().sqlite_service();
    sql.prepare_clear_owners_with_prefix(origin_prefix.as_bytes().to_vec())
        .and_then(|clear| clear.execute())
        .map_err(|error| error.to_string())
}

pub fn indexed_db_origin_usage_bytes(
    manager: &SharedIndexedDbManager,
    origin: &str,
) -> std::result::Result<u64, String> {
    manager
        .lock()
        .origin_usage_bytes(origin)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_bootstrap::indexed_db::{Key, ObjectStoreOptions, TransactionMode};

    #[test]
    fn weak_indexed_db_manager_expires_with_last_strong_owner() {
        let weak = {
            let manager = new_test_indexed_db_manager();
            let weak = downgrade_indexed_db_manager(&manager);
            assert!(weak.upgrade().is_some());
            weak
        };

        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn indexed_db_origin_usage_reads_shared_manager_usage() {
        let manager = new_test_indexed_db_manager();
        let origin = "https://usage-helper.example";
        {
            use moli_indexeddb::sqlite::service::Command;
            let service = manager.lock().sqlite_service();
            let (sender, receiver) = std::sync::mpsc::channel();
            let client = service
                .resolve(origin.as_bytes().to_vec(), "app".into(), move |reply| {
                    sender.send(reply).unwrap();
                })
                .unwrap();
            receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .result
                .unwrap();
            let execute = |command| {
                let (sender, receiver) = std::sync::mpsc::channel();
                client
                    .submit(command, move |reply| {
                        sender.send(reply).unwrap();
                    })
                    .unwrap();
                receiver
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .result
                    .unwrap()
            };
            let transaction = client.allocate_transaction_handle().unwrap();
            execute(Command::Begin {
                transaction,
                mode: TransactionMode::VersionChange,
                durability: moli_indexeddb::TransactionDurability::Strict,
                stores: Default::default(),
                version: Some(1),
                admission: None,
            });
            let sql_store_id = client.allocate_store_id().unwrap();
            execute(Command::CreateStore {
                store: sql_store_id,
                transaction,
                name: "items".into(),
                options: ObjectStoreOptions::default(),
            });
            execute(Command::Write {
                transaction,
                store: sql_store_id,
                key: Some(Key::from("alpha")),
                value: b"first".to_vec().into(),
                indexes: vec![],
                add_only: false,
                quota: None,
            });
            assert_eq!(indexed_db_origin_usage_bytes(&manager, origin).unwrap(), 0);
            execute(Command::Commit {
                transaction,
                quota: None,
            });
        }

        assert!(
            indexed_db_origin_usage_bytes(&manager, origin).expect("usage should be readable") > 0
        );
        assert_eq!(
            indexed_db_origin_usage_bytes(&manager, "https://other.example")
                .expect("other origin usage should be readable"),
            0
        );
    }
}
