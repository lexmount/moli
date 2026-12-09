use std::{
    fmt, fs,
    io::BufReader,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, ensure};

use moli_sqlite::{ConnectionOptions, OpenMode, RuntimeHandle};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::{DeserializeSeed, Error as _, MapAccess, Visitor};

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
";
const VERSION_SCHEMA: &str = "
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
    navigation_preload_state: Option<JsonNavigationPreloadState>,
    last_update_check_time_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct StoredVersion {
    script_url: String,
    script_kind: String,
    lifecycle_state: String,
    fetch_handler_existence: Option<String>,
    fetch_handler_type: Option<String>,
}

#[derive(Clone)]
pub struct ServiceWorkerResourceStore {
    database: Arc<ResourceDatabase>,
    runtime: RuntimeHandle,
}

struct ResourceDatabase {
    connection: parking_lot::Mutex<Option<Connection>>,
    next_version_id: AtomicU64,
    path: Option<PathBuf>,
    #[cfg(test)]
    revision: AtomicU64,
    #[cfg(test)]
    fail_next_persist: std::sync::atomic::AtomicBool,
}

impl fmt::Debug for ServiceWorkerResourceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceWorkerResourceStore")
            .field("path", &self.database.path)
            .finish_non_exhaustive()
    }
}

impl ServiceWorkerResourceStore {
    pub(super) fn open(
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
                next_version_id: AtomicU64::new(next_version_id),
                path,
                #[cfg(test)]
                revision: AtomicU64::new(0),
                #[cfg(test)]
                fail_next_persist: Default::default(),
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
        query(
            connection
                .as_mut()
                .context("Service Worker store is closed")?,
        )
    }

