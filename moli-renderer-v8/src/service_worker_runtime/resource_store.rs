use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use anyhow::{Context, Result, anyhow, bail};
use moli_sqlite::{Runtime, RuntimeHandle};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::worker::{WorkerScriptKind, WorkerScriptResourceKind};

use super::{
    ids::ServiceWorkerVersionId,
    jobs::ServiceWorkerRegistrationKey,
    registration::{ServiceWorkerNavigationPreloadState, ServiceWorkerUpdateViaCache},
    script_loading::ServiceWorkerScriptResource,
    version::{
        ServiceWorkerFetchHandlerExistence, ServiceWorkerFetchHandlerType,
        ServiceWorkerVersionLifecycleState,
    },
};

mod sqlite;
pub(super) use sqlite::SqlResourceStore;

const SERVICE_WORKER_RESOURCE_STORE_MUTATION_RETRY_COUNT: usize = 1;

pub struct ServiceWorkerResourceStore {
    store: SqlResourceStore,
    #[cfg(test)]
    revision: u64,
    #[cfg(test)]
    fail_next_persist_attempt_count: usize,
}

pub type SharedServiceWorkerResourceStore = Arc<Mutex<ServiceWorkerResourceStore>>;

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
    pub(super) main_script_resource: ServiceWorkerScriptResource,
    pub(super) imported_script_resources: BTreeMap<String, ServiceWorkerScriptResource>,
}

pub(crate) type InstalledScript = (ServiceWorkerScriptResource, bytes::Bytes);

pub(super) struct InstalledScriptLookup {
    pub(super) version_id: ServiceWorkerVersionId,
    pub(super) request_url: Url,
    pub(super) digest: String,
}

fn standalone_runtime() -> RuntimeHandle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Runtime::new().expect("Service Worker SQLite runtime"))
        .handle()
}

pub fn new_shared_service_worker_resource_store() -> SharedServiceWorkerResourceStore {
    Arc::new(Mutex::new(ServiceWorkerResourceStore::default()))
}

pub fn new_shared_sqlite_service_worker_resource_store(
    path: PathBuf,
    legacy_path: Option<PathBuf>,
    runtime: RuntimeHandle,
) -> Result<SharedServiceWorkerResourceStore> {
    open_store(Some(path), legacy_path, runtime)
}

/// Opens the new database alongside an older standalone store and imports it
/// once. Existing embedders may continue to supply the old location.
pub fn new_shared_json_service_worker_resource_store(
    legacy: impl AsRef<Path>,
) -> Result<SharedServiceWorkerResourceStore> {
    let path = legacy.as_ref();
    open_store(
        Some(path.with_extension("sqlite")),
        Some(path.to_path_buf()),
        standalone_runtime(),
    )
}

fn open_store(
    path: Option<PathBuf>,
    legacy: Option<PathBuf>,
    runtime: RuntimeHandle,
) -> Result<SharedServiceWorkerResourceStore> {
    let store = SqlResourceStore::open(path, legacy, runtime)?;
    Ok(Arc::new(Mutex::new(ServiceWorkerResourceStore::new(store))))
}

impl Default for ServiceWorkerResourceStore {
    fn default() -> Self {
        Self::new(
            SqlResourceStore::open(None, None, standalone_runtime())
                .expect("in-memory standalone Service Worker store"),
        )
    }
}

impl fmt::Debug for ServiceWorkerResourceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceWorkerResourceStore")
            .field("path", &self.store.path())
            .finish_non_exhaustive()
    }
}

impl ServiceWorkerResourceStore {
    fn new(store: SqlResourceStore) -> Self {
        Self {
            store,
            #[cfg(test)]
            revision: 0,
            #[cfg(test)]
            fail_next_persist_attempt_count: 0,
        }
    }

    pub fn close(&self) -> Result<()> {
        self.store.close()
    }

    pub(super) fn store_registration(
        &mut self,
        registration: ServiceWorkerStoredRegistration,
    ) -> Result<()> {
        self.retry_mutation(|store| store.store_registration(registration.clone()))?;
        registration.main_script_resource.release_staged_body();
        for resource in registration.imported_script_resources.values() {
            resource.release_staged_body();
        }
        Ok(())
    }

