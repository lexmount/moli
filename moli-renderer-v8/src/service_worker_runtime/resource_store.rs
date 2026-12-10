use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::Result;
use moli_sqlite::{Runtime, RuntimeHandle};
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

mod migration;
mod sqlite;
pub use sqlite::ServiceWorkerResourceStore;

pub type SharedServiceWorkerResourceStore = ServiceWorkerResourceStore;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ServiceWorkerStoredRegistration {
    pub(super) version_id: ServiceWorkerVersionId,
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

pub(crate) type InstalledScript = (WorkerScriptResource, bytes::Bytes);

pub(super) struct InstalledScriptLookup {
    pub(super) version_id: ServiceWorkerVersionId,
    pub(super) request_url: Url,
    /// A missing digest requests recovery of an unrecorded legacy data import.
    pub(super) digest: Option<String>,
}

fn standalone_runtime() -> RuntimeHandle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Runtime::new().expect("Service Worker SQLite runtime"))
        .handle()
}

pub fn new_shared_service_worker_resource_store() -> SharedServiceWorkerResourceStore {
    ServiceWorkerResourceStore::default()
}

/// Opens the new database alongside an older standalone store and imports it
/// once. Existing embedders may continue to supply the old location.
pub fn new_shared_json_service_worker_resource_store(
    legacy: impl AsRef<Path>,
) -> Result<SharedServiceWorkerResourceStore> {
    let path = legacy.as_ref();
    ServiceWorkerResourceStore::open(
        Some(path.with_extension("sqlite")),
        Some(path.to_path_buf()),
        standalone_runtime(),
    )
}

