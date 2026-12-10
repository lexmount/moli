use std::{
    collections::BTreeSet,
    fmt, fs,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, anyhow, ensure};

use moli_sqlite::{ConnectionOptions, OpenMode, RuntimeHandle};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::worker::WorkerScriptMetadata;

use super::*;

const APPLICATION_ID: i32 = 0x4d4c5357; // MLSW
const SCHEMA_VERSION: u32 = 2;
const SERVICE_WORKER_SCHEMA: &str = "
CREATE TABLE store_state (
    imported INTEGER NOT NULL CHECK(imported IN (0, 1))
) STRICT;
INSERT INTO store_state VALUES (0);
CREATE TABLE registrations (
    storage_key TEXT NOT NULL,
    scope_url TEXT NOT NULL,
    options TEXT NOT NULL,
    PRIMARY KEY (storage_key, scope_url)
) STRICT, WITHOUT ROWID;
CREATE INDEX registrations_by_scope ON registrations(scope_url);
CREATE TABLE versions (
    storage_key TEXT NOT NULL,
    scope_url TEXT NOT NULL,
    version_id INTEGER NOT NULL UNIQUE CHECK(version_id > 0),
    slot TEXT CHECK(slot IN ('active', 'waiting')),
    properties TEXT NOT NULL,
    PRIMARY KEY (storage_key, scope_url, version_id),
    UNIQUE (storage_key, scope_url, slot),
    FOREIGN KEY (storage_key, scope_url) REFERENCES registrations ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE script_resources (
    version_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    request_url TEXT NOT NULL,
    digest TEXT NOT NULL,
    properties TEXT NOT NULL,
    body BLOB,
    PRIMARY KEY (version_id, name),
    FOREIGN KEY (version_id) REFERENCES versions(version_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX script_resources_by_version_request
    ON script_resources(version_id, request_url);
";

#[derive(Serialize, Deserialize)]
struct RegistrationOptions {
    update_via_cache: String,
    navigation_preload_state: ServiceWorkerNavigationPreloadState,
    last_update_check_time_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct StoredVersion {
    script_url: Url,
    script_kind: String,
    fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
    fetch_handler_type: ServiceWorkerFetchHandlerType,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    legacy_metadata_only: bool,
}

#[derive(Clone)]
pub struct ServiceWorkerResourceStore {
    database: Arc<ResourceDatabase>,
    runtime: RuntimeHandle,
}

struct ResourceDatabase {
    connection: parking_lot::Mutex<Option<Connection>>,
    // Keep retired versions hidden until their rows can be deleted. Both
    // deletion and registration reads are serialized by the connection lock.
    pending_retirements: parking_lot::Mutex<BTreeSet<i64>>,
    next_version_id: AtomicU64,
    path: Option<PathBuf>,
    #[cfg(test)]
    revision: AtomicU64,
    #[cfg(test)]
    pending_persist_failures: std::sync::atomic::AtomicUsize,
}

impl ResourceDatabase {
    fn reap_retired_versions(&self, connection: &Connection) -> Result<()> {
        let mut pending = self.pending_retirements.lock();
        while let Some(&version_id) = pending.first() {
            connection.execute(
                "DELETE FROM versions WHERE version_id=?1 AND slot IS NOT 'active'",
                [version_id],
            )?;
            pending.remove(&version_id);
            #[cfg(test)]
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    #[cfg(test)]
    fn check_persist_failure(&self) -> Result<()> {
        if self
            .pending_persist_failures
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                count.checked_sub(1)
            })
            .is_ok()
        {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                Some("injected Service Worker persistence failure".into()),
            )
            .into());
        }
        Ok(())
    }
}

impl fmt::Debug for ServiceWorkerResourceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceWorkerResourceStore")
            .field("path", &self.database.path)
            .finish_non_exhaustive()
    }
}

