//! One estimate per owner. The first sample only stats main files and WALs.
//! Opening or committing replaces that file estimate with SQLite's used pages.

use super::*;

#[derive(Default)]
pub(super) struct OwnerUsage {
    sampled: bool,
    sizes: BTreeMap<String, u64>,
    total: u128,
}

impl OwnerUsage {
    pub(super) fn set(&mut self, name: &str, bytes: u64) {
        // Remember deletions until the first scan finishes. An in-progress
        // directory read can still contain the previous incarnation.
        let previous = if bytes == 0 && self.sampled {
            self.sizes.remove(name)
        } else if let Some(size) = self.sizes.get_mut(name) {
            Some(std::mem::replace(size, bytes))
        } else {
            self.sizes.insert(name.to_owned(), bytes)
        };
        self.total = self.total - u128::from(previous.unwrap_or(0)) + u128::from(bytes);
    }

    fn bytes(&self) -> Result<u64, IndexedDbError> {
        u64::try_from(self.total).map_err(|_| corruption("IndexedDB usage overflow"))
    }
}

#[derive(Clone)]
pub(in crate::sqlite) struct Charge {
    owner: Arc<Mutex<OwnerUsage>>,
    name: String,
}

impl Charge {
    pub(super) fn new(
        registry: &mut Registry,
        key: &(Vec<u8>, crate::IndexedDbName),
        fresh: bool,
    ) -> Self {
        Self {
            owner: registry
                .usage
                .entry(key.0.clone())
                .or_insert_with(|| {
                    Arc::new(Mutex::new(OwnerUsage {
                        sampled: fresh,
                        ..Default::default()
                    }))
                })
                .clone(),
            name: catalog::hash_database_name(&key.1),
        }
    }

    pub(in crate::sqlite) fn set(&self, bytes: u64) {
        self.owner.lock().set(&self.name, bytes);
    }
}

fn file_bytes(path: &Path) -> Result<u64, IndexedDbError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(meta.len()),
        Ok(_) => Err(corruption("invalid IndexedDB database file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(IndexedDbError::Io(error.to_string())),
    }
}

impl ServiceClient {
    fn cached_usage(&self, owner: &[u8]) -> Result<Option<u64>, IndexedDbError> {
        let registry = self.registry.lock();
        registry.check_access(owner)?;
        let fresh = self.initially_empty() && self.catalog_recovered();
        let Some(usage) = registry.usage.get(owner) else {
            return Ok(fresh.then_some(0));
        };
        let usage = usage.lock();
        (fresh || usage.sampled).then(|| usage.bytes()).transpose()
    }

    pub fn owner_usage_bytes(&self, owner: &[u8]) -> Result<u64, IndexedDbError> {
        if let Some(bytes) = self.cached_usage(owner)? {
            return Ok(bytes);
        }
        let service = self.clone();
        let owner = owner.to_vec();
        self.runtime
            .wait(async move { service.sample_usage(owner).await })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    pub async fn owner_usage_bytes_async(&self, owner: &[u8]) -> Result<u64, IndexedDbError> {
        if let Some(bytes) = self.cached_usage(owner)? {
            return Ok(bytes);
        }
        // A dropped protocol query must not cancel recovery or remove the
        // clear fence while filesystem work is still in flight.
        let (send, ready) = tokio::sync::oneshot::channel();
        let service = self.clone();
        let owner = owner.to_vec();
        self.runtime
            .spawn(async move {
                let _ = send.send(service.sample_usage(owner).await);
            })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?;
        ready
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    async fn sample_usage(&self, owner: Vec<u8>) -> Result<u64, IndexedDbError> {
        self.recover_catalog().await?;
        let (gate, usage) = {
            let mut registry = self.registry.lock();
            registry.check_access(&owner)?;
            let usage = registry.usage.entry(owner.clone()).or_default().clone();
            let index = registry.discovered.entry(owner.clone()).or_default();
            (index.gate.clone(), usage)
        };
        let turn = gate.lock_owned().await;
        {
            let registry = self.registry.lock();
            registry.check_access(&owner)?;
            if !registry
                .usage
                .get(&owner)
                .is_some_and(|u| Arc::ptr_eq(u, &usage))
            {
                return Err(IndexedDbError::InvalidState(
                    "IndexedDB owner was cleared".into(),
                ));
            }
        }
        if let Some(bytes) = self.cached_usage(&owner)? {
            return Ok(bytes);
        }
        let catalog = self.ready_catalog()?.expect("disk catalog");
        self.runtime
            .blocking(move || {
                let _turn = turn;
                let mut files = Vec::new();
                for dir in catalog.owners(Some(&owner))? {
                    for path in catalog::DiskCatalog::names(&dir, None)? {
                        let name = path.file_stem().unwrap().to_str().unwrap();
                        let bytes = match ConnectionOwner::inspect(&path, |db| db.committed_bytes) {
                            Some(bytes) => bytes,
                            None => file_bytes(&path)?
                                .saturating_add(file_bytes(&path.with_extension("sqlite-wal"))?),
                        };
                        files.push((name.to_owned(), bytes));
                    }
                }
                let mut usage = usage.lock();
                for (name, bytes) in files {
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        usage.sizes.entry(name)
                    {
                        slot.insert(bytes);
                        usage.total += u128::from(bytes);
                    }
                }
                usage.sizes.retain(|_, bytes| *bytes != 0);
                usage.sampled = true;
                usage.bytes()
            })
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }
}
