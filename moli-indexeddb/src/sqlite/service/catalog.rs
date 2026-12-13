//! The logical namespace uses the service's existing registration map. There
//! is no separately updated catalog database and no legacy JSON discovery.

use super::*;
mod layout;
#[cfg(test)]
pub(super) use layout::Boundary;
use layout::io_error;
pub(super) use layout::{DiskCatalog, hash_database_name};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseSummary {
    pub name: crate::IndexedDbName,
    pub version: u64,
}

pub type CatalogSnapshot = Vec<DatabaseSummary>;

// Only committed, unopened names live here. An owner-wide scan fills
// the remaining gaps once. Never retain failed lookups or a SQL connection.
#[derive(Default)]
pub(super) struct OwnerIndex {
    pub(super) gate: Arc<tokio::sync::Mutex<()>>,
    complete: bool,
    pub(super) cold: BTreeMap<crate::IndexedDbName, Header>,
}

pub(super) struct CatalogRecovery {
    root: PathBuf,
    fresh: bool,
    ready: tokio::sync::OnceCell<Arc<DiskCatalog>>,
}

impl Registry {
    fn header(&self, owner: &[u8], name: &crate::IndexedDbName) -> Option<&Header> {
        self.discovered.get(owner)?.cold.get(name)
    }

    fn covers(&self, owner: &[u8], name: Option<&crate::IndexedDbName>) -> bool {
        self.discovered.get(owner).is_some_and(|index| {
            index.complete
                || name.is_some_and(|name| {
                    index.cold.contains_key(name)
                        || self.entries.contains_key(&(owner.to_vec(), name.clone()))
                })
        })
    }

    fn complete_index(&self, owner: &[u8]) -> Result<&OwnerIndex, IndexedDbError> {
        self.discovered
            .get(owner)
            .filter(|index| index.complete)
            .ok_or_else(|| IndexedDbError::InvalidState("IndexedDB catalog was cleared".into()))
    }

    pub(super) fn check_access(&self, owner: &[u8]) -> Result<(), IndexedDbError> {
        if self.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        self.check_owner(owner)
    }
    fn owner_clients<'a>(&'a self, owner: &'a [u8]) -> impl Iterator<Item = &'a DatabaseClient> {
        self.entries
            .range((owner.to_vec(), crate::IndexedDbName::default())..)
            .take_while(move |((stored, _), _)| stored == owner)
            .map(|(_, client)| client)
    }

    pub(super) fn retain_clients(&mut self, keep: impl Fn(&DatabaseClient) -> bool) {
        self.entries.retain(|_, client| {
            let retained = keep(client);
            if !retained && let Some(path) = client.location.disk_path() {
                self.paths.remove(path);
            }
            retained
        });
    }

    pub(super) fn reap_closed(&mut self) {
        self.retain_clients(|client| {
            !client.state.closed.load(Ordering::Acquire)
                || client.state.failure.lock().is_some()
                || (client.catalog.is_some()
                    && (!client.state.deleted.load(Ordering::Acquire)
                        || client.state.replacement.lock().is_some()))
        });
    }

    pub(super) fn discovered_version(
        &self,
        key: &(Vec<u8>, crate::IndexedDbName),
        generation: [u8; 16],
    ) -> Option<u64> {
        self.header(&key.0, &key.1)
            .filter(|header| header.generation == generation)
            .map(|header| header.version)
            .or_else(|| {
                self.entries
                    .get(key)
                    .filter(|client| client.identity.generation == generation)
                    .and_then(|client| client.state.discovered)
            })
    }
}

impl Service {
    /// Startup only: the caller holds the profile lock and has not opened a
    /// V8 realm. Filesystem recovery can block here; every SQLite connection,
    /// including header inspection, still opens and closes on a SQL worker.
    pub fn on_disk(root: PathBuf, config: ServiceConfig) -> Result<Self, IndexedDbError> {
        let service = Self::with_owned_runtime(config)
            .map_err(dispatch_error)?
            .with_disk_catalog(root, false);
        service.ensure_catalog()?;
        Ok(service)
    }

