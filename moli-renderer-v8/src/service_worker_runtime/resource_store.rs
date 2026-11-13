use std::{collections::BTreeMap, path::PathBuf};

use anyhow::Result;
use url::Url;

use crate::worker::{WorkerScriptKind, WorkerScriptResource};

use super::{
    ids::ServiceWorkerVersionId,
    jobs::ServiceWorkerRegistrationKey,
    registration::{ServiceWorkerNavigationPreloadState, ServiceWorkerUpdateViaCache},
    version::{
        ServiceWorkerFetchHandlerExistence, ServiceWorkerFetchHandlerType,
        ServiceWorkerVersionLifecycleState,
    },
};

mod sqlite;
pub use sqlite::ServiceWorkerResourceStore;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServiceWorkerStoredRegistration {
    pub(super) version_id: ServiceWorkerVersionId,
    pub(super) router_rules: Vec<super::static_router::RouterRule>,
    pub(super) registration_order: u64,
    pub(super) storage_key: String,
    pub(super) scope_url: Url,
    pub(super) script_url: Url,
    pub(super) script_kind: WorkerScriptKind,
    pub(super) update_via_cache: ServiceWorkerUpdateViaCache,
    pub(super) navigation_preload_state: ServiceWorkerNavigationPreloadState,
    pub(super) lifecycle_state: ServiceWorkerVersionLifecycleState,
    pub(super) fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
    pub(super) fetch_handler_type: ServiceWorkerFetchHandlerType,
    pub(super) last_update_check_time_ms: Option<u64>,
    pub(super) main_script_resource: WorkerScriptResource,
    pub(super) imported_script_resources: BTreeMap<String, WorkerScriptResource>,
}

pub(super) enum LifecycleWrite {
    Install(Box<ServiceWorkerStoredRegistration>),
    Promote {
        key: ServiceWorkerRegistrationKey,
        version_id: ServiceWorkerVersionId,
        fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
        fetch_handler_type: ServiceWorkerFetchHandlerType,
    },
}

pub(super) enum StoredRegistrationLookup<'a> {
    Key(&'a ServiceWorkerRegistrationKey),
    StorageKey {
        storage_key: &'a str,
        document_url: Option<&'a Url>,
    },
    #[cfg(test)]
    All,
}

pub(crate) type InstalledScript = (WorkerScriptResource, bytes::Bytes);

pub(super) enum InstalledScriptSource {
    Staged(Box<InstalledScript>),
    Stored(InstalledScriptLookup),
}

pub(super) struct InstalledScriptLookup {
    pub(super) version_id: ServiceWorkerVersionId,
    pub(super) request_url: Url,
    pub(super) digest: String,
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn runtime_for_test() -> moli_sqlite::RuntimeHandle {
    static RUNTIME: std::sync::OnceLock<moli_sqlite::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| moli_sqlite::Runtime::new().expect("test Service Worker SQLite runtime"))
        .handle()
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use url::Url;