impl ServiceWorkerResourceStore {
    /// Opens a partition database, or an in-memory store when no path is supplied.
    pub fn open(
        path: Option<PathBuf>,
        legacy: Option<PathBuf>,
        runtime: RuntimeHandle,
    ) -> Result<Self> {
        let options = ConnectionOptions {
            cache_kib: 256,
            statement_cache_capacity: 16,
        };
        let open_path = path.clone();
        let worker = runtime.clone();
        let (connection, next_version_id) = runtime.wait(async move {
            worker
                .blocking(move || -> Result<(Connection, u64)> {
                    let mut connection = match open_path {
                        Some(path) => {
                            if let Some(parent) = path.parent() {
                                fs::create_dir_all(parent)?;
                            }
                            let connection =
                                moli_sqlite::open_disk(&path, OpenMode::Create, options)?;
                            connection.pragma_update(None, "synchronous", "FULL")?;
                            connection
                        }
                        None => moli_sqlite::open_private_memory(options)?,
                    };
                    initialize(&mut connection, legacy.as_deref())?;
                    let next = next_version_id(&connection)?;
                    Ok((connection, next))
                })
                .await
        })???;
        Ok(Self {
            database: Arc::new(ResourceDatabase {
                connection: parking_lot::Mutex::new(Some(connection)),
                pending_retirements: Default::default(),
                next_version_id: AtomicU64::new(next_version_id),
                path,
                #[cfg(test)]
                revision: AtomicU64::new(0),
                #[cfg(test)]
                pending_persist_failures: Default::default(),
            }),
            runtime,
        })
    }

    pub(in super::super) fn next_version_id(&self) -> ServiceWorkerVersionId {
        let id = self
            .database
            .next_version_id
            .fetch_add(1, Ordering::Relaxed);
        assert!(
            id <= i64::MAX as u64,
            "Service Worker version IDs exhausted"
        );
        ServiceWorkerVersionId(id)
    }

    fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        let runtime = self.runtime.clone();
        self.runtime
            .wait(async move { runtime.blocking(move || store.with_connection(query)).await })??
    }

    fn with_connection<T>(&self, query: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut connection = self.database.connection.lock();
        let connection = connection
            .as_mut()
            .context("Service Worker store is closed")?;
        // The next storage operation retries cleanup on this same worker.
        // Reads can still return live registrations while writes are blocked.
        let _ = self.database.reap_retired_versions(connection);
        query(connection)
    }

    pub fn close(&self) -> Result<()> {
        let database = self.database.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || -> Result<()> {
                    let mut slot = database.connection.lock();
                    if let Some(connection) = slot.as_ref() {
                        database.reap_retired_versions(connection)?;
                    }
                    if let Some(connection) = slot.take() {
                        connection.close().map_err(|(_, error)| error)?;
                    }
                    Ok(())
                })
                .await
        })??
    }

    fn mutate(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        #[cfg(test)]
        let database = self.database.clone();
        self.query(move |connection| {
            #[cfg(test)]
            database.check_persist_failure()?;
            operation(connection)?;
            #[cfg(test)]
            database.revision.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }

    pub(in super::super) fn store_installed_version(
        &self,
        registration: ServiceWorkerStoredRegistration,
    ) -> Result<()> {
        let database = self.database.clone();
        self.mutate(move |connection| {
            let tx = connection.transaction()?;
            write_registration(&tx, &registration, false)?;
            tx.commit()?;
            database
                .next_version_id
                .fetch_max(registration.version_id.as_u64() + 1, Ordering::Relaxed);
            registration.main_script_resource.release_staged_body();
            for resource in registration.imported_script_resources.values() {
                resource.release_staged_body();
            }
            Ok(())
        })
    }

    pub(in super::super) fn promote_version(
        &self,
        key: ServiceWorkerRegistrationKey,
        version_id: ServiceWorkerVersionId,
        fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
        fetch_handler_type: ServiceWorkerFetchHandlerType,
    ) -> Result<()> {
        self.mutate(move |connection| {
            let tx = connection.transaction()?;
            let scope = key.scope_url.as_str();
            let id = i64::try_from(version_id.as_u64())?;
            let properties: String = tx.query_row(
                "SELECT properties FROM versions
                 WHERE storage_key=?1 AND scope_url=?2 AND version_id=?3",
                params![key.storage_key, scope, id],
                |row| row.get(0),
            )?;
            let mut version: StoredVersion = serde_json::from_str(&properties)?;
            version.fetch_handler_existence = fetch_handler_existence;
            version.fetch_handler_type = fetch_handler_type;
            tx.execute(
                "DELETE FROM versions
                 WHERE storage_key=?1 AND scope_url=?2 AND slot='active' AND version_id!=?3",
                params![key.storage_key, scope, id],
            )?;
            tx.execute(
                "UPDATE versions SET slot='active', properties=?2 WHERE version_id=?1",
                params![id, serde_json::to_string(&version)?],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    pub(in super::super) fn store_recovered_data_script(
        &self,
        version_id: ServiceWorkerVersionId,
        resource: WorkerScriptResource,
    ) -> Result<()> {
        self.mutate(move |connection| {
            let request_url = &resource.metadata.request_url;
            ensure!(request_url.scheme() == "data", "expected a legacy data import");
            let body = resource.staged_body().context("missing recovered script body")?;
            let written = connection.execute(
                "INSERT INTO script_resources (version_id, name, request_url, digest, properties, body)
                 SELECT version_id, ?2, ?2, ?3, ?4, ?5 FROM versions
                 WHERE version_id=?1 AND json_extract(properties, '$.legacy_metadata_only')=1
                 ON CONFLICT(version_id, name) DO UPDATE
                 SET body=coalesce(script_resources.body, excluded.body)
                 WHERE script_resources.digest=excluded.digest",
                params![
                    i64::try_from(version_id.as_u64())?,
                    request_url.as_str(),
                    resource.metadata.body_sha256,
                    serde_json::to_string(&resource.metadata)?,
                    body.as_ref()
                ],
            )?;
            ensure!(written == 1, "cannot recover data import for this Service Worker version");
            resource.release_staged_body();
            Ok(())
        })
    }

    pub(in super::super) fn update_registration_options(
        &self,
        key: ServiceWorkerRegistrationKey,
        update_via_cache: ServiceWorkerUpdateViaCache,
        preload: &ServiceWorkerNavigationPreloadState,
        last_update_check_time_ms: Option<u64>,
    ) -> Result<()> {
        let options =
            encode_registration_options(update_via_cache, preload, last_update_check_time_ms)?;
        self.mutate(move |connection| {
            connection.execute(
                "UPDATE registrations SET options = ?3 WHERE storage_key = ?1 AND scope_url = ?2
                 AND NOT coalesce(json_extract(options, '$.unregistered'), 0)",
                params![key.storage_key, key.scope_url.as_str(), options],
            )?;
            Ok(())
        })
    }

    pub(in super::super) fn set_registration_unregistered(
        &self,
        key: ServiceWorkerRegistrationKey,
        unregistered: bool,
    ) -> Result<()> {
        self.mutate(move |connection| {
            connection.execute(
                "UPDATE registrations SET options = json_set(options, '$.unregistered', ?3)
                 WHERE storage_key=?1 AND scope_url=?2",
                params![key.storage_key, key.scope_url.as_str(), unregistered],
            )?;
            Ok(())
        })
    }

    pub(in super::super) fn delete_registration(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Result<()> {
        let key = key.clone();
        self.mutate(move |connection| {
            connection.execute(
                "DELETE FROM registrations WHERE storage_key=?1 AND scope_url=?2",
                params![key.storage_key, key.scope_url.as_str()],
            )?;
            Ok(())
        })
    }

    pub(in super::super) fn retire_version(
        &self,
        version_id: ServiceWorkerVersionId,
    ) -> Result<()> {
        let database = self.database.clone();
        self.query(move |connection| {
            database
                .pending_retirements
                .lock()
                .insert(i64::try_from(version_id.as_u64())?);
            #[cfg(test)]
            database.check_persist_failure()?;
            database.reap_retired_versions(connection)
        })
    }

    #[cfg(test)]
    pub(in super::super) fn fail_next_persist_for_test(&self) {
        self.fail_next_persists_for_test(1);
    }

    #[cfg(test)]
    pub(in super::super) fn fail_next_persists_for_test(&self, count: usize) {
        self.database
            .pending_persist_failures
            .store(count, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(in super::super) fn revision(&self) -> u64 {
        self.database.revision.load(Ordering::Relaxed)
    }

    pub(in super::super) fn versions_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.registrations_for(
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
    pub(in super::super) fn registration_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerStoredRegistration> {
        self.versions_for_key(key).into_iter().next()
    }

    pub(in super::super) fn registrations_for_context(
        &self,
        storage_key: &str,
        matching: Option<&Url>,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.registrations_for(Some(storage_key.to_owned()), matching.cloned(), false)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not restore Service Worker registrations");
                Vec::new()
            })
    }

    pub(in super::super) fn registrations_for_scope(
        &self,
        scope_url: &Url,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.registrations_for(None, Some(scope_url.clone()), true)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not restore Service Worker scope");
                Vec::new()
            })
    }

    #[cfg(test)]
    pub(in super::super) fn registrations(&self) -> Vec<ServiceWorkerStoredRegistration> {
        self.registrations_for(None, None, false).unwrap()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.is_empty_query().unwrap_or(false)
    }

    fn registrations_for(
        &self,
        storage_key: Option<String>,
        scope: Option<Url>,
        exact: bool,
    ) -> Result<Vec<ServiceWorkerStoredRegistration>> {
        let database = self.database.clone();
        self.query(move |connection| {
            let (filter, args): (&str, Vec<&str>) = match (storage_key.as_deref(), scope.as_ref()) {
                (Some(key), Some(scope)) if exact => (
                    "AND registrations.storage_key=?1 AND registrations.scope_url=?2", vec![key, scope.as_str()]
                ),
                (Some(key), Some(scope)) => (
                    "AND registrations.storage_key=?1 AND substr(?2, 1, length(registrations.scope_url))=registrations.scope_url", vec![key, scope.as_str()]
                ),
                (Some(key), None) => ("AND registrations.storage_key=?1", vec![key]),
                (None, Some(scope)) => ("AND registrations.scope_url=?1", vec![scope.as_str()]),
                (None, None) => ("", Vec::new()),
            };
            let sql = format!(
                "SELECT registrations.storage_key, registrations.scope_url, options, properties, version_id, slot
                 FROM registrations JOIN versions USING(storage_key, scope_url)
                 WHERE versions.slot IS NOT NULL
                   AND NOT coalesce(json_extract(options, '$.unregistered'), 0) {filter}
                 ORDER BY registrations.storage_key, registrations.scope_url, versions.slot",
            );
            let mut query = connection.prepare_cached(&sql)?;
            let candidates = query.query_map(rusqlite::params_from_iter(args), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?))
            })?;
            let pending = database.pending_retirements.lock();
            let mut registrations = Vec::new();
            for candidate in candidates {
                let (storage_key, scope, options, version, version_id, slot) = candidate?;
                if slot != "active" && pending.contains(&version_id) {
                    continue;
                }
                registrations.push(read_registration(
                    connection, storage_key, scope, &options, &version, version_id, &slot,
                )?);
            }
            Ok(registrations)
        })
    }

    fn is_empty_query(&self) -> Result<bool> {
        self.query(|connection| {
            Ok(connection.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM registrations
                 WHERE NOT coalesce(json_extract(options, '$.unregistered'), 0))",
                [],
                |row| row.get(0),
            )?)
        })
    }

    #[cfg(test)]
    pub(in super::super) fn registration_count(&self) -> usize {
        self.query(|connection| {
            let count: i64 =
                connection.query_row("SELECT count(*) FROM registrations", [], |row| row.get(0))?;
            Ok(usize::try_from(count)?)
        })
        .unwrap()
    }

    pub(in super::super) fn read_installed_source(
        &self,
        lookup: InstalledScriptLookup,
    ) -> Result<Option<InstalledScript>> {
        self.query(move |connection| read_installed_source(connection, lookup))
    }

    pub(in super::super) fn enqueue_installed_source(
        &self,
        locate: impl FnOnce() -> Result<Option<InstalledScriptLookup>> + Send + 'static,
        complete: impl FnOnce(Result<Option<InstalledScript>>) + Send + 'static,
    ) -> Result<()> {
        let store = self.clone();
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            let result = runtime
                .blocking(move || {
                    let Some(lookup) = locate()? else {
                        return Ok(None);
                    };
                    store.with_connection(|connection| read_installed_source(connection, lookup))
                })
                .await;
            complete(
                result
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result),
            );
        })?;
        Ok(())
    }
}