    /// Recover this namespace on the partition's shared SQL executor.
    pub fn on_disk_with_runtime(
        root: PathBuf,
        config: ServiceConfig,
        runtime: RuntimeHandle,
    ) -> Result<Self, IndexedDbError> {
        let service = Self::deferred_on_disk(root, config, runtime, false)?;
        service.ensure_catalog()?;
        Ok(service)
    }

    /// Partition construction publishes a handle before filesystem recovery.
    /// The first factory task or native storage operation requests recovery.
    /// An unsuccessful attempt never publishes a partial namespace.
    pub fn deferred_on_disk(
        root: PathBuf,
        config: ServiceConfig,
        runtime: RuntimeHandle,
        fresh_partition: bool,
    ) -> Result<Self, IndexedDbError> {
        Ok(Self::with_runtime(config, runtime)
            .map_err(dispatch_error)?
            .with_disk_catalog(root, fresh_partition))
    }

    fn with_disk_catalog(mut self, root: PathBuf, fresh: bool) -> Self {
        self.client.catalog = Some(Arc::new(CatalogRecovery {
            root,
            fresh,
            ready: tokio::sync::OnceCell::new(),
        }));
        self
    }
}

impl ServiceClient {
    #[cfg(test)]
    pub(super) fn catalog_for_test(&self) -> Arc<DiskCatalog> {
        self.ready_catalog().unwrap().expect("disk catalog")
    }

    /// Whether the directory is ready for use.
    pub fn catalog_recovered(&self) -> bool {
        self.catalog
            .as_ref()
            .is_none_or(|catalog| catalog.ready.initialized())
    }

    pub(super) fn initially_empty(&self) -> bool {
        self.catalog.as_ref().is_none_or(|c| c.fresh)
    }

    fn owner_discovered(&self, owner: &[u8]) -> bool {
        self.catalog.is_none() || self.registry.lock().covers(owner, None)
    }

    pub fn request_databases(
        &self,
        owner: Vec<u8>,
        finish: impl FnOnce(Result<CatalogSnapshot, IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        let service = self.clone();
        self.request_discovery(owner.clone(), move |result| {
            finish(result.and_then(|()| service.discovered_databases(&owner)));
        })
    }

    pub(super) fn request_discovery(
        &self,
        owner: Vec<u8>,
        finish: impl FnOnce(Result<(), IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        if self.owner_discovered(&owner) {
            finish(Ok(()));
        } else {
            let client = self.clone();
            self.runtime.spawn(async move {
                finish(client.discover(owner, None, |_, _| ()).await);
            })?;
        }
        Ok(())
    }

    pub(super) fn ready_catalog(&self) -> Result<Option<Arc<DiskCatalog>>, IndexedDbError> {
        self.catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .ready
                    .get()
                    .ok_or_else(|| {
                        IndexedDbError::InvalidState("IndexedDB catalog is recovering".into())
                    })
                    .cloned()
            })
            .transpose()
    }