    pub(super) fn versions_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.store
            .registrations_for(
                Some(key.storage_key.clone()),
                Some(key.scope_url.clone()),
                true,
            )
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not restore Service Worker registration");
                Vec::new()
            })
    }

    #[cfg(test)]
    pub(super) fn registration_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerStoredRegistration> {
        self.versions_for_key(key).into_iter().next()
    }

    pub(super) fn registrations_for_context(
        &self,
        storage_key: &str,
        matching: Option<&Url>,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.store
            .registrations_for(Some(storage_key.to_owned()), matching.cloned(), false)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not restore Service Worker registrations");
                Vec::new()
            })
    }

    pub(super) fn registrations_for_scope(
        &self,
        scope_url: &Url,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.store
            .registrations_for(None, Some(scope_url.clone()), true)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not restore Service Worker scope");
                Vec::new()
            })
    }

    #[cfg(test)]
    pub(super) fn registrations(&self) -> Vec<ServiceWorkerStoredRegistration> {
        self.store.registrations_for(None, None, false).unwrap()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.store.is_empty().unwrap_or(false)
    }

    pub(super) fn script_store(&self) -> SqlResourceStore {
        self.store.clone()
    }

    pub(super) fn delete_registration(&mut self, key: &ServiceWorkerRegistrationKey) -> Result<()> {
        self.retry_mutation(|store| store.delete_registration(key.clone()))
    }

    pub(super) fn retire_version(&mut self, version_id: ServiceWorkerVersionId) -> Result<()> {
        self.retry_mutation(|store| store.retire_version(version_id))
    }

    fn retry_mutation(
        &mut self,
        mut mutate: impl FnMut(&SqlResourceStore) -> Result<()>,
    ) -> Result<()> {
        let mut last_error = None;
        for _ in 0..=SERVICE_WORKER_RESOURCE_STORE_MUTATION_RETRY_COUNT {
            #[cfg(test)]
            if self.fail_next_persist_attempt_count != 0 {
                self.fail_next_persist_attempt_count -= 1;
                last_error = Some(anyhow!("injected Service Worker persistence failure"));
                continue;
            }
            match mutate(&self.store) {
                Ok(()) => {
                    #[cfg(test)]
                    {
                        self.revision = self.revision.wrapping_add(1);
                    }
                    return Ok(());
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.expect("mutations should attempt at least once"))
    }

    #[cfg(test)]
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub(super) fn registration_count(&self) -> usize {
        self.store.count().unwrap()
    }

    #[cfg(test)]
    pub(super) fn fail_next_persist_attempts_for_test(&mut self, count: usize) {
        self.fail_next_persist_attempt_count =
            self.fail_next_persist_attempt_count.saturating_add(count);
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonStoredRegistration {
    storage_key: Option<String>,
    scope_url: String,
    script_url: String,
    script_kind: String,
    update_via_cache: String,
    lifecycle_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetch_handler_existence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetch_handler_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_update_check_time_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    navigation_preload_state: Option<JsonNavigationPreloadState>,
    main_script_resource: JsonScriptResource,
    imported_script_resources: BTreeMap<String, JsonScriptResource>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonNavigationPreloadState {
    enabled: bool,
    header_value: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonScriptResource {
    request_url: String,
    final_url: String,
    kind: String,
    status: u16,
    #[serde(deserialize_with = "moli_fetch::deserialize_headers")]
    headers: Vec<(String, Vec<u8>)>,
    body_len: usize,
    body_sha256: String,
    response_time_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    mime_type: Option<String>,
}

impl JsonStoredRegistration {
    fn into_stored_registration(
        self,
        version_id: ServiceWorkerVersionId,
    ) -> Result<ServiceWorkerStoredRegistration> {
        let scope_url = parse_url_field("scopeUrl", &self.scope_url)?;
        let storage_key = self
            .storage_key
            .map(|storage_key| {
                normalize_json_stored_registration_storage_key(&scope_url, storage_key)
            })
            .unwrap_or_else(|| ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url));
        Ok(ServiceWorkerStoredRegistration {
            version_id,
            storage_key,
            scope_url,
            script_url: parse_url_field("scriptUrl", &self.script_url)?,
            script_kind: worker_script_kind_from_store_str(&self.script_kind)?,
            update_via_cache: ServiceWorkerUpdateViaCache::parse_webidl_token(
                &self.update_via_cache,
            )
            .ok_or_else(|| {
                anyhow!(
                    "unsupported Service Worker updateViaCache `{}` in resource store",
                    self.update_via_cache
                )
            })?,
            lifecycle_state: lifecycle_state_from_store_str(&self.lifecycle_state)?,
            fetch_handler_existence: fetch_handler_existence_from_optional_store_str(
                self.fetch_handler_existence.as_deref(),
            )?,
            fetch_handler_type: fetch_handler_type_from_optional_store_str(
                self.fetch_handler_type.as_deref(),
                self.fetch_handler_existence.as_deref(),
            )?,
            last_update_check_time_ms: self.last_update_check_time_ms,
            navigation_preload_state: self
                .navigation_preload_state
                .map(ServiceWorkerNavigationPreloadState::from)
                .unwrap_or_default(),
            main_script_resource: self.main_script_resource.into_script_resource()?,
            imported_script_resources: self
                .imported_script_resources
                .into_iter()
                .map(|(key, resource)| Ok((key, resource.into_script_resource()?)))
                .collect::<Result<BTreeMap<_, _>>>()?,
        })
    }
}

fn normalize_json_stored_registration_storage_key(scope_url: &Url, storage_key: String) -> String {
    if storage_key == moli_url::origin_ascii_serialization(scope_url) {
        return ServiceWorkerRegistrationKey::storage_key_for_scope_url(scope_url);
    }
    storage_key
}

impl From<JsonNavigationPreloadState> for ServiceWorkerNavigationPreloadState {
    fn from(value: JsonNavigationPreloadState) -> Self {
        Self {
            enabled: value.enabled,
            header_value: value.header_value,
        }
    }
}

impl From<&ServiceWorkerNavigationPreloadState> for JsonNavigationPreloadState {
    fn from(value: &ServiceWorkerNavigationPreloadState) -> Self {
        Self {
            enabled: value.enabled,
            header_value: value.header_value.clone(),
        }
    }
}

impl JsonScriptResource {
    fn into_script_resource(self) -> Result<ServiceWorkerScriptResource> {
        Ok(ServiceWorkerScriptResource {
            request_url: parse_url_field("requestUrl", &self.request_url)?,
            final_url: parse_url_field("finalUrl", &self.final_url)?,
            kind: resource_kind_from_store_str(&self.kind)?,
            status: self.status,
            headers: self.headers,
            body_len: self.body_len,
            body_sha256: self.body_sha256,
            response_time_ms: self.response_time_ms,
            mime_type: self.mime_type,
            install_body: None,
        })
    }
}

impl From<&ServiceWorkerScriptResource> for JsonScriptResource {
    fn from(resource: &ServiceWorkerScriptResource) -> Self {
        Self {
            request_url: resource.request_url.as_str().to_owned(),
            final_url: resource.final_url.as_str().to_owned(),
            kind: resource.kind.as_str().to_owned(),
            status: resource.status,
            headers: resource.headers.clone(),
            body_len: resource.body_len,
            body_sha256: resource.body_sha256.clone(),
            response_time_ms: resource.response_time_ms,
            mime_type: resource.mime_type.clone(),
        }
    }
}

fn parse_url_field(field: &str, value: &str) -> Result<Url> {
    Url::parse(value).with_context(|| {
        format!("failed to parse Service Worker resource store URL field `{field}`: `{value}`")
    })
}

fn worker_script_kind_to_store_str(kind: WorkerScriptKind) -> &'static str {
    match kind {
        WorkerScriptKind::Classic => "classic",
        WorkerScriptKind::Module => "module",
    }
}

fn worker_script_kind_from_store_str(value: &str) -> Result<WorkerScriptKind> {
    match value {
        "classic" => Ok(WorkerScriptKind::Classic),
        "module" => Ok(WorkerScriptKind::Module),
        _ => bail!("unsupported Service Worker script kind `{value}` in resource store"),
    }
}

fn lifecycle_state_from_store_str(value: &str) -> Result<ServiceWorkerVersionLifecycleState> {
    match value {
        "installed" => Ok(ServiceWorkerVersionLifecycleState::Installed),
        "activated" => Ok(ServiceWorkerVersionLifecycleState::Activated),
        _ => bail!("unsupported Service Worker lifecycle state `{value}` in resource store"),
    }
}

fn fetch_handler_existence_to_store_str(
    existence: ServiceWorkerFetchHandlerExistence,
) -> &'static str {
    match existence {
        ServiceWorkerFetchHandlerExistence::Unknown => "unknown",
        ServiceWorkerFetchHandlerExistence::Exists => "exists",
        ServiceWorkerFetchHandlerExistence::DoesNotExist => "does-not-exist",
    }
}

fn fetch_handler_existence_from_optional_store_str(
    value: Option<&str>,
) -> Result<ServiceWorkerFetchHandlerExistence> {
    match value {
        None | Some("unknown") => Ok(ServiceWorkerFetchHandlerExistence::Unknown),
        Some("exists") => Ok(ServiceWorkerFetchHandlerExistence::Exists),
        Some("does-not-exist") => Ok(ServiceWorkerFetchHandlerExistence::DoesNotExist),
        Some(value) => {
            bail!("unsupported Service Worker fetch handler existence `{value}` in resource store")
        }
    }
}

fn fetch_handler_type_to_store_str(
    fetch_handler_type: ServiceWorkerFetchHandlerType,
) -> &'static str {
    match fetch_handler_type {
        ServiceWorkerFetchHandlerType::NoHandler => "no-handler",
        ServiceWorkerFetchHandlerType::NotSkippable => "not-skippable",
        ServiceWorkerFetchHandlerType::EmptyFetchHandler => "empty-fetch-handler",
    }
}

fn fetch_handler_type_from_optional_store_str(
    value: Option<&str>,
    existence_value: Option<&str>,
) -> Result<ServiceWorkerFetchHandlerType> {
    match value {
        Some("no-handler") => Ok(ServiceWorkerFetchHandlerType::NoHandler),
        Some("not-skippable") => Ok(ServiceWorkerFetchHandlerType::NotSkippable),
        Some("empty-fetch-handler") => Ok(ServiceWorkerFetchHandlerType::EmptyFetchHandler),
        Some(value) => {
            bail!("unsupported Service Worker fetch handler type `{value}` in resource store")
        }
        None => match fetch_handler_existence_from_optional_store_str(existence_value)? {
            ServiceWorkerFetchHandlerExistence::Exists => {
                Ok(ServiceWorkerFetchHandlerType::NotSkippable)
            }
            ServiceWorkerFetchHandlerExistence::Unknown
            | ServiceWorkerFetchHandlerExistence::DoesNotExist => {
                Ok(ServiceWorkerFetchHandlerType::NoHandler)
            }
        },
    }
}

fn resource_kind_from_store_str(value: &str) -> Result<WorkerScriptResourceKind> {
    match value {
        "javascript" => Ok(WorkerScriptResourceKind::JavaScript),
        "css-module" => Ok(WorkerScriptResourceKind::CssModule),
        "json-module" => Ok(WorkerScriptResourceKind::JsonModule),
        "text-module" => Ok(WorkerScriptResourceKind::TextModule),
        "webassembly-module" => Ok(WorkerScriptResourceKind::WebAssemblyModule),
        _ => bail!("unsupported Service Worker script resource kind `{value}` in resource store"),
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
        InstalledScriptLookup, ServiceWorkerResourceStore, ServiceWorkerScriptResource,
        ServiceWorkerStoredRegistration, ServiceWorkerUpdateViaCache,
        ServiceWorkerVersionLifecycleState, WorkerScriptKind, WorkerScriptResourceKind,
        new_shared_json_service_worker_resource_store, new_shared_service_worker_resource_store,
    };
    use crate::service_worker_runtime::{
        ServiceWorkerNavigationPreloadState,
        ids::ServiceWorkerVersionId,
        jobs::ServiceWorkerRegistrationKey,
        version::{ServiceWorkerFetchHandlerExistence, ServiceWorkerFetchHandlerType},
    };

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
            let store = new_shared_json_service_worker_resource_store(&temp.path)
                .expect("SQLite service worker resource store should open");
            store
                .lock()
                .store_registration(registration.clone())
                .expect("stored registration should persist");
        }

        let file = fs::read(temp.path.with_extension("sqlite")).expect("SQLite store should exist");
        assert!(file.starts_with(b"SQLite format 3\0"));

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(
            reopened.lock().registration_for_key(&registration_key),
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
            resource.body_len = source.len();
            resource.body_sha256 = moli_crypto::sha256_hex(&source);
            resource.stage_body(source.clone());
        }
        {
            let store = new_shared_json_service_worker_resource_store(&temp.path)?;
            store.lock().store_registration(registration.clone())?;
            assert!(registration.main_script_resource.staged_body().is_none());
        }
        let store = new_shared_json_service_worker_resource_store(&temp.path)?;
        for resource in std::iter::once(&registration.main_script_resource)
            .chain(registration.imported_script_resources.values())
        {
            let (_, restored) = store
                .lock()
                .script_store()
                .read_installed_source(InstalledScriptLookup {
                    version_id: registration.version_id,
                    request_url: resource.request_url.clone(),
                    digest: resource.body_sha256.clone(),
                })?
                .expect("installed script");
            assert_eq!(restored, source);
            assert!(
                store
                    .lock()
                    .script_store()
                    .read_installed_source(InstalledScriptLookup {
                        version_id: registration.version_id,
                        request_url: resource.request_url.clone(),
                        digest: "different digest".into(),
                    })?
                    .is_none()
            );
        }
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
                resource.body_len = text.len();
                resource.body_sha256 = moli_crypto::sha256_hex(text);
                resource.stage_body(bytes::Bytes::from_static(text));
            }
        }
        {
            let store = new_shared_json_service_worker_resource_store(&temp.path)?;
            store.lock().store_registration(active.clone())?;
            store.lock().store_registration(waiting.clone())?;
            // Metadata updates to the active slot must preserve the waiting slot.
            store.lock().store_registration(active.clone())?;
        }
        let reopened = new_shared_json_service_worker_resource_store(&temp.path)?;
        let mut store = reopened.lock();
        let key = registration_key_for(&active);
        assert_eq!(
            store.versions_for_key(&key),
            vec![active.clone(), waiting.clone()]
        );
        let reader = store.script_store();
        assert_eq!(reader.next_version_id(), ServiceWorkerVersionId(3));
        let read = |registration: &ServiceWorkerStoredRegistration,
                    script: &ServiceWorkerScriptResource| {
            reader.read_installed_source(InstalledScriptLookup {
                version_id: registration.version_id,
                request_url: script.request_url.clone(),
                digest: script.body_sha256.clone(),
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
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Activated;
        store.store_registration(waiting.clone())?;
        assert_eq!(store.versions_for_key(&key), vec![waiting.clone()]);
        assert!(read(&active, active_import)?.is_none());
        assert_eq!(
            read(&waiting, &waiting.main_script_resource)?.unwrap().1,
            b"waiting".as_slice()
        );
        Ok(())
    }

    #[tokio::test]
    async fn installed_script_lookup_yields_while_storage_is_blocked() -> anyhow::Result<()> {
        let store = new_shared_service_worker_resource_store();
        let reader = store.lock().script_store();
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (complete, mut completion) = tokio::sync::oneshot::channel();
        reader.enqueue_installed_source(
            move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                None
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
            let store = new_shared_json_service_worker_resource_store(&temp.path)
                .expect("SQLite service worker resource store should open");
            store
                .lock()
                .store_registration(registration.clone())
                .expect("stored registration should persist");
        }

        let file = fs::read(temp.path.with_extension("sqlite")).expect("SQLite store should exist");
        assert!(file.starts_with(b"SQLite format 3\0"));

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(
            reopened.lock().registration_for_key(&registration_key),
            Some(registration)
        );
    }

    #[test]
    fn sqlite_service_worker_resource_store_persists_registration_deletion() {
        let temp = TempStorePath::new("delete");
        let registration = stored_registration();
        let registration_key = registration_key_for(&registration);

        {
            let store = new_shared_json_service_worker_resource_store(&temp.path)
                .expect("SQLite service worker resource store should open");
            store
                .lock()
                .store_registration(registration)
                .expect("stored registration should persist");
            store
                .lock()
                .delete_registration(&registration_key)
                .expect("registration deletion should persist");
        }

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(reopened.lock().registration_count(), 0);
    }

    #[test]
    fn resource_store_revision_advances_after_successful_mutations() {
        let mut store = ServiceWorkerResourceStore::default();
        let registration = stored_registration();
        let registration_key = registration_key_for(&registration);

        assert_eq!(store.revision(), 0);
        store
            .store_registration(registration)
            .expect("stored registration should persist");
        assert_eq!(store.revision(), 1);
        store
            .delete_registration(&registration_key)
            .expect("stored registration should delete");
        assert_eq!(store.revision(), 2);
    }

    #[test]
    fn sqlite_service_worker_resource_store_retries_transient_persist_failure() {
        let temp = TempStorePath::new("transient-retry");
        let registration = stored_registration();
        let registration_key = registration_key_for(&registration);
        let store = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should open");
        {
            let mut store = store.lock();
            store.fail_next_persist_attempts_for_test(1);
            store
                .store_registration(registration.clone())
                .expect("transient store failure should retry");
            assert_eq!(store.revision(), 1);
            assert_eq!(
                store.registration_for_key(&registration_key),
                Some(registration)
            );

            store.fail_next_persist_attempts_for_test(1);
            store
                .delete_registration(&registration_key)
                .expect("transient delete failure should retry");
            assert_eq!(store.revision(), 2);
            assert_eq!(store.registration_count(), 0);
        }

        drop(store);
        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        assert_eq!(reopened.lock().registration_count(), 0);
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
            let store = new_shared_json_service_worker_resource_store(&temp.path)
                .expect("SQLite service worker resource store should open");
            store
                .lock()
                .store_registration(first.clone())
                .expect("first stored registration should persist");
            store
                .lock()
                .store_registration(second.clone())
                .expect("second stored registration should persist");
        }

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        let store = reopened.lock();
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
                "mainScriptResource": super::JsonScriptResource::from(&expected.main_script_resource),
                "importedScriptResources": expected.imported_script_resources.iter()
                    .map(|(key, value)| (key, super::JsonScriptResource::from(value)))
                    .collect::<std::collections::BTreeMap<_, _>>()
            }}
        });
        fs::write(&temp.path, serde_json::to_vec(&contents).unwrap()).unwrap();

        let reopened = new_shared_json_service_worker_resource_store(&temp.path)
            .expect("SQLite service worker resource store should reopen");
        let restored = reopened.lock().registration_for_key(&expected_key).unwrap();
        assert_eq!(restored, expected);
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

    fn script_resource(
        raw_url: &str,
        kind: WorkerScriptResourceKind,
    ) -> ServiceWorkerScriptResource {
        ServiceWorkerScriptResource {
            request_url: raw_url.parse().expect("request URL should parse"),
            final_url: raw_url.parse().expect("final URL should parse"),
            kind,
            status: 200,
            headers: vec![("content-type".to_owned(), b"text/javascript".to_vec())],
            body_len: 11,
            body_sha256: "hash".to_owned(),
            response_time_ms: 7,
            mime_type: Some("text/javascript".to_owned()),
            install_body: None,
        }
    }
}
