//! The logical namespace uses the service's existing registration map. There
//! is no separately updated catalog database and no legacy JSON discovery.

use super::*;
mod layout;
#[cfg(test)]
pub(super) use layout::Boundary;
pub(super) use layout::DiskCatalog;
use layout::io_error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseSummary {
    pub name: crate::IndexedDbName,
    pub version: u64,
    pub usage: u64,
}

pub type CatalogSnapshot = Vec<DatabaseSummary>;

// Serializes discovery for one owner only. Once a client takes a header,
// the registry is authoritative for subsequent updates and deletion.
#[derive(Default)]
pub(super) struct OwnerIndex {
    pub(super) gate: Arc<tokio::sync::Mutex<()>>,
    complete: bool,
    known: BTreeMap<crate::IndexedDbName, Option<Header>>,
}
impl OwnerIndex {
    fn covers(&self, name: Option<&crate::IndexedDbName>) -> bool {
        self.complete || name.is_some_and(|name| self.known.contains_key(name))
    }
}

pub(super) struct CatalogRecovery {
    root: PathBuf,
    fresh: bool,
    ready: tokio::sync::OnceCell<Arc<DiskCatalog>>,
}

impl Registry {
    fn header(&self, owner: &[u8], name: &crate::IndexedDbName) -> Option<&Header> {
        self.discovered.get(owner)?.known.get(name)?.as_ref()
    }

    pub(super) fn discovered_values(
        &self,
        key: &(Vec<u8>, crate::IndexedDbName),
        generation: [u8; 16],
    ) -> Option<CatalogValues> {
        if let Some(header) = self.header(&key.0, &key.1) {
            return (header.identity.generation == generation).then_some(header.values);
        }
        // A close after a busy open can replace a client before the first
        // full metadata publication. Never transfer across generations.
        self.entries
            .get(key)
            .filter(|previous| previous.identity.generation == generation)
            .and_then(|previous| previous.state.discovered)
    }