    pub fn close(&self) -> Result<()> {
        let database = self.database.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || -> Result<()> {
                    if let Some(connection) = database.connection.lock().take() {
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
            ensure!(
                !database.fail_next_persist.swap(false, Ordering::Relaxed),
                "injected Service Worker persistence failure"
            );
            operation(connection)?;
            #[cfg(test)]
            database.revision.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }

    pub(in super::super) fn store_registration(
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
                "UPDATE registrations SET options = ?3 WHERE storage_key = ?1 AND scope_url = ?2",
                params![key.storage_key, key.scope_url.as_str(), options],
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
        self.mutate(move |connection| {
            connection.execute(
                "DELETE FROM versions WHERE version_id=?1 AND slot IS NULL",
                [i64::try_from(version_id.as_u64())?],
            )?;
            Ok(())
        })
    }

    #[cfg(test)]
    pub(in super::super) fn fail_next_persist_for_test(&self) {
        self.database
            .fail_next_persist
            .store(true, Ordering::Relaxed);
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
                "SELECT registrations.storage_key, registrations.scope_url, options, properties, version_id
                 FROM registrations JOIN versions USING(storage_key, scope_url)
                 WHERE versions.slot IS NOT NULL {filter}
                 ORDER BY registrations.storage_key, registrations.scope_url, versions.slot",
            );
            let mut query = connection.prepare_cached(&sql)?;
            let candidates = query.query_map(rusqlite::params_from_iter(args), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, i64>(4)?))
            })?;
            let mut registrations = Vec::new();
            for candidate in candidates {
                let (storage_key, scope, options, version, version_id) = candidate?;
                registrations.push(read_registration(
                    connection, storage_key, scope, &options, &version, version_id,
                )?);
            }
            Ok(registrations)
        })
    }

    fn is_empty_query(&self) -> Result<bool> {
        self.query(|connection| {
            Ok(connection.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM registrations)",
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
        locate: impl FnOnce() -> Option<InstalledScriptLookup> + Send + 'static,
        complete: impl FnOnce(Result<Option<InstalledScript>>) + Send + 'static,
    ) -> Result<()> {
        let store = self.clone();
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            let result = runtime
                .blocking(move || {
                    let Some(lookup) = locate() else {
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
    let row = connection
        .query_row(
            "SELECT properties, body FROM script_resources
             WHERE version_id=?1 AND request_url=?2 AND digest=?3 AND body IS NOT NULL
             ORDER BY name LIMIT 1",
            params![
                i64::try_from(lookup.version_id.as_u64())?,
                lookup.request_url.as_str(),
                lookup.digest,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    row.map(|(properties, bytes)| {
        let resource: JsonScriptResource = serde_json::from_str(&properties)?;
        ensure!(
            resource.body_len == bytes.len()
                && resource.body_sha256 == moli_crypto::sha256_hex(&bytes),
            "stored Service Worker script does not match its recorded bytes"
        );
        Ok((resource.into_script_resource()?, bytes.into()))
    })
    .transpose()
}

fn initialize(connection: &mut Connection, legacy: Option<&Path>) -> Result<()> {
    connection.pragma_update(None, "foreign_keys", true)?;
    let application: i32 = connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if (application, version) == (0, 0) {
        let tx = connection.transaction()?;
        tx.execute_batch(SERVICE_WORKER_SCHEMA)?;
        tx.execute_batch(VERSION_SCHEMA)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    } else {
        ensure!(
            application == APPLICATION_ID,
            "not a Service Worker database"
        );
        if version == 1 {
            let tx = connection.transaction()?;
            tx.execute_batch(
                "ALTER TABLE script_resources RENAME TO previous_scripts;
                 ALTER TABLE active_versions RENAME TO previous_versions;",
            )?;
            tx.execute_batch(VERSION_SCHEMA)?;
            tx.execute_batch(
                "INSERT INTO versions
                    SELECT storage_key, scope_url, row_number() OVER (ORDER BY storage_key, scope_url),
                           CASE json_extract(properties, '$.lifecycle_state')
                               WHEN 'installed' THEN 'waiting' ELSE 'active' END,
                           properties
                    FROM previous_versions;
                 INSERT INTO script_resources
                    SELECT version_id, name, request_url, digest,
                           previous_scripts.properties, body
                    FROM previous_scripts JOIN versions USING(storage_key, scope_url);
                 DROP TABLE previous_scripts;
                 DROP TABLE previous_versions;",
            )?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        } else {
            moli_sqlite::require_schema_version(connection, SCHEMA_VERSION)?;
        }
    }
    let imported: bool =
        connection.query_row("SELECT imported FROM store_state", [], |row| row.get(0))?;
    if !imported {
        let tx = connection.transaction()?;
        if let Some(path) = legacy.filter(|path| path.exists()) {
            let reader = BufReader::new(fs::File::open(path)?);
            let mut deser = serde_json::Deserializer::from_reader(reader);
            LegacyFile(&tx).deserialize(&mut deser)?;
            deser.end()?;
        }
        tx.execute("UPDATE store_state SET imported=1", [])?;
        tx.commit()?;
    }
    connection.execute("DELETE FROM versions WHERE slot IS NULL", [])?;
    Ok(())
}

fn next_version_id(connection: &Connection) -> Result<u64> {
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
        navigation_preload_state: Some(JsonNavigationPreloadState::from(preload)),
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
        script_url: registration.script_url.to_string(),
        script_kind: worker_script_kind_to_store_str(registration.script_kind).to_owned(),
        lifecycle_state: registration.lifecycle_state.as_str().to_owned(),
        fetch_handler_existence: Some(
            fetch_handler_existence_to_store_str(registration.fetch_handler_existence).to_owned(),
        ),
        fetch_handler_type: Some(
            fetch_handler_type_to_store_str(registration.fetch_handler_type).to_owned(),
        ),
    })?;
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
        "INSERT INTO versions VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(storage_key, scope_url, version_id) DO UPDATE SET
            slot=excluded.slot, properties=excluded.properties
         WHERE slot IS NOT excluded.slot OR properties!=excluded.properties",
        params![storage_key, scope, version_id, slot, version],
    )?;
    let mut existing = connection.prepare_cached(
        "SELECT name FROM script_resources
         WHERE version_id=?1 AND name!=''",
    )?;
    let old = existing
        .query_map([version_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for name in old {
        if !registration.imported_script_resources.contains_key(&name) {
            connection.execute(
                "DELETE FROM script_resources
                 WHERE version_id=?1 AND name=?2",
                params![version_id, name],
            )?;
        }
    }
    let all_resources = std::iter::once(("", &registration.main_script_resource)).chain(
        registration
            .imported_script_resources
            .iter()
            .map(|(key, value)| (key.as_str(), value)),
    );
    let mut write = connection.prepare_cached(
        "INSERT INTO script_resources VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(version_id, name) DO UPDATE SET
            request_url=excluded.request_url, properties=excluded.properties,
            body=CASE WHEN excluded.body IS NOT NULL THEN excluded.body
                      WHEN digest=excluded.digest THEN body ELSE NULL END,
            digest=excluded.digest
         WHERE properties!=excluded.properties OR (body IS NULL AND excluded.body IS NOT NULL)",
    )?;
    for (name, resource) in all_resources {
        let body = resource.staged_body();
        write.execute(params![
            version_id,
            name,
            resource.request_url.as_str(),
            resource.body_sha256,
            serde_json::to_string(&JsonScriptResource::from(resource))?,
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
        let resource = serde_json::from_str(&properties)?;
        if name.is_empty() {
            main = Some(resource);
        } else {
            imports.insert(name, resource);
        }
    }
    JsonStoredRegistration {
        storage_key: Some(storage_key),
        scope_url,
        script_url: version.script_url,
        script_kind: version.script_kind,
        update_via_cache: options.update_via_cache,
        lifecycle_state: version.lifecycle_state,
        fetch_handler_existence: version.fetch_handler_existence,
        fetch_handler_type: version.fetch_handler_type,
        last_update_check_time_ms: options.last_update_check_time_ms,
        navigation_preload_state: options.navigation_preload_state,
        main_script_resource: main.context("Service Worker version has no main script")?,
        imported_script_resources: imports,
    }
    .into_stored_registration(ServiceWorkerVersionId(u64::try_from(version_id)?))
}

struct LegacyFile<'a>(&'a Connection);
struct LegacyRegistrations<'a>(&'a Connection);

impl<'de> DeserializeSeed<'de> for LegacyFile<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LegacyFile<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a legacy Service Worker registration file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut version = None;
        let mut registrations = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => version = Some(map.next_value::<u32>()?),
                "registrations" if !registrations => {
                    map.next_value_seed(LegacyRegistrations(self.0))?;
                    registrations = true;
                }
                "version" | "registrations" => {
                    return Err(A::Error::custom("duplicate legacy resource store field"));
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        if !matches!(version, Some(1 | 2)) {
            return Err(A::Error::custom(
                "unsupported legacy Service Worker resource store version",
            ));
        }
        if !registrations {
            return Err(A::Error::missing_field("registrations"));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for LegacyRegistrations<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LegacyRegistrations<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Service Worker registrations")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut next = next_version_id(self.0).map_err(A::Error::custom)?;
        while let Some((_, registration)) =
            map.next_entry::<serde::de::IgnoredAny, JsonStoredRegistration>()?
        {
            let registration = registration
                .into_stored_registration(ServiceWorkerVersionId(next))
                .map_err(A::Error::custom)?;
            write_registration(self.0, &registration).map_err(A::Error::custom)?;
            next += 1;
        }
        Ok(())
    }
}