    use super::{
        InstalledScriptLookup, ServiceWorkerResourceStore, ServiceWorkerStoredRegistration,
        ServiceWorkerUpdateViaCache, ServiceWorkerVersionLifecycleState, StoredRegistrationLookup,
        WorkerScriptKind, WorkerScriptResource,
    };
    use crate::service_worker_runtime::{
        ServiceWorkerNavigationPreloadState,
        ids::ServiceWorkerVersionId,
        jobs::ServiceWorkerRegistrationKey,
        version::{ServiceWorkerFetchHandlerExistence, ServiceWorkerFetchHandlerType},
    };
    use crate::worker::{WorkerScriptMetadata, WorkerScriptResourceKind};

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
                "moli-service-worker-resource-store-{name}-{}-{nonce}.sqlite",
                std::process::id()
            ));
            Self { path }
        }

        fn open(&self) -> anyhow::Result<ServiceWorkerResourceStore> {
            ServiceWorkerResourceStore::open(self.path.clone(), super::runtime_for_test())
        }
    }

    impl Drop for TempStorePath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    #[tokio::test]
    async fn sqlite_service_worker_resource_store_persists_and_reopens_registration() {
        let temp = TempStorePath::new("persist");
        let registration = stored_registration();
        let registration_key = ServiceWorkerRegistrationKey {
            scope_url: registration.scope_url.clone(),
            storage_key: registration.storage_key.clone(),
        };

        {
            let store = temp
                .open()
                .expect("SQLite service worker resource store should open");
            store
                .store_installed_version(registration.clone())
                .expect("stored registration should persist");
        }

        let file = fs::read(&temp.path).expect("SQLite store should exist");
        assert!(file.starts_with(b"SQLite format 3\0"));

        let reopened = ServiceWorkerResourceStore::deferred(
            temp.path.clone(),
            super::runtime_for_test(),
            moli_sqlite::DatabaseLifetime::Persistent,
        );
        assert!(
            !reopened
                .registrations_for_url(&registration.storage_key, &registration.scope_url)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            reopened.registration_for_key(&registration_key),
            Some(registration)
        );
    }

    #[tokio::test]
    async fn service_worker_empty_store_reads_and_shutdown_leave_no_database() -> anyhow::Result<()>
    {
        for lifetime in [
            moli_sqlite::DatabaseLifetime::Temporary,
            moli_sqlite::DatabaseLifetime::Persistent,
        ] {
            let temp = TempStorePath::new("deferred-empty");
            let store = ServiceWorkerResourceStore::deferred(
                temp.path.clone(),
                super::runtime_for_test(),
                lifetime,
            );
            assert!(
                store
                    .registrations_for_url(
                        "https://example.test",
                        &Url::parse("https://example.test/")?
                    )
                    .await?
                    .is_empty()
            );
            assert!(store.registrations().is_empty());
            assert!(!temp.path.exists());
            store.close()?;
            assert!(store.ensure_open().is_err());
            assert!(!temp.path.exists());
        }
        Ok(())
    }

    #[test]
    fn cold_registration_reads_are_ordered_with_deletion_and_partition_close() -> anyhow::Result<()>
    {
        let temp = TempStorePath::new("ordered-reads");
        let registration = stored_registration();
        let key = registration_key_for(&registration);
        let store = temp.open()?;
        store.store_installed_version(registration.clone())?;
        store.close()?;

        let cold = ServiceWorkerResourceStore::deferred(
            temp.path.clone(),
            super::runtime_for_test(),
            moli_sqlite::DatabaseLifetime::Persistent,
        );
        let (reply, reads) = std::sync::mpsc::channel();
        let lookup = || {
            let reply = reply.clone();
            cold.enqueue_registration_lookup(StoredRegistrationLookup::All, move |result| {
                let _ = reply.send(result);
            })
        };
        lookup()?;
        cold.clone().delete_registration(&key)?;
        lookup()?;
        cold.close()?;
        assert_eq!(reads.try_recv()??, vec![registration]);
        assert!(reads.try_recv()??.is_empty());
        assert!(lookup().is_err());
        assert!(temp.open()?.registrations().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn service_worker_cold_lookup_recovers_after_a_database_lock() -> anyhow::Result<()> {
        let temp = TempStorePath::new("deferred-lock");
        let registration = stored_registration();
        let key = ServiceWorkerRegistrationKey {
            scope_url: registration.scope_url.clone(),
            storage_key: registration.storage_key.clone(),
        };
        {
            let store = temp.open()?;
            store.store_installed_version(registration.clone())?;
        }

        let lock = rusqlite::Connection::open(&temp.path)?;
        lock.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        lock.execute_batch("BEGIN EXCLUSIVE")?;
        let reopened = ServiceWorkerResourceStore::deferred(
            temp.path.clone(),
            super::runtime_for_test(),
            moli_sqlite::DatabaseLifetime::Persistent,
        );
        assert!(
            reopened
                .registrations_for_url(&key.storage_key, &key.scope_url)
                .await
                .is_err()
        );
        let error = reopened
            .query_registrations(StoredRegistrationLookup::Key(&key))
            .unwrap_err();
        assert_eq!(
            moli_sqlite::classify_error(
                error
                    .chain()
                    .find_map(|cause| cause.downcast_ref::<rusqlite::Error>())
                    .expect("SQLite open failure")
            ),
            moli_sqlite::ErrorClass::Busy
        );
        lock.execute_batch("ROLLBACK")?;
        drop(lock);

        assert!(
            !reopened
                .registrations_for_url(&key.storage_key, &key.scope_url)
                .await?
                .is_empty()
        );
        assert_eq!(reopened.registration_for_key(&key), Some(registration));
        Ok(())
    }

    #[test]
    fn corrupt_version_index_is_discarded_before_cold_publication() -> anyhow::Result<()> {
        let temp = TempStorePath::new("broken-version-index");
        let store = temp.open()?;
        store.store_installed_version(stored_registration())?;
        store.close()?;

        let sql = rusqlite::Connection::open(&temp.path)?;
        let page_size: u32 = sql.pragma_query_value(None, "page_size", |r| r.get(0))?;
        let page: u32 = sql.query_row(
            "SELECT rootpage FROM sqlite_schema s WHERE s.tbl_name='versions' AND s.type='index'
             AND (SELECT group_concat(name) FROM pragma_index_info(s.name))='version_id'",
            [],
            |r| r.get(0),
        )?;
        drop(sql);
        assert!(page > 1);
        let mut bytes = fs::read(&temp.path)?;
        bytes[(page - 1) as usize * page_size as usize] = 0xff;
        fs::write(&temp.path, bytes)?;

        // The header, schema and connection pragmas still work. Only the
        // allocator query during initialization reaches the damaged page.
        let sql = moli_sqlite::open_disk(
            &temp.path,
            moli_sqlite::OpenMode::Existing,
            Default::default(),
        )?;
        assert_ne!(
            sql.pragma_query_value(None, "application_id", |r| r.get::<_, i32>(0))?,
            0
        );
        let error = sql
            .query_row(
                "SELECT coalesce(max(version_id), 0) FROM versions",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_err();
        assert_eq!(
            moli_sqlite::classify_error(&error),
            moli_sqlite::ErrorClass::Corruption
        );
        drop(sql);

        let store = temp.open()?;
        assert!(store.registrations().is_empty());
        assert_eq!(store.next_version_id(), ServiceWorkerVersionId(1));
        let registration = stored_registration();
        store.store_installed_version(registration.clone())?;
        store.close()?;
        assert_eq!(temp.open()?.registrations(), vec![registration]);
        Ok(())
    }

    #[test]
    fn installed_script_bytes_survive_a_profile_reopen() -> anyhow::Result<()> {
        let temp = TempStorePath::new("source-bytes");
        let mut registration = stored_registration();
        let source = bytes::Bytes::from_static(b"self.answer = 42");
        for resource in std::iter::once(&mut registration.main_script_resource)
            .chain(registration.imported_script_resources.values_mut())
        {
            resource.metadata.body_len = source.len();
            resource.metadata.body_sha256 = moli_crypto::sha256_hex(&source);
            resource.stage_body(source.clone());
        }
        {
            let store = temp.open()?;
            store.store_installed_version(registration.clone())?;
            assert!(registration.main_script_resource.staged_body().is_none());
        }
        let store = temp.open()?;
        for resource in std::iter::once(&registration.main_script_resource)
            .chain(registration.imported_script_resources.values())
        {
            let (_, restored) = store.read_installed_source(InstalledScriptLookup {
                version_id: registration.version_id,
                request_url: resource.metadata.request_url.clone(),
                digest: resource.metadata.body_sha256.clone(),
            })?;
            assert_eq!(restored, source);
            assert!(
                store
                    .read_installed_source(InstalledScriptLookup {
                        version_id: registration.version_id,
                        request_url: resource.metadata.request_url.clone(),
                        digest: "different digest".into(),
                    })
                    .is_err()
            );
        }
        store.close()?;
        rusqlite::Connection::open(&temp.path)?
            .execute("UPDATE script_resources SET body=NULL WHERE name=''", [])?;
        let store = temp.open()?;
        let error = store
            .read_installed_source(InstalledScriptLookup {
                version_id: registration.version_id,
                request_url: registration
                    .main_script_resource
                    .metadata
                    .request_url
                    .clone(),
                digest: registration
                    .main_script_resource
                    .metadata
                    .body_sha256
                    .clone(),
            })
            .unwrap_err();
        assert!(error.to_string().contains("has no body"));
        Ok(())
    }

    #[test]
    fn active_and_waiting_script_sets_survive_reopen_and_promotion() -> anyhow::Result<()> {
        let temp = TempStorePath::new("active-and-waiting");
        let mut active = stored_registration();
        let mut waiting = active.clone();
        waiting.version_id = ServiceWorkerVersionId(2);
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        // The waiting version may omit an import still needed by the active version.
        waiting.imported_script_resources.clear();
        for (registration, text) in [
            (&mut active, b"active".as_slice()),
            (&mut waiting, b"waiting"),
        ] {
            for resource in std::iter::once(&mut registration.main_script_resource)
                .chain(registration.imported_script_resources.values_mut())
            {
                resource.metadata.body_len = text.len();
                resource.metadata.body_sha256 = moli_crypto::sha256_hex(text);
                resource.stage_body(bytes::Bytes::from_static(text));
            }
        }
        {
            let store = temp.open()?;
            store.store_installed_version(active.clone())?;
            store.store_installed_version(waiting.clone())?;
        }
        rusqlite::Connection::open(&temp.path)?.execute_batch(
            "CREATE TRIGGER forbid_promotion_script_insert BEFORE INSERT ON script_resources
                WHEN NEW.version_id = 2
                BEGIN SELECT RAISE(ABORT, 'promotion rewrote a script'); END;
             CREATE TRIGGER forbid_promotion_script_update BEFORE UPDATE ON script_resources
                WHEN OLD.version_id = 2
                BEGIN SELECT RAISE(ABORT, 'promotion rewrote a script'); END;",
        )?;
        let store = temp.open()?;
        let key = registration_key_for(&active);
        active.navigation_preload_state.enabled = true;
        waiting.navigation_preload_state.enabled = true;
        store.update_registration_options(
            key.clone(),
            active.update_via_cache,
            &active.navigation_preload_state,
            active.last_update_check_time_ms,
        )?;
        assert_eq!(
            store.versions_for_key(&key),
            vec![active.clone(), waiting.clone()]
        );
        assert_eq!(store.next_version_id(), ServiceWorkerVersionId(3));
        let read = |registration: &ServiceWorkerStoredRegistration,
                    script: &WorkerScriptResource| {
            store.read_installed_source(InstalledScriptLookup {
                version_id: registration.version_id,
                request_url: script.metadata.request_url.clone(),
                digest: script.metadata.body_sha256.clone(),
            })
        };
        let active_import = active.imported_script_resources.values().next().unwrap();
        assert_eq!(read(&active, active_import)?.1, b"active".as_slice());
        assert_eq!(
            read(&waiting, &waiting.main_script_resource)?.1,
            b"waiting".as_slice()
        );
        // A later installation can take the waiting slot while this version
        // is activating. Promotion must still find the original version.
        let mut newer = stored_registration();
        newer.version_id = store.next_version_id();
        newer.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        store.store_installed_version(newer.clone())?;
        assert_eq!(
            store.versions_for_key(&key),
            vec![active.clone(), newer.clone()]
        );
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Activated;
        store.promote_version(
            key.clone(),
            waiting.version_id,
            waiting.fetch_handler_existence,
            waiting.fetch_handler_type,
        )?;
        let visible = vec![waiting.clone(), newer];
        assert_eq!(store.versions_for_key(&key), visible);
        assert_eq!(read(&active, active_import)?.1, b"active".as_slice());
        assert_eq!(
            read(&waiting, &waiting.main_script_resource)?.1,
            b"waiting".as_slice()
        );

        // If the process exits before publication, no live worker needs the
        // detached version on the next open.
        store.close()?;
        let reopened = temp.open()?;
        assert_eq!(reopened.versions_for_key(&key), visible);
        let error = reopened
            .read_installed_source(InstalledScriptLookup {
                version_id: active.version_id,
                request_url: active_import.metadata.request_url.clone(),
                digest: active_import.metadata.body_sha256.clone(),
            })
            .unwrap_err();
        assert!(error.to_string().contains("is missing"));
        Ok(())
    }

    #[tokio::test]
    async fn installed_script_lookup_yields_while_storage_is_blocked() -> anyhow::Result<()> {
        let store = ServiceWorkerResourceStore::new_for_test();
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (complete, mut completion) = tokio::sync::oneshot::channel();
        store.enqueue_installed_source(
            move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(None)
            },
            move |result| {
                let _ = complete.send(result);
            },
        )?;
        let timeout = std::time::Duration::from_secs(10);
        tokio::time::timeout(timeout, started).await??;
        assert!(matches!(
            completion.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        // A lifecycle update holding the lock that the locator needs must
        // still be able to access the store before the locator returns.
        let (reply, rows) = tokio::sync::oneshot::channel();
        store.enqueue_registration_lookup(StoredRegistrationLookup::All, move |result| {
            let _ = reply.send(result);
        })?;
        assert!(tokio::time::timeout(timeout, rows).await???.is_empty());
        release.send(())?;
        assert!(tokio::time::timeout(timeout, completion).await???.is_none());
        Ok(())
    }

    #[test]
    fn sqlite_service_worker_resource_store_round_trips_empty_fetch_handler_type() {
        let temp = TempStorePath::new("empty-fetch-handler");
        let mut registration = stored_registration();
        registration.fetch_handler_existence = ServiceWorkerFetchHandlerExistence::Exists;
        registration.fetch_handler_type = ServiceWorkerFetchHandlerType::EmptyFetchHandler;
        let registration_key = registration_key_for(&registration);

        {
            let store = temp
                .open()
                .expect("SQLite service worker resource store should open");
            store
                .store_installed_version(registration.clone())
                .expect("stored registration should persist");
        }

        let file = fs::read(&temp.path).expect("SQLite store should exist");
        assert!(file.starts_with(b"SQLite format 3\0"));

        let reopened = temp
            .open()
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(
            reopened.registration_for_key(&registration_key),
            Some(registration)
        );
    }

    #[test]
    fn sqlite_service_worker_resource_store_persists_registration_deletion() {
        let temp = TempStorePath::new("delete");
        let registration = stored_registration();
        let registration_key = registration_key_for(&registration);

        {
            let store = temp
                .open()
                .expect("SQLite service worker resource store should open");
            store
                .store_installed_version(registration)
                .expect("stored registration should persist");
            store
                .delete_registration(&registration_key)
                .expect("registration deletion should persist");
        }

        let reopened = temp
            .open()
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(reopened.registration_count(), 0);
    }

    #[test]
    fn sqlite_service_worker_resource_store_leaves_failed_mutations_uncommitted()
    -> anyhow::Result<()> {
        let temp = TempStorePath::new("failed-mutation");
        let registration = stored_registration();
        let key = registration_key_for(&registration);
        let store = temp.open()?;
        store.fail_next_persist_for_test();
        assert!(store.store_installed_version(registration.clone()).is_err());
        assert!(store.registration_for_key(&key).is_none());
        store.store_installed_version(registration.clone())?;
        store.fail_next_persist_for_test();
        assert!(store.delete_registration(&key).is_err());
        assert_eq!(store.registration_for_key(&key), Some(registration));
        store.delete_registration(&key)?;
        drop(store);
        assert_eq!(temp.open()?.registration_count(), 0);
        Ok(())
    }

    #[test]
    fn retiring_the_only_waiter_cleans_up_its_registration_on_retry() -> anyhow::Result<()> {
        let store = ServiceWorkerResourceStore::new_for_test();
        let mut waiting = stored_registration();
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        store.store_installed_version(waiting.clone())?;
        store.fail_next_persist_for_test();
        let (send, receive) = std::sync::mpsc::channel();
        store.enqueue_retirement(waiting.version_id, move |result| send.send(result).unwrap())?;
        assert!(receive.recv()?.is_err());
        assert_eq!(store.registration_count(), 1);
        assert!(
            store
                .registration_for_key(&registration_key_for(&waiting))
                .is_none()
        );
        assert_eq!(store.registration_count(), 0);
        Ok(())
    }

    #[test]
    fn sqlite_service_worker_read_retries_failed_retirement() -> anyhow::Result<()> {
        let store = TempStorePath::new("retire-retry");
        let active = stored_registration();
        let key = registration_key_for(&active);
        let mut waiting = stored_registration();
        waiting.version_id = ServiceWorkerVersionId(2);
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        let database = store.open()?;
        database.store_installed_version(active.clone())?;
        database.store_installed_version(waiting.clone())?;

        database.fail_next_persist_for_test();
        let (send, receive) = std::sync::mpsc::channel();
        database
            .enqueue_retirement(waiting.version_id, move |result| send.send(result).unwrap())?;
        assert!(receive.recv()?.is_err());
        assert_eq!(database.versions_for_key(&key), vec![active.clone()]);
        drop(database);
        assert_eq!(store.open()?.versions_for_key(&key), vec![active]);
        Ok(())
    }

    #[test]
    fn sqlite_service_worker_resource_store_keys_same_scope_by_storage_key() {
        let temp = TempStorePath::new("storage-key");
        let first = stored_registration();
        let mut second = stored_registration();
        second.version_id = ServiceWorkerVersionId(2);
        second.storage_key = "https://embedder.test".to_owned();
        second.last_update_check_time_ms = Some(84);
        let first_key = registration_key_for(&first);
        let second_key = registration_key_for(&second);

        {
            let store = temp
                .open()
                .expect("SQLite service worker resource store should open");
            store
                .store_installed_version(first.clone())
                .expect("first stored registration should persist");
            store
                .store_installed_version(second.clone())
                .expect("second stored registration should persist");
        }

        let reopened = temp
            .open()
            .expect("SQLite service worker resource store should reopen");
        let store = reopened;
        assert_eq!(store.registration_for_key(&first_key), Some(first));
        assert_eq!(store.registration_for_key(&second_key), Some(second));
    }

    #[test]
    fn obsolete_schema_starts_empty() -> anyhow::Result<()> {
        let temp = TempStorePath::new("schema-3");
        let store = temp.open()?;
        store.store_installed_version(stored_registration())?;
        store.close()?;
        rusqlite::Connection::open(&temp.path)?.pragma_update(None, "user_version", 3)?;
        let store = temp.open()?;
        assert!(store.registrations().is_empty());
        store.store_installed_version(stored_registration())?;
        assert_eq!(store.registration_count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn malformed_registration_fails_lookup_without_unregistering_the_scope()
    -> anyhow::Result<()> {
        let temp = TempStorePath::new("bad-version");
        let store = temp.open()?;
        let good = stored_registration();
        let mut bad = stored_registration();
        bad.version_id = ServiceWorkerVersionId(2);
        bad.scope_url = good.scope_url.join("broken/")?;
        store.store_installed_version(good.clone())?;
        store.store_installed_version(bad.clone())?;
        store.close()?;
        rusqlite::Connection::open(&temp.path)?
            .execute("UPDATE versions SET properties='{' WHERE version_id=2", [])?;
        let store = temp.open()?;
        let error = store
            .query_registrations(StoredRegistrationLookup::All)
            .unwrap_err();
        assert!(error.is::<serde_json::Error>());
        let error = store
            .query_registrations(StoredRegistrationLookup::Key(&registration_key_for(&bad)))
            .unwrap_err();
        assert!(error.is::<serde_json::Error>());
        assert_eq!(
            store
                .registrations_for_url(&bad.storage_key, &bad.scope_url)
                .await?,
            vec![good.clone()]
        );
        assert_eq!(
            store.registration_for_key(&registration_key_for(&good)),
            Some(good.clone())
        );
        store.close()?;

        // Restoring just the JSON must make the original registration visible again.
        rusqlite::Connection::open(&temp.path)?.execute(
            "UPDATE versions SET properties=(SELECT properties FROM versions WHERE version_id=1) WHERE version_id=2",
            [],
        )?;
        assert_eq!(temp.open()?.registrations(), vec![good, bad]);
        Ok(())
    }

    #[tokio::test]
    async fn url_lookup_skips_both_slots_if_either_is_malformed() -> anyhow::Result<()> {
        for bad_slot in ["active", "waiting"] {
            let temp = TempStorePath::new("malformed-slot");
            let store = temp.open()?;
            let healthy = stored_registration();
            let mut active = stored_registration();
            active.scope_url = healthy.scope_url.join("/")?;
            active.version_id = ServiceWorkerVersionId(2);
            let mut waiting = stored_registration();
            waiting.scope_url = active.scope_url.clone();
            waiting.version_id = ServiceWorkerVersionId(3);
            waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
            store.store_installed_version(healthy.clone())?;
            store.store_installed_version(active)?;
            store.store_installed_version(waiting)?;
            store.close()?;
            rusqlite::Connection::open(&temp.path)?.execute(
                "UPDATE versions SET properties='{' WHERE version_id != 1 AND slot=?1",
                [bad_slot],
            )?;
            assert_eq!(
                temp.open()?
                    .registrations_for_url(&healthy.storage_key, &healthy.scope_url)
                    .await?,
                vec![healthy],
                "malformed {bad_slot} slot",
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn noncanonical_scope_cannot_alias_a_canonical_registration() -> anyhow::Result<()> {
        let temp = TempStorePath::new("noncanonical-scope");
        let store = temp.open()?;
        let mut root = stored_registration();
        root.scope_url = root.scope_url.join("/")?;
        let raw_scope = root.scope_url.origin().ascii_serialization();
        store.store_installed_version(root.clone())?;
        store.close()?;

        // Move the original version to a key which Url::parse would add a slash to.
        let db = rusqlite::Connection::open(&temp.path)?;
        db.execute(
            "INSERT INTO registrations (storage_key, scope_url, options)
             SELECT storage_key, ?1, options FROM registrations",
            [&raw_scope],
        )?;
        db.execute("UPDATE versions SET scope_url=?1", [&raw_scope])?;
        drop(db);

        let store = temp.open()?;
        let canonical = ServiceWorkerStoredRegistration {
            version_id: ServiceWorkerVersionId(2),
            scope_url: root.scope_url.clone(),
            ..stored_registration()
        };
        store.store_installed_version(canonical.clone())?;
        assert_eq!(
            store
                .registrations_for_url(&root.storage_key, &root.scope_url)
                .await?,
            vec![canonical],
        );
        assert!(
            store
                .query_registrations(StoredRegistrationLookup::All)
                .is_err()
        );
        store.close()?;

        // A bad canonical row must not let the other version take its identity.
        rusqlite::Connection::open(&temp.path)?
            .execute("UPDATE versions SET properties='{' WHERE version_id=2", [])?;
        let store = temp.open()?;
        assert!(
            store
                .registrations_for_url(&root.storage_key, &root.scope_url)
                .await?
                .is_empty()
        );
        assert_eq!(store.registration_count(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn navigation_restores_a_healthy_scope_despite_malformed_overlapping_metadata()
    -> anyhow::Result<()> {
        use crate::runtime::{RendererBrowserContextRuntime, RendererWorkerContextRuntime};

        let temp = TempStorePath::new("overlapping-scopes");
        let store = temp.open()?;
        let app = stored_registration();
        let mut root = stored_registration();
        root.scope_url = app.scope_url.join("/")?;
        root.version_id = ServiceWorkerVersionId(2);
        let mut waiting = stored_registration();
        waiting.scope_url = root.scope_url.clone();
        waiting.version_id = ServiceWorkerVersionId(3);
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        store.store_installed_version(app.clone())?;
        store.store_installed_version(root.clone())?;
        store.store_installed_version(waiting.clone())?;
        store.close()?;
        rusqlite::Connection::open(&temp.path)?
            .execute("UPDATE versions SET properties='{' WHERE version_id=3", [])?;

        {
            let worker = RendererWorkerContextRuntime::new(
                crate::message_port_runtime::new_message_port_registry(),
                crate::broadcast_channel_runtime::new_broadcast_channel_registry(),
            );
            let browser = RendererBrowserContextRuntime::new_with_worker_context_and_service_worker_store_for_test(
                worker, temp.open()?,
            );
            let client = browser
                .prepare_service_worker_main_resource_client(
                    &app.scope_url.join("index.html")?,
                    false,
                )
                .await
                .expect("navigation should restore the matching app registration");
            let service = browser.service_worker_runtime();
            let controller = service.matching_controller_for_client(client.id()).unwrap();
            assert_eq!(controller.scope_url(), &app.scope_url);
            // The root's active slot must not be published without its waiting slot.
            assert_eq!(service.diagnostics_snapshot().registration_count, 1);
        }

        rusqlite::Connection::open(&temp.path)?.execute(
            "UPDATE versions SET properties=(SELECT properties FROM versions WHERE version_id=2) WHERE version_id=3",
            [],
        )?;
        assert_eq!(temp.open()?.registrations(), vec![root, waiting, app]);
        Ok(())
    }

    #[tokio::test]
    async fn navigation_propagates_script_query_errors() -> anyhow::Result<()> {
        let temp = TempStorePath::new("script-query-error");
        let store = temp.open()?;
        let app = stored_registration();
        store.store_installed_version(app.clone())?;
        store.close()?;
        rusqlite::Connection::open(&temp.path)?.execute("DROP TABLE script_resources", [])?;
        let error = temp
            .open()?
            .registrations_for_url(&app.storage_key, &app.scope_url)
            .await
            .unwrap_err();
        assert!(error.is::<rusqlite::Error>());
        Ok(())
    }

    pub(super) fn registration_key_for(
        registration: &ServiceWorkerStoredRegistration,
    ) -> ServiceWorkerRegistrationKey {
        ServiceWorkerRegistrationKey {
            scope_url: registration.scope_url.clone(),
            storage_key: registration.storage_key.clone(),
        }
    }

    pub(super) fn stored_registration() -> ServiceWorkerStoredRegistration {
        let scope_url: Url = "https://service-worker-resources.test/app/"
            .parse()
            .expect("scope URL should parse");
        let main_script_resource = script_resource(
            "https://service-worker-resources.test/app/worker.js",
            WorkerScriptResourceKind::JavaScript,
        );
        let imported_script_resource = script_resource(
            "https://service-worker-resources.test/app/styles.css",
            WorkerScriptResourceKind::CssModule,
        );
        ServiceWorkerStoredRegistration {
            version_id: ServiceWorkerVersionId(1),
            router_rules: Vec::new(),
            registration_order: 1,
            storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
            scope_url,
            script_url: "https://service-worker-resources.test/app/worker.js"
                .parse()
                .expect("script URL should parse"),
            script_kind: WorkerScriptKind::Classic,
            update_via_cache: ServiceWorkerUpdateViaCache::None,
            lifecycle_state: ServiceWorkerVersionLifecycleState::Activated,
            fetch_handler_existence: ServiceWorkerFetchHandlerExistence::DoesNotExist,
            fetch_handler_type: ServiceWorkerFetchHandlerType::NoHandler,
            last_update_check_time_ms: Some(42),
            navigation_preload_state: ServiceWorkerNavigationPreloadState {
                enabled: true,
                header_value: "custom-preload".to_owned(),
            },
            main_script_resource,
            imported_script_resources: [(
                "https://service-worker-resources.test/app/styles.css".to_owned(),
                imported_script_resource,
            )]
            .into_iter()
            .collect(),
        }
    }

    fn script_resource(raw_url: &str, kind: WorkerScriptResourceKind) -> WorkerScriptResource {
        let body = b"hello world";
        let mut resource = WorkerScriptResource::new(WorkerScriptMetadata {
            request_url: raw_url.parse().expect("request URL should parse"),
            final_url: raw_url.parse().expect("final URL should parse"),
            kind,
            status: 200,
            headers: vec![("content-type".to_owned(), b"text/javascript".to_vec())],
            body_len: body.len(),
            body_sha256: moli_crypto::sha256_hex(body),
            response_time_ms: 7,
            mime_type: Some("text/javascript".to_owned()),
            classic_context: None,
        });
        resource.stage_body(bytes::Bytes::from_static(body));
        resource
    }
}
