//! A web database, its transactions and every delivered Blob share one
//! physical connection. The SQL FIFO orders web operations. Immutable reads
//! need only the connection lock, including after the partition has stopped.
use super::*;
use crate::IndexedDbExternalObject as External;
use moli_file_api::{
    BlobData, BlobReadCompletion, BlobSource, body_data::run_on_shared_body_worker,
};
use std::{collections::VecDeque, io, ops::Range, sync::Weak};

// SQLite opens these files EXCLUSIVE. A new service in this process must
// reuse a still-open connection instead of probing it with a second one.
// Only connections with no web owner and outstanding Blobs are discoverable.
static PINNED: Mutex<BTreeMap<PathBuf, Weak<ConnectionOwner>>> = Mutex::new(BTreeMap::new());

pub(in crate::sqlite) struct ConnectionOwner {
    sql: Mutex<Option<Database>>,
    path: Option<PathBuf>,
    live: Mutex<Live>,
    temporary: Mutex<Option<Arc<tempfile::TempDir>>>,
}

#[derive(Default)]
struct Live {
    sources: BTreeMap<i64, Weak<StoredBlob>>,
    changed: BTreeSet<i64>,
    transactional: BTreeSet<i64>,
    reads: Option<VecDeque<Read>>,
    release_pending: bool,
}

struct Read {
    id: i64,
    size: usize,
    range: Range<usize>,
    complete: BlobReadCompletion,
}

struct StoredBlob {
    id: i64,
    size: usize,
    mime_type: String,
    file: Option<(String, u64)>,
    owner: Arc<ConnectionOwner>,
}

impl StoredBlob {
    // A slice or a rewrapped File can share the source without sharing the
    // object row. Reuse requires the exact range and all stored metadata.
    fn from_attachment(object: &External) -> Option<&Self> {
        let (bytes, mime_type, file) = match object {
            External::Blob { bytes, mime_type } => (bytes, mime_type, None),
            External::File {
                bytes,
                mime_type,
                name,
                last_modified,
            } => (bytes, mime_type, Some((name, last_modified.to_bits()))),
            External::FileSystemHandle { .. } => return None,
        };
        let (source, range) = bytes.source_range::<Self>()?;
        (range == (0..source.size)
            && *mime_type == source.mime_type
            && file == source.file.as_ref().map(|(name, bits)| (name, *bits)))
        .then_some(source)
    }
}

impl ConnectionOwner {
    pub(super) fn new(mut database: Database, location: &Location) -> Arc<Self> {
        Arc::new_cyclic(|owner| {
            database.owner = owner.clone();
            Self {
                sql: Mutex::new(Some(database)),
                path: location.disk_path().map(Path::to_owned),
                live: Mutex::default(),
                temporary: Mutex::default(),
            }
        })
    }

