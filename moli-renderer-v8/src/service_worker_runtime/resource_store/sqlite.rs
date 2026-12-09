use std::{fs, io::BufReader, sync::Arc};

use anyhow::{Context, ensure};

use moli_sqlite::{ConnectionOptions, OpenMode, RuntimeHandle};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::{DeserializeSeed, Error as _, MapAccess, Visitor};

use super::*;

const APPLICATION_ID: i32 = 0x4d4c5357; // MLSW
const SCHEMA_VERSION: u32 = 1;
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
CREATE TABLE active_versions (
    storage_key TEXT NOT NULL,
    scope_url TEXT NOT NULL,
    properties TEXT NOT NULL,
    PRIMARY KEY (storage_key, scope_url),
    FOREIGN KEY (storage_key, scope_url) REFERENCES registrations ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE script_resources (
    storage_key TEXT NOT NULL,
    scope_url TEXT NOT NULL,
    name TEXT NOT NULL,
    request_url TEXT NOT NULL,
    digest TEXT NOT NULL,
    properties TEXT NOT NULL,
    body BLOB,
    PRIMARY KEY (storage_key, scope_url, name),
    FOREIGN KEY (storage_key, scope_url) REFERENCES active_versions ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX script_resources_by_request ON script_resources(storage_key, scope_url, request_url);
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

pub(super) struct SqlResourceStore {
    connection: Arc<Mutex<Option<Connection>>>,
    runtime: RuntimeHandle,
    path: Option<PathBuf>,
}

impl SqlResourceStore {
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
        let connection = runtime.wait(async move {
            worker
                .blocking(move || -> Result<Connection> {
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
                    Ok(connection)
                })
                .await
        })???;
        Ok(Self {
            connection: Arc::new(Mutex::new(Some(connection))),
            runtime,
            path,
        })
    }

    pub(super) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let connection = self.connection.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || {
                    let mut connection = connection.lock();
                    let connection = connection
                        .as_mut()
                        .context("Service Worker store is closed")?;
                    query(connection)
                })
                .await
        })??
    }

    pub(super) fn close(&self) -> Result<()> {
        let connection = self.connection.clone();
        let runtime = self.runtime.clone();
        self.runtime.wait(async move {
            runtime
                .blocking(move || -> Result<()> {
                    if let Some(connection) = connection.lock().take() {
                        connection.close().map_err(|(_, error)| error)?;
                    }
                    Ok(())
                })
                .await
        })??
    }

    pub(super) fn store_registration(
        &self,
        registration: ServiceWorkerStoredRegistration,
    ) -> Result<()> {
        self.query(move |connection| {
            let tx = connection.transaction()?;
            write_registration(&tx, &registration)?;
            tx.commit()?;
            Ok(())
        })
    }

    pub(super) fn delete_registration(&self, key: ServiceWorkerRegistrationKey) -> Result<()> {
        self.query(move |connection| {
            connection.execute(
                "DELETE FROM registrations WHERE storage_key=?1 AND scope_url=?2",
                params![key.storage_key, key.scope_url.as_str()],
            )?;
            Ok(())
        })
    }

    pub(super) fn registrations_for(
        &self,
        storage_key: Option<String>,
        scope: Option<Url>,
        exact: bool,
    ) -> Result<Vec<ServiceWorkerStoredRegistration>> {
        self.query(move |connection| {
            let (filter, args): (&str, Vec<&str>) = match (storage_key.as_deref(), scope.as_ref()) {
                (Some(key), Some(scope)) if exact => (
                    "WHERE registrations.storage_key=?1 AND registrations.scope_url=?2", vec![key, scope.as_str()]
                ),
                (Some(key), Some(scope)) => (
                    "WHERE registrations.storage_key=?1 AND substr(?2, 1, length(registrations.scope_url))=registrations.scope_url", vec![key, scope.as_str()]
                ),
                (Some(key), None) => ("WHERE registrations.storage_key=?1", vec![key]),
                (None, Some(scope)) => ("WHERE registrations.scope_url=?1", vec![scope.as_str()]),
                (None, None) => ("", Vec::new()),
            };
            let sql = format!(
                "SELECT registrations.storage_key, registrations.scope_url, options, properties
                 FROM registrations JOIN active_versions USING(storage_key, scope_url)
                 {filter}
                 ORDER BY registrations.storage_key, registrations.scope_url",
            );
            let mut query = connection.prepare_cached(&sql)?;
            let candidates = query.query_map(rusqlite::params_from_iter(args), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, String>(3)?))
            })?;
            let mut registrations = Vec::new();
            for candidate in candidates {
                let (storage_key, scope, options, version) = candidate?;
                registrations.push(read_registration(connection, storage_key, scope, &options, &version)?);
            }
            Ok(registrations)
        })
    }

    pub(super) fn is_empty(&self) -> Result<bool> {
        self.query(|connection| {
            Ok(connection.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM registrations)",
                [],
                |row| row.get(0),
            )?)
        })
    }

    #[cfg(test)]
    pub(super) fn count(&self) -> Result<usize> {
        self.query(|connection| {
            let count: i64 =
                connection.query_row("SELECT count(*) FROM registrations", [], |row| row.get(0))?;
            Ok(usize::try_from(count)?)
        })
    }

    pub(super) fn read_installed_source(
        &self,
        key: ServiceWorkerRegistrationKey,
        request_url: Url,
        expected_digest: Option<String>,
    ) -> Result<Option<(ServiceWorkerScriptResource, bytes::Bytes)>> {
        self.query(move |connection| {
            let row = connection
                .query_row(
                    "SELECT properties, body FROM script_resources
                 WHERE storage_key=?1 AND scope_url=?2 AND request_url=?3 AND body IS NOT NULL
                   AND (?4 IS NULL OR digest=?4)
                 ORDER BY name LIMIT 1",
                    params![
                        key.storage_key,
                        key.scope_url.as_str(),
                        request_url.as_str(),
                        expected_digest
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
        })
    }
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
            let reader = BufReader::new(fs::File::open(path)?);
            let mut deser = serde_json::Deserializer::from_reader(reader);
            LegacyFile(&tx).deserialize(&mut deser)?;
            deser.end()?;
        }
        tx.execute("UPDATE store_state SET imported=1", [])?;
        tx.commit()?;
    }
    Ok(())
}