impl Default for ServiceWorkerResourceStore {
    fn default() -> Self {
        Self::open(None, None, standalone_runtime())
            .expect("in-memory standalone Service Worker store")
    }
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
        ServiceWorkerUpdateViaCache, ServiceWorkerVersionLifecycleState, WorkerScriptKind,
        WorkerScriptResource, new_shared_json_service_worker_resource_store,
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
                "moli-service-worker-resource-store-{name}-{}-{nonce}.json",
                std::process::id()
            ));
            Self { path }
        }

        fn open(&self) -> anyhow::Result<ServiceWorkerResourceStore> {
            ServiceWorkerResourceStore::open(
                Some(self.path.with_extension("sqlite")),
                Some(self.path.clone()),
                super::standalone_runtime(),
            )
        }
    }

    impl Drop for TempStorePath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(self.path.with_extension("sqlite"));
        }
    }

    #[test]
    fn sqlite_service_worker_resource_store_persists_and_reopens_registration() {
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

        let file = fs::read(temp.path.with_extension("sqlite")).expect("SQLite store should exist");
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
            let (_, restored) = store
                .read_installed_source(InstalledScriptLookup {
                    version_id: registration.version_id,
                    request_url: resource.metadata.request_url.clone(),
                    digest: Some(resource.metadata.body_sha256.clone()),
                })?
                .expect("installed script");
            assert_eq!(restored, source);
            assert!(
                store
                    .read_installed_source(InstalledScriptLookup {
                        version_id: registration.version_id,
                        request_url: resource.metadata.request_url.clone(),
                        digest: Some("different digest".into()),
                    })
                    .is_err()
            );
        }
        store.close()?;
        rusqlite::Connection::open(temp.path.with_extension("sqlite"))?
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
                digest: Some(
                    registration
                        .main_script_resource
                        .metadata
                        .body_sha256
                        .clone(),
                ),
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
        rusqlite::Connection::open(temp.path.with_extension("sqlite"))?.execute_batch(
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
                digest: Some(script.metadata.body_sha256.clone()),
            })
        };
        let active_import = active.imported_script_resources.values().next().unwrap();
        assert_eq!(
            read(&active, active_import)?.unwrap().1,
            b"active".as_slice()
        );
        assert_eq!(
            read(&waiting, &waiting.main_script_resource)?.unwrap().1,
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
        assert_eq!(store.versions_for_key(&key), vec![waiting.clone(), newer]);
        assert!(read(&active, active_import).is_err());
        assert_eq!(
            read(&waiting, &waiting.main_script_resource)?.unwrap().1,
            b"waiting".as_slice()
        );
        Ok(())
    }

    #[tokio::test]
    async fn installed_script_lookup_yields_while_storage_is_blocked() -> anyhow::Result<()> {
        let store = ServiceWorkerResourceStore::default();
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

        let file = fs::read(temp.path.with_extension("sqlite")).expect("SQLite store should exist");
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
    fn resource_store_revision_advances_after_successful_mutations() {
        let store = ServiceWorkerResourceStore::default();
        let registration = stored_registration();
        let registration_key = registration_key_for(&registration);

        assert_eq!(store.revision(), 0);
        store
            .store_installed_version(registration)
            .expect("stored registration should persist");
        assert_eq!(store.revision(), 1);
        store
            .delete_registration(&registration_key)
            .expect("stored registration should delete");
        assert_eq!(store.revision(), 2);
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
        assert_eq!(store.revision(), 0);
        assert!(store.registration_for_key(&key).is_none());
        store.store_installed_version(registration.clone())?;
        store.fail_next_persist_for_test();
        assert!(store.delete_registration(&key).is_err());
        assert_eq!(store.revision(), 1);
        assert_eq!(store.registration_for_key(&key), Some(registration));
        store.delete_registration(&key)?;
        drop(store);
        assert_eq!(temp.open()?.registration_count(), 0);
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
        assert!(database.retire_version(waiting.version_id).is_err());
        assert_eq!(database.revision(), 2);
        assert_eq!(database.versions_for_key(&key), vec![active]);
        assert_eq!(database.revision(), 3);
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
    fn sqlite_service_worker_resource_store_normalizes_legacy_bare_origin_storage_key() {
        let temp = TempStorePath::new("legacy-storage-key");
        let expected = stored_registration();
        let expected_key = registration_key_for(&expected);
        let contents = serde_json::json!({
            "version": 2,
            "registrations": {"legacy": {
                "storageKey": "https://service-worker-resources.test",
                "scopeUrl": expected.scope_url.as_str(),
                "scriptUrl": expected.script_url.as_str(),
                "scriptKind": "classic",
                "updateViaCache": "none",
                "lifecycleState": "activated",
                "fetchHandlerExistence": "does-not-exist",
                "fetchHandlerType": "no-handler",
                "lastUpdateCheckTimeMs": 42,
                "navigationPreloadState": {"enabled": true, "headerValue": "custom-preload"},
                "mainScriptResource": expected.main_script_resource.metadata,
                "importedScriptResources": expected.imported_script_resources.iter()
                    .map(|(key, value)| (key, &value.metadata))
                    .collect::<std::collections::BTreeMap<_, _>>()
            }}
        });
        fs::write(&temp.path, serde_json::to_vec(&contents).unwrap()).unwrap();

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        let restored = reopened.registration_for_key(&expected_key).unwrap();
        assert_eq!(restored, expected);
        for resource in std::iter::once(&restored.main_script_resource)
            .chain(restored.imported_script_resources.values())
        {
            assert!(
                reopened
                    .read_installed_source(InstalledScriptLookup {
                        version_id: restored.version_id,
                        request_url: resource.metadata.request_url.clone(),
                        digest: Some(resource.metadata.body_sha256.clone()),
                    })
                    .unwrap()
                    .is_none(),
                "known legacy script can be fetched when its saved body is missing"
            );
        }
        assert!(
            reopened
                .read_installed_source(InstalledScriptLookup {
                    version_id: restored.version_id,
                    request_url: restored.scope_url.join("unknown.js").unwrap(),
                    digest: Some(restored.main_script_resource.metadata.body_sha256),
                })
                .is_err()
        );
        let data_url = "data:text/javascript,self.recovered=1";
        let source = bytes::Bytes::from_static(b"self.recovered=1");
        let lookup = || InstalledScriptLookup {
            version_id: restored.version_id,
            request_url: data_url.parse().unwrap(),
            digest: None,
        };
        assert!(reopened.read_installed_source(lookup()).unwrap().is_none());
        let mut resource = script_resource(data_url, WorkerScriptResourceKind::JavaScript);
        resource.metadata.body_len = source.len();
        resource.metadata.body_sha256 = moli_crypto::sha256_hex(&source);
        resource.stage_body(source.clone());
        reopened
            .store_recovered_data_script(restored.version_id, resource.clone())
            .unwrap();
        assert!(resource.staged_body().is_none());
        reopened.close().unwrap();

        let reopened = temp.open().unwrap();
        let restored = reopened.registration_for_key(&expected_key).unwrap();
        assert_eq!(restored.imported_script_resources[data_url], resource);
        assert_eq!(
            reopened.read_installed_source(lookup()).unwrap().unwrap().1,
            source
        );
    }

    fn registration_key_for(
        registration: &ServiceWorkerStoredRegistration,
    ) -> ServiceWorkerRegistrationKey {
        ServiceWorkerRegistrationKey {
            scope_url: registration.scope_url.clone(),
            storage_key: registration.storage_key.clone(),
        }
    }

    fn stored_registration() -> ServiceWorkerStoredRegistration {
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
        });
        resource.stage_body(bytes::Bytes::from_static(body));
        resource
    }
}