    pub(super) fn lock(&self) -> parking_lot::MappedMutexGuard<'_, Database> {
        parking_lot::MutexGuard::map(self.sql.lock(), |db| {
            db.as_mut().expect("attached SQLite connection")
        })
    }

    pub(super) fn has_blobs(&self) -> bool {
        !self.live.lock().sources.is_empty()
    }

    fn pinned(path: &Path) -> Option<Arc<Self>> {
        PINNED.lock().get(path).and_then(Weak::upgrade)
    }

    pub(super) fn inspect<T>(path: &Path, inspect: impl FnOnce(&Database) -> T) -> Option<T> {
        let owner = Self::pinned(path)?;
        let db = owner.sql.lock();
        db.as_ref().map(inspect)
    }

    pub(super) fn resume(
        path: &Path,
        identity: &DatabaseIdentity,
        ids: Arc<SchemaIds>,
    ) -> Result<Option<Arc<Self>>, IndexedDbError> {
        let Some(owner) = Self::pinned(path) else {
            return Ok(None);
        };
        let mut slot = owner.sql.lock();
        let Some(db) = slot.as_mut() else {
            return Ok(None);
        };
        if db.identity() != identity {
            return Err(corruption("IndexedDB connection identity changed"));
        }
        ids.observe(&db.connection)?;
        owner.unpin()?;
        db.schema_ids = ids;
        drop(slot);
        Ok(Some(owner))
    }

    fn unpin(&self) -> Result<(), IndexedDbError> {
        let mut pinned = PINNED.lock();
        let path = self.path.as_ref().expect("disk connection");
        if !pinned
            .get(path)
            .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), self))
        {
            return Err(corruption("IndexedDB file already has a web owner"));
        }
        pinned.remove(path);
        Ok(())
    }

    pub(super) fn close(self: &Arc<Self>) -> Result<(), IndexedDbError> {
        let mut slot = self.sql.lock();
        let Some(database) = slot.as_mut() else {
            return Ok(());
        };
        if self.has_blobs() {
            database.rollback_for_close()?;
            database.charge = None;
            if let Some(path) = &self.path {
                PINNED.lock().insert(path.clone(), Arc::downgrade(self));
            }
            Ok(())
        } else {
            slot.take().expect("open connection").close()
        }
    }

    pub(super) fn has_pinned_files(root: &Path) -> bool {
        PINNED.lock().keys().any(|path| path.starts_with(root))
    }

    pub(super) fn retain_temporary(
        path: &Path,
        directory: &Arc<tempfile::TempDir>,
    ) -> Result<bool, IndexedDbError> {
        let Some(owner) = Self::pinned(path) else {
            return Ok(false);
        };
        let mut slot = owner.sql.lock();
        let Some(db) = slot.as_mut() else {
            return Ok(false);
        };
        *owner.temporary.lock() = Some(directory.clone());
        if db.committed().version != 0 {
            db.reset()?;
        }
        Ok(true)
    }

    pub(super) fn reset_if_pinned(path: &Path) -> Result<Option<[u8; 16]>, IndexedDbError> {
        let Some(owner) = Self::pinned(path) else {
            return Ok(None);
        };
        let mut slot = owner.sql.lock();
        slot.as_mut().map(Database::reset).transpose()
    }

    // Both ROLLBACK and ROLLBACK TO undo TEMP changes. Replay the affected
    // IDs at the next unlink or transaction boundary, never on every put.
    pub(in crate::sqlite) fn replay_refs(&self) {
        let mut live = self.live.lock();
        let transactional = std::mem::take(&mut live.transactional);
        live.changed.extend(transactional);
    }

    pub(in crate::sqlite) fn sync_refs(
        &self,
        connection: &Connection,
    ) -> Result<bool, IndexedDbError> {
        let autocommit = connection.is_autocommit();
        if autocommit {
            self.replay_refs();
        }
        let updates = {
            let mut live = self.live.lock();
            if live.changed.is_empty() {
                return Ok(false);
            }
            let changed = std::mem::take(&mut live.changed);
            if !autocommit {
                live.transactional.extend(&changed);
            }
            changed
                .into_iter()
                .map(|id| (id, live.sources.contains_key(&id)))
                .collect::<Vec<_>>()
        };
        let result = (|| {
            let batch = (autocommit && updates.len() > 1)
                .then(|| connection.unchecked_transaction())
                .transpose()?;
            for &(id, active) in &updates {
                let sql = if active {
                    "INSERT OR IGNORE INTO active_blob_refs VALUES(?1)"
                } else {
                    "DELETE FROM active_blob_refs WHERE object_id=?1"
                };
                connection.prepare_cached(sql)?.execute([id])?;
            }
            if let Some(batch) = batch {
                batch.commit()?;
            }
            Ok(autocommit && updates.iter().any(|(_, active)| !active))
        })();
        if result.is_err() {
            self.live
                .lock()
                .changed
                .extend(updates.iter().map(|update| update.0));
        }
        result
    }

    fn release(&self) {
        let mut slot = self.sql.lock();
        let last = {
            let mut live = self.live.lock();
            live.release_pending = false;
            live.sources.is_empty()
        };
        let Some(db) = slot.as_mut() else { return };
        if db.connection.is_autocommit() {
            let _ = db.sync_blob_refs();
            if last && self.path.is_some() {
                let _ = db.trim_unused_pages();
            }
        }
        if let Some(path) = &self.path
            && last
            && Self::pinned(path).is_some_and(|owner| std::ptr::eq(owner.as_ref(), self))
        {
            let _ = slot.take().unwrap().close();
            let _ = self.unpin();
        }
    }

    // One drain per physical connection keeps read completions in submission
    // order, even after shutdown. Never deliver while holding either lock.
    fn read(self: &Arc<Self>, mut read: Read) {
        let mut live = self.live.lock();
        if let Some(reads) = &mut live.reads {
            reads.push_back(read);
            return;
        }
        live.reads = Some(VecDeque::new());
        drop(live);
        let owner = self.clone();
        run_on_shared_body_worker(move || {
            loop {
                let bytes = owner.lock().read_blob_range(read.id, read.size, read.range);
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (read.complete)(bytes.map_err(|error| io::Error::other(error.to_string())));
                }));
                let mut live = owner.live.lock();
                let Some(next) = live.reads.as_mut().expect("active reader").pop_front() else {
                    live.reads = None;
                    break;
                };
                read = next;
            }
        });
    }

    pub(in crate::sqlite) fn linked_object(&self, object: &External) -> Option<i64> {
        let source = StoredBlob::from_attachment(object)?;
        std::ptr::eq(self, source.owner.as_ref()).then_some(source.id)
    }

    pub(in crate::sqlite) fn snapshot(
        self: &Arc<Self>,
        id: i64,
        size: usize,
        mime_type: &str,
        file: Option<&(String, u64)>,
    ) -> BlobData {
        let mut live = self.live.lock();
        let blob = live
            .sources
            .get(&id)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let blob = Arc::new(StoredBlob {
                    id,
                    size,
                    mime_type: mime_type.to_owned(),
                    file: file.cloned(),
                    owner: self.clone(),
                });
                live.sources.insert(id, Arc::downgrade(&blob));
                live.changed.insert(id);
                blob
            });
        BlobData::from_source(blob, size)
    }

    #[cfg(test)]
    pub(super) fn expire_source(&self) {
        let mut live = self.live.lock();
        assert_eq!(live.sources.len(), 1);
        *live.sources.values_mut().next().unwrap() = Weak::new();
    }
}

impl fmt::Debug for StoredBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredBlob")
            .field("id", &self.id)
            .field("size", &self.size)
            .finish()
    }
}

impl BlobSource for StoredBlob {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        self.owner.read(Read {
            id: self.id,
            size: self.size,
            range,
            complete,
        });
    }
}

impl Drop for StoredBlob {
    fn drop(&mut self) {
        let mut live = self.owner.live.lock();
        if live
            .sources
            .get(&self.id)
            .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), self))
        {
            live.sources.remove(&self.id);
            live.changed.insert(self.id);
            if std::mem::replace(&mut live.release_pending, true) {
                return;
            }
            drop(live);
            let owner = self.owner.clone();
            run_on_shared_body_worker(move || owner.release());
        }
    }
}