    fn check_access(&self, owner: &[u8]) -> Result<(), IndexedDbError> {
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
                || (client.catalog.is_some() && !client.state.deleted.load(Ordering::Acquire))
        });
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

    pub fn discovered(&self, owner: &[u8], name: Option<&crate::IndexedDbName>) -> bool {
        self.catalog.is_none()
            || self
                .registry
                .lock()
                .discovered
                .get(owner)
                .is_some_and(|index| index.covers(name))
    }

    pub fn request_discovery(
        &self,
        owner: Vec<u8>,
        name: Option<crate::IndexedDbName>,
        finish: impl FnOnce(Result<(), IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        if self.discovered(&owner, name.as_ref()) {
            finish(Ok(()));
        } else {
            let client = self.clone();
            self.runtime.spawn(async move {
                finish(client.discover(owner, name).await);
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

    async fn discover(
        &self,
        owner: Vec<u8>,
        name: Option<crate::IndexedDbName>,
    ) -> Result<(), IndexedDbError> {
        self.recover_catalog().await?;
        let Some(catalog) = self.ready_catalog()? else {
            return Ok(());
        };
        let gate = {
            let mut registry = self.registry.lock();
            registry.check_access(&owner)?;
            registry
                .discovered
                .entry(owner.clone())
                .or_default()
                .gate
                .clone()
        };
        let _turn = gate.lock().await;
        let index = || {
            let registry = self.registry.lock();
            registry.check_access(&owner)?;
            let index = registry
                .discovered
                .get(&owner)
                .filter(|index| Arc::ptr_eq(&gate, &index.gate))
                .ok_or_else(|| {
                    IndexedDbError::InvalidState("IndexedDB discovery was superseded".into())
                })?;
            if index.covers(name.as_ref()) {
                return Ok(None);
            }
            let mut skip = BTreeSet::new();
            if name.is_none() {
                skip.extend(
                    index
                        .known
                        .keys()
                        .map(|name| catalog.name_path(&owner, name)),
                );
            }
            Ok::<_, IndexedDbError>(Some(skip))
        };
        let Some(skip) = index()? else { return Ok(()) };
        let headers = if self.catalog.as_ref().is_some_and(|c| c.fresh) {
            BTreeMap::new()
        } else {
            let owner = owner.clone();
            let name = name.clone();
            let options = self.config.connection;
            self.runtime
                .blocking(move || {
                    let mut headers = BTreeMap::<_, Option<Header>>::new();
                    catalog.visit(Some(&owner), name.as_ref(), &skip, |path| {
                        if let Some(header) = inspect_header(path, options, &catalog, true)? {
                            match headers.entry(header.identity.name.clone()) {
                                std::collections::btree_map::Entry::Vacant(slot) => {
                                    slot.insert(Some(header));
                                }
                                std::collections::btree_map::Entry::Occupied(mut slot) => {
                                    if let Some(first) = slot.get_mut().take() {
                                        catalog.retire(&first.path)?;
                                    }
                                    catalog.retire(&header.path)?;
                                }
                            }
                        }
                        Ok(())
                    })?;
                    #[cfg(test)]
                    catalog.boundary(Boundary::Discovered)?;
                    Ok::<_, IndexedDbError>(headers)
                })
                .await
                .map_err(|error| IndexedDbError::Io(error.to_string()))??
        };
        let mut registry = self.registry.lock();
        registry.check_access(&owner)?;
        let index = registry
            .discovered
            .get_mut(&owner)
            .filter(|index| Arc::ptr_eq(&gate, &index.gate))
            .ok_or_else(|| {
                IndexedDbError::InvalidState("IndexedDB discovery was superseded".into())
            })?;
        index.known.extend(headers);
        if let Some(name) = name {
            index.known.entry(name).or_default();
        } else {
            index.complete = true;
        }
        Ok(())
    }

    fn ensure_discovered(
        &self,
        owner: &[u8],
        name: Option<&crate::IndexedDbName>,
    ) -> Result<(), IndexedDbError> {
        if self.discovered(owner, name) {
            return Ok(());
        }
        let client = self.clone();
        let owner = owner.to_vec();
        let name = name.cloned();
        self.runtime
            .wait(async move { client.discover(owner, name).await })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    /// Check for an existing active or cold generation at the head of the factory FIFO.
    pub fn has_generation(
        &self,
        owner: &[u8],
        name: &crate::IndexedDbName,
    ) -> Result<bool, IndexedDbError> {
        let registry = self.registry.lock();
        registry.check_access(owner)?;
        Ok(registry.header(owner, name).is_some()
            || registry
                .entries
                .get(&(owner.to_vec(), name.clone()))
                .is_some_and(|client| !client.state.deleted.load(Ordering::Acquire)))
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
        self.ensure_discovered(&owner_key, Some(&name))
            .map_err(DispatchError::Storage)?;
        self.resolve_discovered(owner_key, name, completion)
    }

    pub fn resolve_discovered(
        &self,
        owner_key: Vec<u8>,
        name: crate::IndexedDbName,
        completion: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<DatabaseClient, DispatchError> {
        let catalog = self.ready_catalog().map_err(DispatchError::Storage)?;
        if owner_key.is_empty() {
            return Err(DispatchError::Storage(IndexedDbError::Data(
                "empty IndexedDB owner identity".into(),
            )));
        }
        let mut registry = self.registry.lock();
        if registry.closed {
            return Err(DispatchError::Closed);
        }
        if self.catalog.is_some()
            && !registry
                .discovered
                .get(&owner_key)
                .is_some_and(|index| index.covers(Some(&name)))
        {
            return Err(DispatchError::Closed);
        }
        registry.reap_closed();
        let key = (owner_key, name);
        registry
            .check_owner(&key.0)
            .map_err(DispatchError::Storage)?;
        if let Some(client) = registry.entries.get(&key) {
            if let Some(error) = client.state.failure.lock().clone() {
                return Err(DispatchError::Storage(error));
            }
            if client.state.deleting.load(Ordering::Acquire) {
                return Err(DispatchError::Closed);
            }
            if !client.is_closed() {
                let client = client.clone();
                client.submit_metadata(completion)?;
                return Ok(client);
            }
            // Closing a disk owner is not deletion. Reopen the known file;
            // never manufacture a replacement for a missing generation.
            let generation = client.identity.generation;
            let location = Location::Disk {
                path: client
                    .location
                    .disk_path()
                    .expect("closed memory registrations were reaped")
                    .to_owned(),
                mode: OpenMode::Existing,
            };
            return self.register_client(
                &mut registry,
                key,
                generation,
                location,
                catalog,
                completion,
            );
        }
        if let Some(header) = registry.header(&key.0, &key.1) {
            let generation = header.identity.generation;
            let location = Location::Disk {
                path: header.path.clone(),
                mode: OpenMode::Existing,
            };
            let client = self.register_client(
                &mut registry,
                key.clone(),
                generation,
                location,
                catalog,
                completion,
            )?;
            registry
                .discovered
                .get_mut(&key.0)
                .expect("existing owner")
                .known
                .insert(key.1, None);
            return Ok(client);
        }
        let mut generation = [0; 16];
        moli_crypto::fill_secure_random(&mut generation)
            .map_err(|error| DispatchError::Storage(IndexedDbError::Io(error.to_string())))?;
        let location = match &catalog {
            Some(catalog) => Location::Disk {
                path: catalog.path(&key.0, &key.1, generation),
                mode: OpenMode::Create,
            },
            #[cfg(any(test, feature = "test-support"))]
            None => Location::Memory,
            #[cfg(not(any(test, feature = "test-support")))]
            None => unreachable!("a disk service recovers its catalog before publication"),
        };
        self.register_client(
            &mut registry,
            key,
            generation,
            location,
            catalog,
            completion,
        )
    }

    pub fn databases(&self, owner_key: &[u8]) -> Result<CatalogSnapshot, IndexedDbError> {
        self.ensure_discovered(owner_key, None)?;
        self.discovered_databases(owner_key)
    }

    pub fn discovered_databases(
        &self,
        owner_key: &[u8],
    ) -> Result<CatalogSnapshot, IndexedDbError> {
        let registry = self.registry.lock();
        registry.check_access(owner_key)?;
        let mut databases = Vec::new();
        if self.catalog.is_some() {
            let index = registry
                .discovered
                .get(owner_key)
                .filter(|index| index.complete)
                .ok_or_else(|| {
                    IndexedDbError::InvalidState("IndexedDB catalog was cleared".into())
                })?;
            databases.extend(
                index
                    .known
                    .values()
                    .flatten()
                    .map(|header| DatabaseSummary {
                        name: header.identity.name.clone(),
                        version: header.values.version,
                        usage: header.values.usage,
                    }),
            );
        }
        for client in registry.owner_clients(owner_key) {
            if let Some(metadata) = client.catalog_values()? {
                databases.push(DatabaseSummary {
                    name: client.identity.name.clone(),
                    version: metadata.version,
                    usage: metadata.usage,
                });
            }
        }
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
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        registry.check_owner(owner_key)?;
        let client = registry.entries.get(&(owner_key.to_vec(), name.clone()));
        let Some(client) = client else {
            return Ok(registry.header(owner_key, name).map(|h| h.values.version));
        };
        Ok(client.catalog_values()?.map(|metadata| metadata.version))
    }

    /// Recover off the caller's thread, then sample the committed in-memory view.
    pub async fn owner_usage_bytes_async(&self, owner_key: &[u8]) -> Result<u64, IndexedDbError> {
        // A protocol query can be dropped mid-scan. Let the partition own
        // recovery through publication so cancellation cannot restart it.
        if !self.discovered(owner_key, None) {
            let (send, ready) = tokio::sync::oneshot::channel();
            self.request_discovery(owner_key.to_vec(), None, move |result| {
                let _ = send.send(result);
            })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?;
            ready
                .await
                .map_err(|error| IndexedDbError::Io(error.to_string()))??;
            self.ready_catalog()?;
        }
        self.discovered_usage(owner_key)
    }

    /// The shared committed view used by bucket quota coordination. Creating
    /// and durably deleted generations contribute no usage; storage failures
    /// remain errors rather than looking like an empty owner.
    pub fn owner_usage_bytes(&self, owner_key: &[u8]) -> Result<u64, IndexedDbError> {
        self.ensure_discovered(owner_key, None)?;
        self.discovered_usage(owner_key)
    }

    fn discovered_usage(&self, owner_key: &[u8]) -> Result<u64, IndexedDbError> {
        let registry = self.registry.lock();
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        registry.check_owner(owner_key)?;
        let mut usage = 0_u64;
        if self.catalog.is_some() {
            let index = registry
                .discovered
                .get(owner_key)
                .filter(|index| index.complete)
                .ok_or_else(|| {
                    IndexedDbError::InvalidState("IndexedDB catalog was cleared".into())
                })?;
            for header in index.known.values().flatten() {
                usage = usage
                    .checked_add(header.values.usage)
                    .ok_or_else(|| corruption("IndexedDB aggregate usage overflow"))?;
            }
        }
        for client in registry.owner_clients(owner_key) {
            if let Some(metadata) = client.catalog_values()? {
                usage = usage
                    .checked_add(metadata.usage)
                    .ok_or_else(|| corruption("IndexedDB aggregate usage overflow"))?;
            }
        }
        Ok(usage)
    }
}

impl DatabaseClient {
    fn catalog_values(&self) -> Result<Option<CatalogValues>, IndexedDbError> {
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
            Some(data) => Ok((data.version != 0).then_some(CatalogValues {
                version: data.version,
                usage: data.usage,
            })),
            None => Ok(self.state.discovered),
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
    pub(super) identity: DatabaseIdentity,
    path: PathBuf,
    values: CatalogValues,
}

#[derive(Clone, Copy)]
pub(super) struct CatalogValues {
    version: u64,
    usage: u64,
}

pub(super) fn inspect_header(
    path: PathBuf,
    options: ConnectionOptions,
    catalog: &DiskCatalog,
    discard_invalid: bool,
) -> Result<Option<Header>, IndexedDbError> {
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if discard_invalid {
                catalog.retire(&path)?;
            }
            return Ok(None);
        }
        Err(error) => return Err(io_error("inspect generation", &path, error)),
        Ok(meta) if !meta.is_file() => {
            return Err(corruption("IndexedDB database is not a regular file"));
        }
        _ => {}
    }
    let probe = || {
        let connection = moli_sqlite::open_disk(&path, OpenMode::Existing, options).map_err(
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
        let recognized: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM database_info
              WHERE singleton=1 AND backend='indexeddb' AND identity_format=1)",
            [],
            |r| r.get(0),
        )?;
        if !recognized {
            return Err(IndexedDbError::InvalidState(
                "unknown IndexedDB identity format".into(),
            ));
        }
        if version < SCHEMA_VERSION {
            return Ok(None);
        }
        let mut statement = connection.prepare(
            "SELECT i.owner_key, m.name, m.generation, m.state, m.version, m.usage
             FROM database_info i JOIN database_metadata m ON m.singleton=i.singleton
             WHERE i.singleton=1",
        )?;
        let mut rows = statement.query([])?;
        let row = rows
            .next()?
            .ok_or_else(|| corruption("missing IndexedDB identity"))?;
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
        let usage: i64 = row.get(5)?;
        catalog.verify(&identity, &path)?;
        if state == "creating" && version == 0 {
            return Ok(None);
        }
        if state != "live" || version <= 0 || usage < 0 {
            return Err(corruption("invalid IndexedDB database metadata"));
        }
        Ok(Some(Header {
            identity,
            path: path.clone(),
            values: CatalogValues {
                version: version as u64,
                usage: usage as u64,
            },
        }))
    };
    match probe() {
        Ok(None) | Err(IndexedDbError::Corruption(_)) if discard_invalid => {
            catalog.retire(&path)?;
            Ok(None)
        }
        result => result,
    }
}