    pub(super) fn ensure_catalog(&self) -> Result<(), IndexedDbError> {
        if self.catalog_recovered() {
            return self.ready_catalog().map(|_| ());
        }
        let client = self.clone();
        self.runtime
            .wait(async move { client.recover_catalog().await })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    pub(super) async fn recover_catalog(&self) -> Result<(), IndexedDbError> {
        let Some(recovery) = &self.catalog else {
            return Ok(());
        };
        recovery
            .ready
            .get_or_try_init(|| self.read_catalog(recovery.root.clone(), recovery.fresh))
            .await?;
        Ok(())
    }

    async fn read_catalog(
        &self,
        root: PathBuf,
        fresh: bool,
    ) -> Result<Arc<DiskCatalog>, IndexedDbError> {
        let catalog = self
            .runtime
            .blocking(move || {
                let catalog = Arc::new(DiskCatalog::open(root)?);
                if !fresh {
                    catalog.cleanup_trash();
                }
                Ok::<_, IndexedDbError>(catalog)
            })
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))??;
        if self.registry.lock().closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        Ok(catalog)
    }

    // Publish headers and hand the single-name probe to its database FIFO
    // under the same gate. A concurrent clear waits for both steps.
    async fn discover<T: Send + 'static>(
        &self,
        owner: Vec<u8>,
        name: Option<crate::IndexedDbName>,
        finish: impl FnOnce(&mut Registry, Option<Connection>) -> T + Send + 'static,
    ) -> Result<T, IndexedDbError> {
        self.recover_catalog().await?;
        let Some(catalog) = self.ready_catalog()? else {
            return Ok(finish(&mut self.registry.lock(), None));
        };
        let gate = {
            let mut registry = self.registry.lock();
            registry.check_access(&owner)?;
            let index = registry.discovered.entry(owner.clone()).or_default();
            if self.initially_empty() {
                index.complete = true;
            }
            if registry.covers(&owner, name.as_ref()) {
                return Ok(finish(&mut registry, None));
            }
            registry.discovered[&owner].gate.clone()
        };
        let turn = gate.clone().lock_owned().await;
        let skip = {
            let mut registry = self.registry.lock();
            registry.check_access(&owner)?;
            let index = registry
                .discovered
                .get(&owner)
                .filter(|index| Arc::ptr_eq(&gate, &index.gate))
                .ok_or_else(|| {
                    IndexedDbError::InvalidState("IndexedDB discovery was superseded".into())
                })?;
            if registry.covers(&owner, name.as_ref()) {
                return Ok(finish(&mut registry, None));
            }
            if name.is_none() {
                index
                    .cold
                    .keys()
                    .cloned()
                    .chain(
                        registry
                            .owner_clients(&owner)
                            .map(|c| c.identity.name.clone()),
                    )
                    .collect()
            } else {
                Vec::new()
            }
        };
        let registry = self.registry.clone();
        let options = self.config.connection;
        self.runtime
            .blocking(move || {
                let _turn = turn;
                let skip: BTreeSet<_> = skip
                    .iter()
                    .map(|name| catalog.name_path(&owner, name))
                    .collect();
                let mut found = BTreeMap::new();
                let mut opened = None;
                for dir in catalog.owners(Some(&owner))? {
                    for path in DiskCatalog::names(&dir, name.as_ref())? {
                        if skip.contains(&path) {
                            continue;
                        }
                        if let Some(probe) = inspect_header(&path, options, &catalog, true)? {
                            found.insert(
                                probe.identity.name,
                                Header {
                                    generation: probe.identity.generation,
                                    version: probe.version,
                                },
                            );
                            if name.is_some() {
                                opened = probe.connection;
                            }
                        } else if let Some(usage) = registry.lock().usage.get(&owner) {
                            usage
                                .lock()
                                .set(path.file_stem().unwrap().to_str().unwrap(), 0);
                        }
                    }
                }
                #[cfg(test)]
                catalog.boundary(Boundary::Discovered)?;
                let mut registry = registry.lock();
                registry.check_access(&owner)?;
                let index = registry
                    .discovered
                    .get_mut(&owner)
                    .expect("fenced discovery");
                if index.cold.is_empty() {
                    index.cold = found;
                } else {
                    index.cold.extend(found);
                }
                index.complete = name.is_none();
                Ok(finish(&mut registry, opened))
            })
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    fn ensure_discovered(
        &self,
        owner: &[u8],
        name: Option<&crate::IndexedDbName>,
    ) -> Result<(), IndexedDbError> {
        if self.catalog.is_none() || self.registry.lock().covers(owner, name) {
            return Ok(());
        }
        let client = self.clone();
        let owner = owner.to_vec();
        let name = name.cloned();
        self.runtime
            .wait(async move { client.discover(owner, name, |_, _| ()).await })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    /// Resolve a logical name without requiring callers to choose a file or a
    /// generation. The callback is native-only and runs on the database worker.
    pub fn resolve(
        &self,
        owner_key: Vec<u8>,
        name: String,
        completion: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<DatabaseClient, DispatchError> {
        self.resolve_named(owner_key, name.into(), completion)
    }

    pub fn resolve_named(
        &self,
        owner_key: Vec<u8>,
        name: crate::IndexedDbName,
        completion: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<DatabaseClient, DispatchError> {
        {
            let mut registry = self.registry.lock();
            if registry.closed {
                return Err(DispatchError::Closed);
            }
            if self.catalog.is_none() || registry.covers(&owner_key, Some(&name)) {
                return self
                    .resolve_registered(&mut registry, (owner_key, name), true, None, completion)?
                    .ok_or(DispatchError::Closed);
            }
        }
        let client = self.clone();
        self.runtime
            .wait(async move {
                client
                    .resolve_request(owner_key, name, true, None, completion)
                    .await
            })??
            .ok_or(DispatchError::Closed)
    }

    /// The factory only submits the current FIFO head. A deleted or cancelled
    /// request must never create a new generation once discovery finishes.
    pub fn request_database(
        &self,
        owner: Vec<u8>,
        name: crate::IndexedDbName,
        create: bool,
        request: crate::ConnectionRequestHandle,
        finish: impl FnOnce(Result<Option<DatabaseClient>, IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        let service = self.clone();
        self.runtime.spawn(async move {
            let (send, receive) = tokio::sync::oneshot::channel();
            let result = service
                .resolve_request(owner, name, create, Some(request), move |reply| {
                    let _ = send.send(reply.result);
                })
                .await;
            let result = match result {
                Ok(Some(client)) => match receive.await {
                    Ok(result) => result.map(|_| Some(client)),
                    Err(error) => Err(IndexedDbError::Io(error.to_string())),
                },
                Ok(None) => Ok(None),
                Err(error) => Err(dispatch_error(error)),
            };
            finish(result);
        })?;
        Ok(())
    }

    async fn resolve_request(
        &self,
        owner: Vec<u8>,
        name: crate::IndexedDbName,
        create: bool,
        request: Option<crate::ConnectionRequestHandle>,
        completion: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<Option<DatabaseClient>, DispatchError> {
        let service = self.clone();
        self.discover(
            owner.clone(),
            Some(name.clone()),
            move |registry, connection| {
                if request.is_some_and(|request| !request.is_head()) {
                    return Err(DispatchError::Closed);
                }
                service.resolve_registered(registry, (owner, name), create, connection, completion)
            },
        )
        .await
        .map_err(DispatchError::Storage)?
    }

    fn resolve_registered(
        &self,
        registry: &mut Registry,
        key: (Vec<u8>, crate::IndexedDbName),
        create: bool,
        connection: Option<Connection>,
        completion: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<Option<DatabaseClient>, DispatchError> {
        let catalog = self.ready_catalog().map_err(DispatchError::Storage)?;
        if key.0.is_empty() {
            return Err(DispatchError::Storage(IndexedDbError::Data(
                "empty IndexedDB owner identity".into(),
            )));
        }
        if registry.closed {
            return Err(DispatchError::Closed);
        }
        registry
            .check_owner(&key.0)
            .map_err(DispatchError::Storage)?;
        registry.reap_closed();
        let generation = if let Some(client) = registry.entries.get(&key) {
            if let Some(error) = client.state.failure.lock().clone() {
                return Err(DispatchError::Storage(error));
            }
            let deleted = client.state.deleted.load(Ordering::Acquire);
            if client.state.deleting.load(Ordering::Acquire) && !deleted {
                return Err(DispatchError::Closed);
            }
            if !client.is_closed() {
                client.submit_metadata(completion)?;
                return Ok(Some(client.clone()));
            }
            if deleted && !create {
                return Ok(None);
            }
            Some(
                client
                    .state
                    .replacement
                    .lock()
                    .unwrap_or(client.identity.generation),
            )
        } else if let Some(header) = registry.header(&key.0, &key.1) {
            if header.version == 0 && !create {
                return Ok(None);
            }
            Some(header.generation)
        } else {
            None
        };
        let (generation, mode) = match generation {
            Some(id) => (id, OpenMode::Existing),
            None if !create => return Ok(None),
            None => {
                let mut id = [0; 16];
                moli_crypto::fill_secure_random(&mut id).map_err(|error| {
                    DispatchError::Storage(IndexedDbError::Io(error.to_string()))
                })?;
                (id, OpenMode::Create)
            }
        };
        let location = match &catalog {
            Some(catalog) => Location::Disk {
                path: catalog.name_path(&key.0, &key.1),
                mode,
            },
            #[cfg(any(test, feature = "test-support"))]
            None => Location::Memory,
            #[cfg(not(any(test, feature = "test-support")))]
            None => unreachable!("a disk service recovers its catalog before publication"),
        };
        self.register_client(
            registry,
            key,
            Registration {
                generation,
                location,
                catalog,
                connection,
            },
            completion,
        )
        .map(Some)
    }

    pub fn databases(&self, owner_key: &[u8]) -> Result<CatalogSnapshot, IndexedDbError> {
        self.ensure_discovered(owner_key, None)?;
        self.discovered_databases(owner_key)
    }

    fn discovered_databases(&self, owner_key: &[u8]) -> Result<CatalogSnapshot, IndexedDbError> {
        let registry = self.registry.lock();
        registry.check_access(owner_key)?;
        let mut databases = Vec::new();
        if self.catalog.is_some() {
            databases.extend(
                registry
                    .complete_index(owner_key)?
                    .cold
                    .iter()
                    .filter(|(_, header)| header.version != 0)
                    .map(|(name, header)| DatabaseSummary {
                        name: name.clone(),
                        version: header.version,
                    }),
            );
        }
        for client in registry.owner_clients(owner_key) {
            if let Some(version) = client.catalog_version()? {
                databases.push(DatabaseSummary {
                    name: client.identity.name.clone(),
                    version,
                });
            }
        }
        drop(registry);
        databases.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(databases)
    }

    pub fn database_version(
        &self,
        owner_key: &[u8],
        name: &str,
    ) -> Result<Option<u64>, IndexedDbError> {
        self.database_version_named(owner_key, &name.into())
    }

    pub fn database_version_named(
        &self,
        owner_key: &[u8],
        name: &crate::IndexedDbName,
    ) -> Result<Option<u64>, IndexedDbError> {
        self.ensure_discovered(owner_key, Some(name))?;
        let registry = self.registry.lock();
        registry.check_access(owner_key)?;
        let client = registry.entries.get(&(owner_key.to_vec(), name.clone()));
        let Some(client) = client else {
            return Ok(registry
                .header(owner_key, name)
                .map(|h| h.version)
                .filter(|v| *v != 0));
        };
        client.catalog_version()
    }
}

impl DatabaseClient {
    fn catalog_version(&self) -> Result<Option<u64>, IndexedDbError> {
        if self.state.deleted.load(Ordering::Acquire) {
            return Ok(None);
        }
        if let Some(error) = self.state.failure.lock().clone() {
            return Err(error);
        }
        if self.is_closed()
            && self.catalog.is_none()
            && !self.state.deleting.load(Ordering::Acquire)
        {
            return Ok(None);
        }
        match self.committed() {
            Some(data) => Ok((data.version != 0).then_some(data.version)),
            None => Ok(self.state.discovered.filter(|v| *v != 0)),
        }
    }
}

pub(super) fn dispatch_error(error: DispatchError) -> IndexedDbError {
    match error {
        DispatchError::Storage(error) => error,
        error => IndexedDbError::Resource(error.to_string()),
    }
}

pub(super) struct Header {
    generation: [u8; 16],
    version: u64,
}

pub(super) struct Probe {
    pub(super) identity: DatabaseIdentity,
    version: u64,
    connection: Option<Connection>,
}

impl DiskCatalog {
    pub(super) fn read_owner(
        &self,
        dir: &Path,
        options: ConnectionOptions,
    ) -> Result<Option<Vec<u8>>, IndexedDbError> {
        for path in Self::names(dir, None)? {
            if let Some(probe) = inspect_header(&path, options, self, false)? {
                return Ok(Some(probe.identity.owner_key));
            }
        }
        Ok(None)
    }
}

pub(super) fn inspect_header(
    path: &Path,
    options: ConnectionOptions,
    catalog: &DiskCatalog,
    discard_invalid: bool,
) -> Result<Option<Probe>, IndexedDbError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(io_error("inspect generation", path, error)),
        Ok(meta) if !meta.is_file() => {
            return Err(corruption("IndexedDB database is not a regular file"));
        }
        _ => {}
    }
    // A surviving Blob can hold the exclusive connection after a web owner
    // closes. Version zero is reusable while that file is still pinned.
    if let Some(probe) = ConnectionOwner::inspect(path, |db| Probe {
        identity: db.identity().clone(),
        version: db.committed().version,
        connection: None,
    }) {
        catalog.verify(&probe.identity, path)?;
        return Ok(Some(probe));
    }
    let probe = || {
        let connection = moli_sqlite::open_disk(path, OpenMode::Existing, options).map_err(
            |error| match error {
                moli_sqlite::ConnectionError::Sqlite(error) => IndexedDbError::from(error),
                other => IndexedDbError::Io(other.to_string()),
            },
        )?;
        // Current and retired IDB generations use database_info for
        // identity and have never claimed a SQLite application id.
        let application: i32 =
            connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if application != 0 {
            return Err(IndexedDbError::InvalidState(
                "unknown IndexedDB application id".into(),
            ));
        }
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0
            && !connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(None);
        }
        if !(1..=SCHEMA_VERSION).contains(&version) {
            return Err(IndexedDbError::InvalidState(
                "unsupported IndexedDB SQL schema version".into(),
            ));
        }
        // Match the owning backend in the header query. An unknown identity
        // is left untouched. A missing metadata row on our own database
        // yields NULL fields and is handled as corruption below.
        let mut statement = connection.prepare(
            "SELECT i.owner_key, m.name, m.generation, m.state, m.version
             FROM database_info i LEFT JOIN database_metadata m ON m.singleton=i.singleton
             WHERE i.singleton=1 AND i.backend='indexeddb' AND i.identity_format=1",
        )?;
        let mut rows = statement.query([])?;
        let row = rows.next()?.ok_or_else(|| {
            IndexedDbError::InvalidState("unknown IndexedDB identity format".into())
        })?;
        if version < SCHEMA_VERSION {
            return Ok(None);
        }
        let owner = row
            .get_ref(0)?
            .as_blob()
            .map_err(|_| corruption("invalid IndexedDB owner"))?;
        let name = names::read_name(row, 1)?;
        let generation: [u8; 16] = row
            .get_ref(2)?
            .as_blob()
            .map_err(|_| corruption("invalid IndexedDB generation"))?
            .try_into()
            .map_err(|_| corruption("invalid IndexedDB generation length"))?;
        let identity = DatabaseIdentity {
            owner_key: owner.to_vec(),
            name,
            generation,
        };
        let state = row
            .get_ref(3)?
            .as_str()
            .map_err(|_| corruption("invalid IndexedDB state"))?;
        let version: i64 = row.get(4)?;
        catalog.verify(&identity, path)?;
        if state == "creating" && version == 0 {
            return Ok(None);
        }
        if state != "live" || version <= 0 {
            return Err(corruption("invalid IndexedDB database metadata"));
        }
        drop(rows);
        drop(statement);
        Ok(Some(Probe {
            identity,
            connection: Some(connection),
            version: version as u64,
        }))
    };
    match probe() {
        Ok(None) | Err(IndexedDbError::Corruption(_)) if discard_invalid => {
            catalog.retire(path)?;
            Ok(None)
        }
        result => result,
    }
}
