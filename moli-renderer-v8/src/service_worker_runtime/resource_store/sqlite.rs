use std::{
    collections::BTreeSet,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, anyhow, ensure};

use moli_sqlite::{ConnectionOptions, Database, DatabaseLifetime, RuntimeHandle};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration_order: Option<u64>,
    update_via_cache: String,
    navigation_preload_state: ServiceWorkerNavigationPreloadState,
    last_update_check_time_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct StoredVersion {
    #[serde(default)]
    router_rules: Vec<super::super::static_router::RouterRule>,
    script_url: Url,
    script_kind: String,
    fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
    fetch_handler_type: ServiceWorkerFetchHandlerType,
}

#[derive(Clone)]
pub struct ServiceWorkerResourceStore {
    database: Database<anyhow::Error>,
    state: Arc<StoreState>,
    runtime: RuntimeHandle,
}

#[derive(Default)]
struct StoreState {
    // Failed deletions stay invisible to reads until a later operation
    // succeeds in deleting the retired rows.
    pending_retirements: parking_lot::Mutex<BTreeSet<i64>>,
    next_version_id: AtomicU64,
    next_registration_order: AtomicU64,
    path: Option<PathBuf>,
    #[cfg(test)]
    pending_persist_failures: std::sync::atomic::AtomicUsize,
}

