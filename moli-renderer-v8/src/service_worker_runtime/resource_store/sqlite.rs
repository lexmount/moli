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
const SCHEMA_VERSION: u32 = 4;
const SERVICE_WORKER_SCHEMA: &str = "
CREATE TABLE registrations (
    storage_key TEXT NOT NULL,
    scope_url TEXT NOT NULL,
    options TEXT NOT NULL,
    unregistered INTEGER NOT NULL DEFAULT 0 CHECK(unregistered IN (0, 1)),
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
}

#[derive(Clone)]
pub struct ServiceWorkerResourceStore {
    database: Arc<ResourceDatabase>,
    runtime: RuntimeHandle,
}

struct ResourceDatabase {
    connection: parking_lot::Mutex<ConnectionState>,
    // Keep retired versions hidden until their rows can be deleted. Both
    // deletion and registration reads are serialized by the connection lock.
    pending_retirements: parking_lot::Mutex<BTreeSet<i64>>,
    next_version_id: AtomicU64,
    path: Option<PathBuf>,
    #[cfg(test)]
    pending_persist_failures: std::sync::atomic::AtomicUsize,
}

enum ConnectionState {
    Deferred,
    Absent,
    Open(Connection),
    Closed,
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
    const CONNECTION_OPTIONS: ConnectionOptions = ConnectionOptions {
        cache_kib: 256,
        statement_cache_capacity: 16,
    };

    pub fn open(path: PathBuf, runtime: RuntimeHandle) -> Result<Self> {
        let store = Self::deferred(path, runtime, false);
        store.ensure_open()?;
        Ok(store)
    }

    /// Keep a partition-owned handle without touching SQLite. A fresh
    /// partition already has an empty registration catalog. If opening or
    /// migrating the database fails, the next access can retry the open.
    pub fn deferred(path: PathBuf, runtime: RuntimeHandle, fresh_partition: bool) -> Self {
        let state = if fresh_partition {
            ConnectionState::Absent
        } else {
            ConnectionState::Deferred
        };
        Self::new(Some(path), runtime, state, 0)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_for_test() -> Self {
        let runtime = super::runtime_for_test();
        let worker = runtime.clone();
        let connection = runtime
            .wait(async move {
                worker
                    .blocking(|| -> Result<Connection> {
                        let mut connection =
                            moli_sqlite::open_private_memory(Self::CONNECTION_OPTIONS)?;
                        initialize(&mut connection)?;
                        Ok(connection)
                    })
                    .await
            })
            .expect("test Service Worker runtime")
            .expect("test Service Worker SQLite worker")
            .expect("test Service Worker database");
        Self::new(None, runtime, ConnectionState::Open(connection), 1)
    }

    fn new(
        path: Option<PathBuf>,
        runtime: RuntimeHandle,
        connection: ConnectionState,
        next_version_id: u64,
    ) -> Self {
        Self {
            database: Arc::new(ResourceDatabase {
                connection: parking_lot::Mutex::new(connection),
                pending_retirements: Default::default(),
                next_version_id: AtomicU64::new(next_version_id),
                path,
                #[cfg(test)]
                pending_persist_failures: Default::default(),
            }),
            runtime,
        }
    }

    #[cfg(test)]
    pub(in super::super) fn is_open(&self) -> bool {
        // Zero marks a store whose durable version ID allocator has yet to
        // be initialized. Polling it never waits on the SQLite connection.
        self.database.next_version_id.load(Ordering::Acquire) != 0
    }

    // A freshly initialized allocator at 1 proves there are no installed
    // versions to restore. Zero is unknown, including after a failed open.
    pub(in super::super) fn can_register_without_lookup(&self) -> bool {
        self.database.next_version_id.load(Ordering::Acquire) == 1
    }

    pub(super) fn ensure_open(&self) -> Result<()> {
        self.query(|_| Ok(()))
    }

    pub(in super::super) fn next_version_id(&self) -> ServiceWorkerVersionId {
        let id = self
            .database
            .next_version_id
            .fetch_add(1, Ordering::Relaxed);
        assert!(
            (1..=i64::MAX as u64).contains(&id),
            "Service Worker version IDs exhausted"
        );
        ServiceWorkerVersionId(id)
    }

    fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.query_or(None, query)
    }