fn write_registration(
    connection: &Connection,
    registration: &ServiceWorkerStoredRegistration,
) -> Result<()> {
    let scope = registration.scope_url.as_str();
    let storage_key = &registration.storage_key;
    let options = serde_json::to_string(&RegistrationOptions {
        update_via_cache: registration.update_via_cache.as_str().to_owned(),
        navigation_preload_state: Some(JsonNavigationPreloadState::from(
            &registration.navigation_preload_state,
        )),
        last_update_check_time_ms: registration.last_update_check_time_ms,
    })?;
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
    connection.execute(
        "INSERT INTO active_versions VALUES (?1, ?2, ?3)
         ON CONFLICT(storage_key, scope_url) DO UPDATE SET properties=excluded.properties
         WHERE properties != excluded.properties",
        params![storage_key, scope, version],
    )?;
    let mut existing = connection.prepare_cached(
        "SELECT name FROM script_resources WHERE storage_key=?1 AND scope_url=?2 AND name!=''",
    )?;
    let old = existing
        .query_map(params![storage_key, scope], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for name in old {
        if !registration.imported_script_resources.contains_key(&name) {
            connection.execute(
                "DELETE FROM script_resources WHERE storage_key=?1 AND scope_url=?2 AND name=?3",
                params![storage_key, scope, name],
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
        "INSERT INTO script_resources VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(storage_key, scope_url, name) DO UPDATE SET
            request_url=excluded.request_url, properties=excluded.properties,
            body=CASE WHEN excluded.body IS NOT NULL THEN excluded.body
                      WHEN digest=excluded.digest THEN body ELSE NULL END,
            digest=excluded.digest
         WHERE properties!=excluded.properties OR (body IS NULL AND excluded.body IS NOT NULL)",
    )?;
    for (name, resource) in all_resources {
        let body = resource.staged_body();
        write.execute(params![
            storage_key,
            scope,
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
) -> Result<ServiceWorkerStoredRegistration> {
    let options: RegistrationOptions = serde_json::from_str(options)?;
    let version: StoredVersion = serde_json::from_str(version)?;
    let mut scripts = connection.prepare_cached(
        "SELECT name, properties FROM script_resources WHERE storage_key=?1 AND scope_url=?2",
    )?;
    let mut rows = scripts.query(params![storage_key, scope_url])?;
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
    .into_stored_registration()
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
        while let Some((_, registration)) =
            map.next_entry::<serde::de::IgnoredAny, JsonStoredRegistration>()?
        {
            let registration = registration
                .into_stored_registration()
                .map_err(A::Error::custom)?;
            write_registration(self.0, &registration).map_err(A::Error::custom)?;
        }
        Ok(())
    }
}
