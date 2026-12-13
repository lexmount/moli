//! The logical namespace uses the service's existing registration map. There
//! is no separately updated catalog database and no legacy JSON discovery.

use super::*;
mod layout;
#[cfg(test)]
pub(super) use layout::Boundary;
pub(super) use layout::DiskCatalog;
use layout::io_error;

pub type CatalogSnapshot = Vec<Arc<DatabaseMetadata>>;

pub(super) struct CatalogRecovery {
    root: PathBuf,
    fresh: bool,
    ready: tokio::sync::OnceCell<Arc<DiskCatalog>>,
}

impl Registry {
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

    /// Wake the existing accepting-owner task after the shared catalog result
    /// has been published, including when recovery reports corruption.
    pub fn request_catalog_recovery(
        &self,
        wake: impl FnOnce(Result<(), IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        if self.catalog_recovered() {
            wake(Ok(()));
        } else {
            let client = self.clone();
            self.runtime.spawn(async move {
                wake(client.recover_catalog().await);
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
        let options = self.config.connection;
        let (catalog, headers) = self
            .runtime
            .blocking(move || {
                let catalog = Arc::new(DiskCatalog::open(root)?);
                let mut headers = BTreeMap::<_, Option<Header>>::new();
                if !fresh {
                    catalog.visit(|path| {
                        if let Some(header) = inspect_header(path, options, &catalog)? {
                            let key = (
                                header.identity.owner_key.clone(),
                                header.identity.name.clone(),
                            );
                            let slot = headers.entry(key);
                            match slot {
                                std::collections::btree_map::Entry::Vacant(slot) => {
                                    slot.insert(Some(header));
                                }
                                std::collections::btree_map::Entry::Occupied(mut slot) => {
                                    if let Some(old) = slot.get_mut().take() {
                                        catalog.retire(&old.path)?;
                                    }
                                    catalog.retire(&header.path)?;
                                }
                            }
                        }
                        Ok(())
                    })?;
                    catalog.cleanup_trash();
                }
                Ok::<_, IndexedDbError>((catalog, headers.into_values().flatten()))
            })
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))??;
        let mut current = self.registry.lock();
        if current.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        // Build detached clients. A failed initialization must not reserve
        // identities or publish a partial snapshot to the next attempt.
        let mut registry = Registry {
            next_id: current.next_id,
            candidates: current.candidates.clone(),
            ..Registry::default()
        };
        for Header {
            identity,
            path,
            metadata,
            schema_ids,
        } in headers
        {
            let key = (identity.owner_key, identity.name);
            if registry.entries.contains_key(&key) {
                return Err(corruption("multiple generations for one IndexedDB name"));
            }
            self.register_client(
                &mut registry,
                key,
                identity.generation,
                Location::Disk {
                    path,
                    mode: OpenMode::Existing,
                },
                Some(catalog.clone()),
                Some((metadata, schema_ids)),
                |_| {},
            )
            .map_err(dispatch_error)?;
        }
        current.entries = registry.entries;
        current.paths = registry.paths;
        current.next_id = registry.next_id;
        Ok(catalog)
    }
}

impl ServiceClient {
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
        self.ensure_catalog().map_err(DispatchError::Storage)?;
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
                None,
                completion,
            );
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
            None,
            completion,
        )
    }

    /// Only committed, live databases are visible. Shared snapshots avoid
    /// copying names or definitions. After recovery this reads only memory.
    pub fn databases(&self, owner_key: &[u8]) -> Result<CatalogSnapshot, IndexedDbError> {
        self.ensure_catalog()?;
        let registry = self.registry.lock();
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        registry.check_owner(owner_key)?;
        let mut databases = Vec::new();
        for client in registry.owner_clients(owner_key) {
            let Some(metadata) = client.catalog_metadata()? else {
                continue;
            };
            databases.push(metadata);
        }
        databases.sort_unstable_by(|left, right| left.name.cmp(&right.name));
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
        self.ensure_catalog()?;
        let registry = self.registry.lock();
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        registry.check_owner(owner_key)?;
        let client = registry.entries.get(&(owner_key.to_vec(), name.clone()));
        let Some(client) = client else {
            return Ok(None);
        };
        Ok(client.catalog_metadata()?.map(|metadata| metadata.version))
    }

    /// Recover off the caller's thread, then sample the committed in-memory view.
    pub async fn owner_usage_bytes_async(&self, owner_key: &[u8]) -> Result<u64, IndexedDbError> {
        // A protocol query can be dropped mid-scan. Let the partition own
        // recovery through publication so cancellation cannot restart it.
        if !self.catalog_recovered() {
            let (send, ready) = tokio::sync::oneshot::channel();
            self.request_catalog_recovery(move |result| {
                let _ = send.send(result);
            })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?;
            ready
                .await
                .map_err(|error| IndexedDbError::Io(error.to_string()))??;
            self.ready_catalog()?;
        }
        self.owner_usage_bytes(owner_key)
    }

    /// The shared committed view used by bucket quota coordination. Creating
    /// and durably deleted generations contribute no usage; storage failures
    /// remain errors rather than looking like an empty owner.
    pub fn owner_usage_bytes(&self, owner_key: &[u8]) -> Result<u64, IndexedDbError> {
        self.ensure_catalog()?;
        let registry = self.registry.lock();
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        registry.check_owner(owner_key)?;
        let mut usage = 0_u64;
        for client in registry.owner_clients(owner_key) {
            if let Some(metadata) = client.catalog_metadata()? {
                usage = usage
                    .checked_add(metadata.usage)
                    .ok_or_else(|| corruption("IndexedDB aggregate usage overflow"))?;
            }
        }
        Ok(usage)
    }
}

impl DatabaseClient {
    fn catalog_metadata(&self) -> Result<Option<Arc<DatabaseMetadata>>, IndexedDbError> {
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
        Ok(self.committed().filter(|metadata| metadata.version != 0))
    }
}

pub(super) fn dispatch_error(error: DispatchError) -> IndexedDbError {
    match error {
        DispatchError::Storage(error) => error,
        error => IndexedDbError::Resource(error.to_string()),
    }
}

struct Header {
    identity: DatabaseIdentity,
    path: PathBuf,
    metadata: Arc<DatabaseMetadata>,
    schema_ids: Arc<SchemaIds>,
}

fn inspect_header(
    path: PathBuf,
    options: ConnectionOptions,
    catalog: &DiskCatalog,
) -> Result<Option<Header>, IndexedDbError> {
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            catalog.retire(&path)?;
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
        let mut statement = connection.prepare("SELECT i.owner_key, m.name, m.generation FROM database_info i JOIN database_metadata m ON m.singleton=i.singleton WHERE i.singleton=1 AND i.backend='indexeddb' AND i.identity_format=1")?;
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
        drop(rows);
        drop(statement);
        catalog.verify(&identity, &path)?;
        // Validate and detach the committed snapshot while this temporary probe is
        // open. Recovered owners start with no physical connection, even when the
        // entire profile is inspected before the first maintenance round.
        let database =
            Database::open_shared(connection, Arc::new(identity.clone()), Arc::default())?;
        let metadata = database.committed().clone();
        let schema_ids = database.schema_ids.clone();
        database.close()?;
        if metadata.version == 0 {
            return Ok(None);
        }
        Ok(Some(Header {
            identity,
            path: path.clone(),
            metadata,
            schema_ids,
        }))
    };
    match probe() {
        Ok(None) | Err(IndexedDbError::Corruption(_)) => {
            catalog.retire(&path)?;
            Ok(None)
        }
        result => result,
    }
}