    fn query_or<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || store.with_connection(if_absent, query))
                .await
        })??
    }

    fn with_connection<T>(
        &self,
        if_absent: Option<T>,
        query: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> Result<T> {
        let mut slot = self.database.connection.lock();
        if matches!(*slot, ConnectionState::Deferred | ConnectionState::Absent) {
            let path = self
                .database
                .path
                .as_deref()
                .expect("deferred database path");
            if let Some(if_absent) = if_absent
                && (matches!(*slot, ConnectionState::Absent) || !path.try_exists()?)
            {
                *slot = ConnectionState::Absent;
                return Ok(if_absent);
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut connection =
                moli_sqlite::open_disk(path, OpenMode::Create, Self::CONNECTION_OPTIONS)?;
            connection.pragma_update(None, "synchronous", "FULL")?;
            let next = initialize(&mut connection)?;
            *slot = ConnectionState::Open(connection);
            self.database.next_version_id.store(next, Ordering::Release);
        }
        let ConnectionState::Open(connection) = &mut *slot else {
            anyhow::bail!("Service Worker store is closed");
        };
        // The next storage operation retries cleanup on this same worker.
        // Reads can still return live registrations while writes are blocked.
        let _ = self.database.reap_retired_versions(connection);
        query(connection)
    }

    pub fn close(&self) -> Result<()> {
        if let Some(mut slot) = self.database.connection.try_lock()
            && !matches!(*slot, ConnectionState::Open(_))
        {
            *slot = ConnectionState::Closed;
            return Ok(());
        }
        let database = self.database.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || -> Result<()> {
                    let mut slot = database.connection.lock();
                    if let ConnectionState::Open(connection) = &*slot {
                        database.reap_retired_versions(connection)?;
                    }
                    if let ConnectionState::Open(connection) =
                        std::mem::replace(&mut *slot, ConnectionState::Closed)
                    {
                        database.next_version_id.store(0, Ordering::Release);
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
            operation(connection)
        })
    }

    pub(in super::super) fn store_installed_version(
        &self,
        registration: ServiceWorkerStoredRegistration,
    ) -> Result<()> {
        let database = self.database.clone();
        self.mutate(move |connection| {
            let tx = connection.transaction()?;
            write_registration(&tx, &registration)?;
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
                 AND unregistered = 0",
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
                "UPDATE registrations SET unregistered = ?3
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

    pub(in super::super) fn load_registrations(
        &self,
        lookup: StoredRegistrationLookup<'_>,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        if self.known_absent() {
            return Vec::new();
        }
        self.query_registrations(lookup).unwrap_or_else(|error| {
            tracing::warn!(%error, "could not restore Service Worker registrations");
            Vec::new()
        })
    }

    #[cfg(test)]
    pub(in super::super) fn versions_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Vec<ServiceWorkerStoredRegistration> {
        self.query_registrations(StoredRegistrationLookup::Key(key))
            .unwrap()
    }

    #[cfg(test)]
    pub(in super::super) fn registration_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerStoredRegistration> {
        self.versions_for_key(key).into_iter().next()
    }

    #[cfg(test)]
    pub(in super::super) fn registrations(&self) -> Vec<ServiceWorkerStoredRegistration> {
        self.query_registrations(StoredRegistrationLookup::All)
            .unwrap()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn is_empty_for_inspection(&self) -> bool {
        self.known_absent()
            || self
                .query_or(Some(true), no_live_registrations)
                .unwrap_or(false)
    }

    fn known_absent(&self) -> bool {
        self.database
            .connection
            .try_lock()
            .is_some_and(|slot| matches!(*slot, ConnectionState::Absent))
    }

    fn query_registrations(
        &self,
        lookup: StoredRegistrationLookup<'_>,
    ) -> Result<Vec<ServiceWorkerStoredRegistration>> {
        self.query_or(Some(Vec::new()), self.registration_query(lookup))
    }

    /// The caller submits the actual lookup. Only a registration job needs
    /// a writable store (and a recovered version allocator) on first use.
    pub(in super::super) fn enqueue_registration_lookup(
        &self,
        lookup: StoredRegistrationLookup<'_>,
        complete: impl FnOnce(Result<Vec<ServiceWorkerStoredRegistration>>) + Send + 'static,
    ) -> Result<()> {
        let read_only = !matches!(lookup, StoredRegistrationLookup::Key(_));
        if read_only && self.known_absent() {
            complete(Ok(Vec::new()));
            return Ok(());
        }
        let query = self.registration_query(lookup);
        self.enqueue_storage(
            move |store| store.with_connection(read_only.then(Vec::new), query),
            complete,
        )
    }

    pub(crate) async fn registrations_for_url(
        &self,
        storage_key: &str,
        document_url: &Url,
    ) -> Result<Vec<ServiceWorkerStoredRegistration>> {
        let (send, receive) = tokio::sync::oneshot::channel();
        self.enqueue_registration_lookup(
            StoredRegistrationLookup::StorageKey {
                storage_key,
                document_url: Some(document_url),
            },
            move |result| {
                let _ = send.send(result);
            },
        )?;
        receive.await?
    }

    fn registration_query(
        &self,
        lookup: StoredRegistrationLookup<'_>,
    ) -> impl FnOnce(&mut Connection) -> Result<Vec<ServiceWorkerStoredRegistration>>
    + Send
    + 'static
    + use<> {
        let (filter, args) = match lookup {
            StoredRegistrationLookup::Key(key) => (
                "AND registrations.storage_key=?1 AND registrations.scope_url=?2",
                vec![key.storage_key.clone(), key.scope_url.to_string()],
            ),
            StoredRegistrationLookup::StorageKey {
                storage_key,
                document_url: Some(url),
            } => (
                "AND registrations.storage_key=?1 AND substr(?2, 1, length(registrations.scope_url))=registrations.scope_url",
                vec![storage_key.to_owned(), url.to_string()],
            ),
            StoredRegistrationLookup::StorageKey {
                storage_key,
                document_url: None,
            } => (
                "AND registrations.storage_key=?1",
                vec![storage_key.to_owned()],
            ),
            StoredRegistrationLookup::Scope(url) => {
                ("AND registrations.scope_url=?1", vec![url.to_string()])
            }
            #[cfg(test)]
            StoredRegistrationLookup::All => ("", Vec::new()),
        };
        let database = self.database.clone();
        move |connection| {
            let sql = format!(
                "SELECT registrations.storage_key, registrations.scope_url, options, properties, version_id, slot
                 FROM registrations JOIN versions USING(storage_key, scope_url)
                 WHERE versions.slot IS NOT NULL
                   AND unregistered = 0 {filter}
                 ORDER BY registrations.storage_key, registrations.scope_url, versions.slot",
            );
            let mut query = connection.prepare_cached(&sql)?;
            let candidates = query.query_map(rusqlite::params_from_iter(args), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            let pending = database.pending_retirements.lock();
            let mut registrations = Vec::new();
            for candidate in candidates {
                let (storage_key, scope, options, version, version_id, slot) = candidate?;
                if slot != "active" && pending.contains(&version_id) {
                    continue;
                }
                registrations.push(read_registration(
                    connection,
                    storage_key,
                    scope,
                    &options,
                    &version,
                    version_id,
                    &slot,
                )?);
            }
            Ok(registrations)
        }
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
    ) -> Result<InstalledScript> {
        self.query(move |connection| read_installed_source(connection, lookup))
    }

    pub(in super::super) fn enqueue_installed_source(
        &self,
        locate: impl FnOnce() -> Result<Option<InstalledScriptLookup>> + Send + 'static,
        complete: impl FnOnce(Result<Option<InstalledScript>>) + Send + 'static,
    ) -> Result<()> {
        self.enqueue_storage(
            move |store| {
                let Some(lookup) = locate()? else {
                    return Ok(None);
                };
                store
                    .with_connection(None, |connection| read_installed_source(connection, lookup))
                    .map(Some)
            },
            complete,
        )
    }

    fn enqueue_storage<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> Result<T> + Send + 'static,
        complete: impl FnOnce(Result<T>) + Send + 'static,
    ) -> Result<()> {
        let store = self.clone();
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            let result = runtime.blocking(move || work(&store)).await;
            complete(
                result
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result),
            );
        })?;
        Ok(())
    }
}

#[cfg(feature = "devtools")]
fn no_live_registrations(connection: &mut Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM registrations WHERE unregistered = 0)",
        [],
        |row| row.get(0),
    )?)
}