fn read_installed_source(
    connection: &Connection,
    lookup: InstalledScriptLookup,
) -> Result<Option<InstalledScript>> {
    let (properties, body, legacy_metadata_only) = connection
        .query_row(
            "SELECT resource.properties, resource.body,
                    coalesce(json_extract(version.properties, '$.legacy_metadata_only'), 0)
             FROM versions AS version
             LEFT JOIN script_resources AS resource
               ON resource.version_id=version.version_id AND resource.request_url=?2
               AND (?3 IS NULL OR resource.digest=?3)
             WHERE version.version_id=?1
             ORDER BY resource.name LIMIT 1",
            params![
                i64::try_from(lookup.version_id.as_u64())?,
                lookup.request_url.as_str(),
                lookup.digest,
            ],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?
        .with_context(|| {
            format!(
                "installed Service Worker script `{}` is missing",
                lookup.request_url
            )
        })?;
    let recover_data_import = lookup.digest.is_none();
    ensure!(
        !recover_data_import || (legacy_metadata_only && lookup.request_url.scheme() == "data"),
        "Service Worker script `{}` was not installed",
        lookup.request_url
    );
    let Some(properties) = properties else {
        if recover_data_import {
            return Ok(None);
        }
        anyhow::bail!(
            "installed Service Worker script `{}` is missing",
            lookup.request_url
        );
    };
    let Some(bytes) = body else {
        ensure!(
            legacy_metadata_only,
            "installed Service Worker script `{}` has no body",
            lookup.request_url
        );
        return Ok(None);
    };
    let resource: WorkerScriptMetadata = serde_json::from_str(&properties)?;
    ensure!(
        resource.body_len == bytes.len() && resource.body_sha256 == moli_crypto::sha256_hex(&bytes),
        "stored Service Worker script does not match its recorded bytes"
    );
    Ok(Some((WorkerScriptResource::new(resource), bytes.into())))
}

fn initialize(connection: &mut Connection, legacy: Option<&Path>) -> Result<()> {
    connection.pragma_update(None, "foreign_keys", true)?;
    let application: i32 = connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if (application, version) == (0, 0) {
        let tx = connection.transaction()?;
        tx.execute_batch(SERVICE_WORKER_SCHEMA)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    } else {
        ensure!(
            application == APPLICATION_ID,
            "not a Service Worker database"
        );
        moli_sqlite::require_schema_version(connection, SCHEMA_VERSION)?;
    }
    let imported: bool =
        connection.query_row("SELECT imported FROM store_state", [], |row| row.get(0))?;
    if !imported {
        let tx = connection.transaction()?;
        if let Some(path) = legacy.filter(|path| path.exists()) {
            migration::import(&tx, path)?;
        }
        tx.execute("UPDATE store_state SET imported=1", [])?;
        tx.commit()?;
    }
    // A previous process may have acknowledged unregister before the last
    // controlled client went away. Those clients are gone when we reopen.
    connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS registrations_pending_reap
             ON registrations(storage_key, scope_url)
             WHERE json_extract(options, '$.unregistered') = 1;
         DELETE FROM registrations WHERE json_extract(options, '$.unregistered') = 1;",
    )?;
    connection.execute("DELETE FROM versions WHERE slot IS NULL", [])?;
    Ok(())
}