impl StoreState {
    fn reap_retired_versions(&self, connection: &mut Connection) -> Result<()> {
        let mut pending = self.pending_retirements.lock();
        if pending.is_empty() {
            return Ok(());
        }
        while let Some(&version_id) = pending.first() {
            let tx = connection.transaction()?;
            let key = tx
                .query_row(
                    "DELETE FROM versions WHERE version_id=?1 AND slot IS NOT 'active'
                 RETURNING storage_key, scope_url",
                    [version_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            // Failed first activation can leave an empty registration. A retry
            // must never remove a newer installation under the same key.
            if let Some((storage_key, scope)) = key {
                tx.execute(
                    "DELETE FROM registrations WHERE storage_key=?1 AND scope_url=?2
                     AND NOT EXISTS (SELECT 1 FROM versions WHERE storage_key=?1 AND scope_url=?2)",
                    params![storage_key, scope],
                )?;
            }
            tx.commit()?;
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
            .field("path", &self.state.path)
            .finish_non_exhaustive()
    }
}

impl ServiceWorkerResourceStore {
    const CONNECTION_OPTIONS: ConnectionOptions = ConnectionOptions {
        cache_kib: 256,
        statement_cache_capacity: 16,
        lifetime: DatabaseLifetime::Persistent,
    };

    pub fn open(path: PathBuf, runtime: RuntimeHandle) -> Result<Self> {
        let store = Self::deferred(path, runtime, DatabaseLifetime::Persistent);
        store.ensure_open()?;
        Ok(store)
    }

    /// Keep a partition-owned handle without touching SQLite. A temporary
    /// partition starts with an empty registration catalog. If opening
    /// the database fails, the next access can retry the open.
    pub fn deferred(path: PathBuf, runtime: RuntimeHandle, lifetime: DatabaseLifetime) -> Self {
        let state = Arc::new(StoreState {
            path: Some(path.clone()),
            next_registration_order: AtomicU64::new(1),
            ..Default::default()
        });
        let allocator = state.clone();
        let database = Database::deferred(
            runtime.clone(),
            path,
            ConnectionOptions {
                lifetime,
                ..Self::CONNECTION_OPTIONS
            },
            lifetime == DatabaseLifetime::Temporary,
            move |connection| {
                let next = initialize(connection)?;
                allocator.next_registration_order.fetch_max(
                    initialize_registration_order(connection)?,
                    Ordering::Relaxed,
                );
                allocator.next_version_id.store(next, Ordering::Release);
                Ok(())
            },
        );
        Self {
            database,
            state,
            runtime,
        }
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
        Self {
            database: Database::from_connection_for_test(runtime.clone(), connection),
            runtime,
            state: Arc::new(StoreState {
                next_version_id: AtomicU64::new(1),
                next_registration_order: AtomicU64::new(1),
                ..Default::default()
            }),
        }
    }

    #[cfg(test)]
    pub(in super::super) fn is_open(&self) -> bool {
        // Zero marks a store whose durable version ID allocator has yet to
        // be initialized. Polling it never waits on the SQLite connection.
        self.state.next_version_id.load(Ordering::Acquire) != 0
    }

    // A freshly initialized allocator at 1 proves there are no installed
    // versions to restore. Zero is unknown, including after a failed open.
    pub(in super::super) fn can_register_without_lookup(&self) -> bool {
        self.state.next_version_id.load(Ordering::Acquire) == 1
    }

    pub(super) fn ensure_open(&self) -> Result<()> {
        self.query(|_| Ok(()))
    }

    pub(in super::super) fn next_version_id(&self) -> ServiceWorkerVersionId {
        let id = self.state.next_version_id.fetch_add(1, Ordering::Relaxed);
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
        self.database.execute_blocking(None, self.with_reap(query))
    }

    fn with_reap<T, F>(
        &self,
        query: F,
    ) -> impl FnOnce(&mut Connection) -> Result<T> + Send + use<T, F>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let state = self.state.clone();
        move |connection| {
            // Reads still return live versions when cleanup is temporarily blocked.
            let _ = state.reap_retired_versions(connection);
            query(connection)
        }
    }

    pub fn close(&self) -> Result<()> {
        let state = self.state.clone();
        self.database.close_with(move |connection| {
            state.next_version_id.store(0, Ordering::Release);
            state.reap_retired_versions(connection)
        })
    }

    fn mutate(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        #[cfg(test)]
        let state = self.state.clone();
        self.query(move |connection| {
            #[cfg(test)]
            state.check_persist_failure()?;
            operation(connection)
        })
    }

    pub(in super::super) fn allocate_registration_order(&self) -> u64 {
        self.state
            .next_registration_order
            .fetch_add(1, Ordering::Relaxed)
    }

    pub(in super::super) fn enqueue_lifecycle_write(
        &self,
        write: LifecycleWrite,
        complete: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Result<()> {
        self.database.submit(
            None,
            self.with_reap(self.lifecycle_mutation(write)),
            complete,
        )?;
        Ok(())
    }

    fn lifecycle_mutation(
        &self,
        write: LifecycleWrite,
    ) -> impl FnOnce(&mut Connection) -> Result<()> + Send + use<> {
        let state = self.state.clone();
        move |connection| {
            #[cfg(test)]
            state.check_persist_failure()?;
            match write {
                LifecycleWrite::Install(registration) => {
                    let tx = connection.transaction()?;
                    write_registration(&tx, &registration)?;
                    tx.commit()?;
                    state
                        .next_version_id
                        .fetch_max(registration.version_id.as_u64() + 1, Ordering::Relaxed);
                    state
                        .next_registration_order
                        .fetch_max(registration.registration_order + 1, Ordering::Relaxed);
                    registration.main_script_resource.release_staged_body();
                    for resource in registration.imported_script_resources.values() {
                        resource.release_staged_body();
                    }
                }
                LifecycleWrite::Promote {
                    key,
                    version_id,
                    fetch_handler_existence,
                    fetch_handler_type,
                } => {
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
                    detach_previous_version(&tx, &key.storage_key, scope, "active", id)?;
                    tx.execute(
                        "UPDATE versions SET slot='active', properties=?2 WHERE version_id=?1",
                        params![id, serde_json::to_string(&version)?],
                    )?;
                    tx.commit()?;
                }
            }
            Ok(())
        }
    }

    #[cfg(test)]
    pub(in super::super) fn store_installed_version(
        &self,
        registration: ServiceWorkerStoredRegistration,
    ) -> Result<()> {
        self.query(self.lifecycle_mutation(LifecycleWrite::Install(Box::new(registration))))
    }

    #[cfg(test)]
    pub(in super::super) fn promote_version(
        &self,
        key: ServiceWorkerRegistrationKey,
        version_id: ServiceWorkerVersionId,
        fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
        fetch_handler_type: ServiceWorkerFetchHandlerType,
    ) -> Result<()> {
        self.query(self.lifecycle_mutation(LifecycleWrite::Promote {
            key,
            version_id,
            fetch_handler_existence,
            fetch_handler_type,
        }))
    }

    pub(in super::super) fn update_registration_options(
        &self,
        key: ServiceWorkerRegistrationKey,
        update_via_cache: ServiceWorkerUpdateViaCache,
        preload: &ServiceWorkerNavigationPreloadState,
        last_update_check_time_ms: Option<u64>,
    ) -> Result<()> {
        let options = encode_registration_options(
            update_via_cache,
            preload,
            last_update_check_time_ms,
            None,
        )?;
        self.mutate(move |connection| {
            connection.execute(
                "UPDATE registrations SET options = json_patch(options, ?3) WHERE storage_key = ?1 AND scope_url = ?2
                 AND unregistered = 0",
                params![key.storage_key, key.scope_url.as_str(), options],
            )?;
            Ok(())
        })
    }

    pub(in super::super) fn mark_registration_unregistered(
        &self,
        key: ServiceWorkerRegistrationKey,
    ) -> Result<()> {
        self.mutate(move |connection| {
            let tx = connection.transaction()?;
            let scope = key.scope_url.as_str();
            tx.execute(
                "UPDATE registrations SET unregistered = 1
                 WHERE storage_key=?1 AND scope_url=?2",
                params![key.storage_key, scope],
            )?;
            // Live clients access installed scripts by version ID. Releasing
            // these slots lets a replacement register without removing them.
            tx.execute(
                "UPDATE versions SET slot=NULL WHERE storage_key=?1 AND scope_url=?2",
                params![key.storage_key, scope],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    #[cfg(test)]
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

    pub(in super::super) fn delete_registrations_for_storage_key(
        &self,
        storage_key: &str,
    ) -> Result<()> {
        let storage_key = storage_key.to_owned();
        #[cfg(test)]
        let state = self.state.clone();
        self.database.execute_blocking(
            Some(()),
            self.with_reap(move |connection| {
                #[cfg(test)]
                state.check_persist_failure()?;
                connection.execute(
                    "DELETE FROM registrations WHERE storage_key=?1",
                    [storage_key],
                )?;
                Ok(())
            }),
        )
    }

    pub(in super::super) fn enqueue_retirement(
        &self,
        version_id: ServiceWorkerVersionId,
        complete: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Result<()> {
        let state = self.state.clone();
        self.database.submit(
            Some(()),
            move |connection| {
                state
                    .pending_retirements
                    .lock()
                    .insert(i64::try_from(version_id.as_u64())?);
                #[cfg(test)]
                state.check_persist_failure()?;
                state.reap_retired_versions(connection)
            },
            complete,
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(in super::super) fn fail_next_persist_for_test(&self) {
        self.fail_next_persists_for_test(1);
    }

    #[cfg(test)]
    pub(in super::super) fn fail_next_persists_for_test(&self, count: usize) {
        self.state
            .pending_persist_failures
            .store(count, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(in super::super) fn pause_writes_for_test(&self) -> std::sync::mpsc::Sender<()> {
        let (resume, wait) = std::sync::mpsc::channel();
        self.database
            .submit(
                None,
                move |_| {
                    let _ = wait.recv_timeout(std::time::Duration::from_secs(10));
                    Ok(())
                },
                |result| result.unwrap(),
            )
            .unwrap();
        resume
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

    #[cfg(any(test, feature = "devtools"))]
    pub(in super::super) fn query_registrations(
        &self,
        lookup: StoredRegistrationLookup<'_>,
    ) -> Result<Vec<ServiceWorkerStoredRegistration>> {
        self.database.execute_blocking(
            Some(Vec::new()),
            self.with_reap(self.registration_query(lookup)),
        )
    }

    /// The caller submits the actual lookup. Only a registration job needs
    /// a writable store (and a recovered version allocator) on first use.
    pub(in super::super) fn enqueue_registration_lookup(
        &self,
        lookup: StoredRegistrationLookup<'_>,
        complete: impl FnOnce(Result<Vec<ServiceWorkerStoredRegistration>>) + Send + 'static,
    ) -> Result<()> {
        let read_only = !matches!(lookup, StoredRegistrationLookup::Key(_));
        self.database.submit(
            read_only.then(Vec::new),
            self.with_reap(self.registration_query(lookup)),
            complete,
        )?;
        Ok(())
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
        let matching_url = matches!(
            lookup,
            StoredRegistrationLookup::StorageKey {
                document_url: Some(_),
                ..
            }
        );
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
            #[cfg(test)]
            StoredRegistrationLookup::All => ("", Vec::new()),
        };
        let state = self.state.clone();
        move |connection| {
            let sql = format!(
                "SELECT registrations.storage_key, registrations.scope_url, options, properties, version_id, slot
                 FROM registrations JOIN versions USING(storage_key, scope_url)
                 WHERE versions.slot IS NOT NULL
                   AND unregistered = 0 {filter}
                 ORDER BY json_extract(options, '$.registration_order'), registrations.storage_key, registrations.scope_url, versions.slot",
            );
            let mut query = connection.prepare_cached(&sql)?;
            let mut rows = query.query(rusqlite::params_from_iter(args))?;
            let pending = state.pending_retirements.lock();
            let mut registrations = Vec::new();
            let mut current_scope = String::new();
            let mut scope_start = 0;
            let mut scope_failed = false;
            while let Some(row) = rows.next()? {
                let version_id = row.get(4)?;
                let slot = row.get_ref(5)?.as_str()?;
                if slot != "active" && pending.contains(&version_id) {
                    continue;
                }
                let scope_url = row.get_ref(1)?.as_str()?;
                // URL lookups have one storage key and contiguous slots per stored
                // scope. Distinct database keys can parse to the same URL.
                if matching_url && current_scope != scope_url {
                    scope_url.clone_into(&mut current_scope);
                    scope_start = registrations.len();
                    scope_failed = false;
                }
                // Still read the other slot so SQLite and I/O errors propagate.
                match read_registration(connection, row, scope_url, version_id, slot) {
                    Ok(registration) if !scope_failed => registrations.push(registration),
                    Ok(_) => {}
                    Err(error)
                        if matching_url
                            && !error.is::<rusqlite::Error>()
                            && !error.is::<std::io::Error>() =>
                    {
                        tracing::warn!(%error, version_id, scope_url, "skipping malformed Service Worker registration");
                        registrations.truncate(scope_start);
                        scope_failed = true;
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(registrations)
        }
    }

    #[cfg(test)]
    pub(in super::super) fn registration_count(&self) -> usize {
        // Inspect physical rows without making the assertion itself retry cleanup.
        self.database
            .execute_blocking(None, |connection| {
                let count: i64 =
                    connection
                        .query_row("SELECT count(*) FROM registrations", [], |row| row.get(0))?;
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
        locate: impl FnOnce() -> Result<Option<InstalledScriptSource>> + Send + 'static,
        complete: impl FnOnce(Result<Option<InstalledScript>>) + Send + 'static,
    ) -> Result<()> {
        // Looking up the live version takes the service state lock. Do that
        // off the Worker thread and before joining the database FIFO: a
        // lifecycle transition may hold the same lock while persisting.
        let store = self.clone();
        self.runtime.spawn(async move {
            let result = async {
                let lookup = match store.runtime.blocking(locate).await?? {
                    None => return Ok(None),
                    Some(InstalledScriptSource::Staged(script)) => return Ok(Some(*script)),
                    Some(InstalledScriptSource::Stored(lookup)) => lookup,
                };
                store
                    .database
                    .execute(
                        store
                            .with_reap(move |connection| read_installed_source(connection, lookup)),
                    )
                    .await
                    .map(Some)
            }
            .await;
            complete(result);
        })?;
        Ok(())
    }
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

#[test]
fn service_worker_journal_follows_the_partition_lifetime() -> Result<()> {
    for (lifetime, journal, normal) in [
        (DatabaseLifetime::Temporary, "memory", 0),
        (DatabaseLifetime::Persistent, "wal", 1),
    ] {
        let dir = tempfile::tempdir()?;
        let store = ServiceWorkerResourceStore::deferred(
            dir.path().join("resources.sqlite"),
            super::runtime_for_test(),
            lifetime,
        );
        let check = |level| -> Result<()> {
            let actual = store
                .query(|connection| Ok(moli_sqlite::journal_settings_for_test(connection)?))?;
            assert_eq!(actual, (journal.to_owned(), level));
            Ok(())
        };
        check(normal)?;
        let mut waiting = super::tests::stored_registration();
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        let key = super::tests::registration_key_for(&waiting);
        store.store_installed_version(waiting.clone())?;
        check(normal)?;
        // Use a separate registration so unregistering leaves the waiting
        // version available for promotion.
        let mut other = super::tests::stored_registration();
        other.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        other.storage_key = "other".into();
        other.version_id = store.next_version_id();
        other.registration_order += 1;
        let other_key = super::tests::registration_key_for(&other);
        store.store_installed_version(other)?;
        store.mark_registration_unregistered(other_key.clone())?;
        check(normal)?;
        store.promote_version(
            key.clone(),
            waiting.version_id,
            waiting.fetch_handler_existence,
            waiting.fetch_handler_type,
        )?;
        check(normal)?;

        let mut failed = super::tests::stored_registration();
        failed.version_id = store.next_version_id();
        failed.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        store.store_installed_version(failed.clone())?;
        store.delete_registration(&other_key)?;
        check(normal)?;
        let (send, receive) = std::sync::mpsc::channel();
        store.enqueue_retirement(failed.version_id, move |result| send.send(result).unwrap())?;
        receive.recv_timeout(std::time::Duration::from_secs(10))??;
        check(normal)?;
        assert_eq!(
            store.versions_for_key(&key),
            vec![super::tests::stored_registration()]
        );

        store.delete_registration(&key)?;
        check(normal)?;
        store.close()?;
    }
    Ok(())
}

fn initialize(connection: &mut Connection) -> Result<u64> {
    connection.pragma_update(None, "foreign_keys", true)?;
    let application: i32 = connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if (application, version) == (APPLICATION_ID, SCHEMA_VERSION) {
        // The layout is current.
    } else if matches!((application, version), (0, 0) | (APPLICATION_ID, 3)) {
        let tx = connection.transaction()?;
        if application == APPLICATION_ID {
            tx.execute_batch("DROP TABLE IF EXISTS script_resources; DROP TABLE IF EXISTS versions; DROP TABLE IF EXISTS registrations;")?;
        } else {
            ensure!(
                tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%')",
                    [],
                    |row| row.get::<_, bool>(0)
                )?,
                "unidentified Service Worker database"
            );
        }
        tx.execute_batch(SERVICE_WORKER_SCHEMA)?;
        tx.execute_batch(
            "CREATE INDEX registrations_pending_reap
             ON registrations(storage_key, scope_url) WHERE unregistered = 1;",
        )?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        return Ok(1);
    } else {
        anyhow::bail!("unsupported Service Worker database {application}/{version}");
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

fn initialize_registration_order(connection: &Connection) -> Result<u64> {
    let last: i64 = connection.query_row(
        "SELECT coalesce(max(json_extract(options, '$.registration_order')), 0) FROM registrations",
        [],
        |row| row.get(0),
    )?;
    // Older databases exposed this deterministic order before any insertion
    // index was recorded. Preserve it when assigning indices on upgrade.
    let added = connection.execute(
        "WITH missing AS MATERIALIZED (
            SELECT storage_key, scope_url,
                   row_number() OVER (ORDER BY storage_key, scope_url) + ?1 AS position
              FROM registrations WHERE json_extract(options, '$.registration_order') IS NULL
        )
        UPDATE registrations AS r
           SET options=json_set(r.options, '$.registration_order', missing.position)
          FROM missing WHERE r.storage_key=missing.storage_key AND r.scope_url=missing.scope_url",
        [last],
    )?;
    Ok(u64::try_from(last)? + added as u64 + 1)
}

fn encode_registration_options(
    update_via_cache: ServiceWorkerUpdateViaCache,
    preload: &ServiceWorkerNavigationPreloadState,
    last_update_check_time_ms: Option<u64>,
    registration_order: Option<u64>,
) -> Result<String> {
    Ok(serde_json::to_string(&RegistrationOptions {
        registration_order,
        update_via_cache: update_via_cache.as_str().to_owned(),
        navigation_preload_state: preload.clone(),
        last_update_check_time_ms,
    })?)
}

// Slot changes commit before the owner publishes them. A displaced
// active can still import scripts, and a displaced waiter may be activating.
// Keep their exact-version resources until the owner retires each version.
fn detach_previous_version(
    connection: &Connection,
    storage_key: &str,
    scope: &str,
    slot: &str,
    version_id: i64,
) -> Result<()> {
    connection.execute(
        "UPDATE versions SET slot=NULL
         WHERE storage_key=?1 AND scope_url=?2 AND slot=?3 AND version_id!=?4",
        params![storage_key, scope, slot, version_id],
    )?;
    Ok(())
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
        Some(registration.registration_order),
    )?;
    let version = serde_json::to_string(&StoredVersion {
        router_rules: registration.router_rules.clone(),
        script_url: registration.script_url.clone(),
        script_kind: match registration.script_kind {
            WorkerScriptKind::Classic => "classic",
            WorkerScriptKind::Module => "module",
        }
        .to_owned(),
        fetch_handler_existence: registration.fetch_handler_existence,
        fetch_handler_type: registration.fetch_handler_type,
    })?;
    connection.execute(
        "INSERT INTO registrations (storage_key, scope_url, options) VALUES (?1, ?2, ?3)
         ON CONFLICT(storage_key, scope_url) DO UPDATE SET options=excluded.options
         WHERE options != excluded.options",
        params![storage_key, scope, options],
    )?;
    detach_previous_version(connection, storage_key, scope, slot, version_id)?;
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
    row: &rusqlite::Row<'_>,
    scope_url: &str,
    version_id: i64,
    slot: &str,
) -> Result<ServiceWorkerStoredRegistration> {
    let options: RegistrationOptions = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
    let version: StoredVersion = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
    let mut scripts = connection
        .prepare_cached("SELECT name, properties FROM script_resources WHERE version_id=?1")?;
    let mut rows = scripts.query([version_id])?;
    let mut main = None;
    let mut imports = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let name = row.get_ref(0)?.as_str()?;
        let properties = row.get_ref(1)?.as_str()?;
        let resource = WorkerScriptResource::new(serde_json::from_str(properties)?);
        if name.is_empty() {
            main = Some(resource);
        } else {
            imports.insert(name.to_owned(), resource);
        }
    }
    // Unregister and later writes use the serialized URL as the database key.
    // Normalizing a stored key here could redirect them to another registration.
    let parsed_scope = Url::parse(scope_url)?;
    ensure!(
        parsed_scope.as_str() == scope_url,
        "noncanonical stored Service Worker scope: {scope_url}"
    );
    Ok(ServiceWorkerStoredRegistration {
        router_rules: version.router_rules,
        version_id: ServiceWorkerVersionId(u64::try_from(version_id)?),
        registration_order: options.registration_order.unwrap_or_default(),
        storage_key: row.get(0)?,
        scope_url: parsed_scope,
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