fn read_installed_source(
    connection: &Connection,
    lookup: InstalledScriptLookup,
) -> Result<InstalledScript> {
    let (properties, body) = connection
        .query_row(
            "SELECT properties, body FROM script_resources
             WHERE version_id=?1 AND request_url=?2 AND digest=?3
             ORDER BY name LIMIT 1",
            params![
                i64::try_from(lookup.version_id.as_u64())?,
                lookup.request_url.as_str(),
                lookup.digest,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
        )
        .optional()?
        .with_context(|| {
            format!(
                "installed Service Worker script `{}` is missing",
                lookup.request_url
            )
        })?;
    let bytes = body.with_context(|| {
        format!(
            "installed Service Worker script `{}` has no body",
            lookup.request_url
        )
    })?;
    let resource: WorkerScriptMetadata = serde_json::from_str(&properties)?;
    ensure!(
        resource.body_len == bytes.len() && resource.body_sha256 == moli_crypto::sha256_hex(&bytes),
        "stored Service Worker script does not match its recorded bytes"
    );
    Ok((WorkerScriptResource::new(resource), bytes.into()))
}

fn initialize(connection: &mut Connection) -> Result<u64> {
    connection.pragma_update(None, "foreign_keys", true)?;
    let application: i32 = connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let migration = match (application, version) {
        (0, 0) => Some(SERVICE_WORKER_SCHEMA),
        (APPLICATION_ID, 3) => Some(
            "ALTER TABLE registrations ADD COLUMN unregistered INTEGER NOT NULL DEFAULT 0
                 CHECK(unregistered IN (0, 1));
             DROP INDEX IF EXISTS registrations_pending_reap;
             DELETE FROM registrations WHERE json_extract(options, '$.unregistered') = 1;",
        ),
        (APPLICATION_ID, _) => {
            moli_sqlite::require_schema_version(connection, SCHEMA_VERSION)?;
            None
        }
        _ => anyhow::bail!("not a Service Worker database"),
    };
    if let Some(statements) = migration {
        let tx = connection.transaction()?;
        tx.execute_batch(statements)?;
        tx.execute_batch(
            "CREATE INDEX registrations_pending_reap
             ON registrations(storage_key, scope_url) WHERE unregistered = 1;",
        )?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    }
    if application == 0 {
        return Ok(1);
    }
    // A previous process may have acknowledged unregister before the last
    // controlled client went away. Those clients are gone when we reopen.
    connection.execute_batch(
        "DELETE FROM registrations WHERE unregistered = 1;
         DELETE FROM versions WHERE slot IS NULL;",
    )?;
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

fn write_registration(
    connection: &Connection,
    registration: &ServiceWorkerStoredRegistration,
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
    })?;
    // A new installation for this key can replace a tombstone left by
    // failed physical deletion, without reviving that generation's scripts.
    connection.execute(
        "DELETE FROM registrations WHERE storage_key=?1 AND scope_url=?2
         AND unregistered = 1",
        params![storage_key, scope],
    )?;
    connection.execute(
        "INSERT INTO registrations (storage_key, scope_url, options) VALUES (?1, ?2, ?3)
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
        let body = resource.staged_body().with_context(|| {
            format!(
                "cannot install Service Worker script `{}` without its body",
                resource.metadata.request_url
            )
        })?;
        write.execute(params![
            version_id,
            name,
            resource.metadata.request_url.as_str(),
            resource.metadata.body_sha256,
            serde_json::to_string(&resource.metadata)?,
            body.as_ref()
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