pub(super) fn next_version_id(connection: &Connection) -> Result<u64> {
    let largest: i64 = connection.query_row(
        "SELECT coalesce(max(version_id), 0) FROM versions",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(largest)? + 1)
}

fn encode_registration_options(
    update_via_cache: ServiceWorkerUpdateViaCache,
    preload: &ServiceWorkerNavigationPreloadState,
    last_update_check_time_ms: Option<u64>,
) -> Result<String> {
    Ok(serde_json::to_string(&RegistrationOptions {
        update_via_cache: update_via_cache.as_str().to_owned(),
        navigation_preload_state: preload.clone(),
        last_update_check_time_ms,
    })?)
}

pub(super) fn write_registration(
    connection: &Connection,
    registration: &ServiceWorkerStoredRegistration,
    legacy_metadata_only: bool,
) -> Result<()> {
    let scope = registration.scope_url.as_str();
    let storage_key = &registration.storage_key;
    let version_id = i64::try_from(registration.version_id.as_u64())?;
    let slot = match registration.lifecycle_state {
        ServiceWorkerVersionLifecycleState::Installed => "waiting",
        ServiceWorkerVersionLifecycleState::Activated => "active",
        _ => anyhow::bail!("only installed Service Worker versions can be persisted"),
    };
    let options = encode_registration_options(
        registration.update_via_cache,
        &registration.navigation_preload_state,
        registration.last_update_check_time_ms,
    )?;
    let version = serde_json::to_string(&StoredVersion {
        script_url: registration.script_url.clone(),
        script_kind: match registration.script_kind {
            WorkerScriptKind::Classic => "classic",
            WorkerScriptKind::Module => "module",
        }
        .to_owned(),
        fetch_handler_existence: registration.fetch_handler_existence,
        fetch_handler_type: registration.fetch_handler_type,
        legacy_metadata_only,
    })?;
    // A new installation for this key can replace a tombstone left by
    // failed physical deletion, without reviving that generation's scripts.
    connection.execute(
        "DELETE FROM registrations WHERE storage_key=?1 AND scope_url=?2
         AND json_extract(options, '$.unregistered') = 1",
        params![storage_key, scope],
    )?;
    connection.execute(
        "INSERT INTO registrations VALUES (?1, ?2, ?3)
         ON CONFLICT(storage_key, scope_url) DO UPDATE SET options=excluded.options
         WHERE options != excluded.options",
        params![storage_key, scope, options],
    )?;
    if slot == "waiting" {
        // A replaced waiting version may already be activating. Preserve its
        // backing until the runtime retires it or publishes it as active.
        connection.execute(
            "UPDATE versions SET slot=NULL
             WHERE storage_key=?1 AND scope_url=?2 AND slot=?3 AND version_id!=?4",
            params![storage_key, scope, slot, version_id],
        )?;
    } else {
        connection.execute(
            "DELETE FROM versions
             WHERE storage_key=?1 AND scope_url=?2 AND slot=?3 AND version_id!=?4",
            params![storage_key, scope, slot, version_id],
        )?;
    }
    connection.execute(
        "INSERT INTO versions VALUES (?1, ?2, ?3, ?4, ?5)",
        params![storage_key, scope, version_id, slot, version],
    )?;
    let all_resources = std::iter::once(("", &registration.main_script_resource)).chain(
        registration
            .imported_script_resources
            .iter()
            .map(|(key, value)| (key.as_str(), value)),
    );
    let mut write = connection
        .prepare_cached("INSERT INTO script_resources VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
    for (name, resource) in all_resources {
        let body = resource.staged_body();
        ensure!(
            legacy_metadata_only || body.is_some(),
            "cannot install Service Worker script `{}` without its body",
            resource.metadata.request_url
        );
        write.execute(params![
            version_id,
            name,
            resource.metadata.request_url.as_str(),
            resource.metadata.body_sha256,
            serde_json::to_string(&resource.metadata)?,
            body.as_deref()
        ])?;
    }
    Ok(())
}

fn read_registration(
    connection: &Connection,
    storage_key: String,
    scope_url: String,
    options: &str,
    version: &str,
    version_id: i64,
    slot: &str,
) -> Result<ServiceWorkerStoredRegistration> {
    let options: RegistrationOptions = serde_json::from_str(options)?;
    let version: StoredVersion = serde_json::from_str(version)?;
    let mut scripts = connection
        .prepare_cached("SELECT name, properties FROM script_resources WHERE version_id=?1")?;
    let mut rows = scripts.query([version_id])?;
    let mut main = None;
    let mut imports = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let properties: String = row.get(1)?;
        let resource = WorkerScriptResource::new(serde_json::from_str(&properties)?);
        if name.is_empty() {
            main = Some(resource);
        } else {
            imports.insert(name, resource);
        }
    }
    Ok(ServiceWorkerStoredRegistration {
        version_id: ServiceWorkerVersionId(u64::try_from(version_id)?),
        storage_key,
        scope_url: Url::parse(&scope_url)?,
        script_url: version.script_url,
        script_kind: version.script_kind.parse()?,
        update_via_cache: ServiceWorkerUpdateViaCache::parse_webidl_token(
            &options.update_via_cache,
        )
        .ok_or_else(|| {
            anyhow!(
                "invalid stored Service Worker updateViaCache `{}`",
                options.update_via_cache
            )
        })?,
        lifecycle_state: if slot == "active" {
            ServiceWorkerVersionLifecycleState::Activated
        } else {
            ServiceWorkerVersionLifecycleState::Installed
        },
        fetch_handler_existence: version.fetch_handler_existence,
        fetch_handler_type: version.fetch_handler_type,
        last_update_check_time_ms: options.last_update_check_time_ms,
        navigation_preload_state: options.navigation_preload_state,
        main_script_resource: main.context("Service Worker version has no main script")?,
        imported_script_resources: imports,
    })
}
