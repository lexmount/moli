//! Per-bucket directory index and quota accounting. File attributes come
//! from the backing. Sync writes share one pending charge and snapshot
//! revision until a successful flush, replacement or removal.

use crate::{EntryKind, OpfsError, OpfsPath, OpfsResult};
use moli_sqlite::{CommitSync, ConnectionOptions, DatabaseLifetime};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::BTreeMap, io, path::Path};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"OPFS");
const SCHEMA: &str = "
CREATE TABLE catalog (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    instance INTEGER NOT NULL CHECK(instance>0),
    usage INTEGER NOT NULL DEFAULT 0 CHECK(usage>=0)
) STRICT;
CREATE TABLE retired (backing INTEGER PRIMARY KEY) STRICT;
CREATE TABLE nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent INTEGER REFERENCES nodes(id) DEFERRABLE INITIALLY DEFERRED,
    name TEXT NOT NULL,
    backing INTEGER UNIQUE CHECK(backing>0),
    sync_revision INTEGER CHECK(sync_revision>0),
    charged_size INTEGER NOT NULL DEFAULT 0 CHECK(charged_size>=0),
    cost INTEGER GENERATED ALWAYS AS (CASE WHEN id=0 THEN 0
        ELSE 146+2*length(CAST(name AS BLOB))+charged_size END) VIRTUAL,
    CHECK((id=0 AND name='' AND parent IS NULL AND backing IS NULL)
        OR (id>0 AND name!='' AND parent IS NOT NULL)),
    CHECK(backing IS NOT NULL OR (sync_revision IS NULL AND charged_size=0)),
    UNIQUE(parent,name)
) STRICT;
CREATE TRIGGER add_node AFTER INSERT ON nodes BEGIN
    UPDATE catalog SET usage=usage+NEW.cost;
END;
CREATE TRIGGER update_node AFTER UPDATE ON nodes WHEN OLD.cost<>NEW.cost BEGIN
    UPDATE catalog SET usage=usage-OLD.cost+NEW.cost;
END;
CREATE TRIGGER remove_node AFTER DELETE ON nodes BEGIN
    UPDATE catalog SET usage=usage-OLD.cost;
    INSERT INTO retired SELECT OLD.backing WHERE OLD.backing IS NOT NULL;
END;
INSERT INTO nodes(id,name) VALUES(0,'');
PRAGMA user_version=2;";

#[derive(Debug)]
pub(crate) struct Catalog {
    pub db: Connection,
    pub instance: u64,
    lifetime: DatabaseLifetime,
    pending: BTreeMap<u64, PendingWrite>,
}

#[derive(Debug)]
struct PendingWrite {
    previous_charge: u64,
    size: u64,
    revision: u64,
}

#[derive(Debug)]
pub(crate) struct CatalogEntry {
    pub kind: EntryKind,
    pub backing_id: Option<u64>,
    pub charged_size: u64,
    pub sync_revision: Option<u64>,
}

fn kind(backing: Option<u64>) -> EntryKind {
    if backing.is_some() {
        EntryKind::File
    } else {
        EntryKind::Directory
    }
}

impl From<rusqlite::Error> for OpfsError {
    fn from(error: rusqlite::Error) -> Self {
        if moli_sqlite::classify_error(&error) == moli_sqlite::ErrorClass::Corruption {
            return Self::CorruptCatalog(error.to_string());
        }
        Self::io("access catalog", "catalog.sqlite", io::Error::other(error))
    }
}

impl From<moli_sqlite::ConnectionError> for OpfsError {
    fn from(error: moli_sqlite::ConnectionError) -> Self {
        if let moli_sqlite::ConnectionError::Sqlite(error) = error {
            return error.into();
        }
        Self::io("open catalog", "catalog.sqlite", io::Error::other(error))
    }
}

pub(crate) fn random_id() -> OpfsResult<u64> {
    loop {
        let mut bytes = [0; 8];
        moli_crypto::fill_secure_random(&mut bytes).map_err(|e| {
            OpfsError::io("allocate identity", "catalog.sqlite", io::Error::other(e))
        })?;
        let id = u64::from_le_bytes(bytes) >> 1;
        if id != 0 {
            return Ok(id);
        }
    }
}

impl Catalog {
    pub fn open(path: Option<&Path>, lifetime: DatabaseLifetime) -> OpfsResult<Self> {
        let options = ConnectionOptions {
            lifetime,
            cache_kib: 256,
            ..Default::default()
        };
        let mut db = match path {
            Some(path) => moli_sqlite::open_disk(path, moli_sqlite::OpenMode::Create, options)?,
            #[cfg(any(test, feature = "test-support"))]
            None => moli_sqlite::open_private_memory(options)?,
            #[cfg(not(any(test, feature = "test-support")))]
            None => return Err(OpfsError::InvalidState),
        };
        db.pragma_update(None, "foreign_keys", true)?;
        let application: i32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        match (application, version) {
            (0, 0)
                if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get::<_, bool>(0)
                })? =>
            {
                let tx = db.transaction()?;
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "application_id", APPLICATION_ID)?;
                tx.execute(
                    "INSERT INTO catalog(singleton,instance) VALUES(1,?)",
                    [random_id()?],
                )?;
                tx.commit()?;
            }
            (APPLICATION_ID, 2) => {}
            _ => {
                return Err(OpfsError::io(
                    "open unsupported catalog",
                    "catalog.sqlite",
                    io::Error::other(format!("unknown catalog {application} schema {version}")),
                ));
            }
        }
        // Namespace changes and usage deltas commit together on the write path.
        let instance = db
            .query_row(
                "SELECT instance FROM catalog WHERE singleton=1 AND instance>0",
                [],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| OpfsError::CorruptCatalog("missing catalog instance".into()))?;
        Ok(Self {
            db,
            instance,
            lifetime,
            pending: BTreeMap::new(),
        })
    }

    pub fn resolve(&self, path: &OpfsPath) -> OpfsResult<u64> {
        if path.instance().is_some_and(|id| id != self.instance) {
            return Err(OpfsError::NotFound(path.display()));
        }
        let mut id = 0;
        for component in path.components() {
            id = self
                .child_id(id, component)?
                .ok_or_else(|| OpfsError::NotFound(path.display()))?;
        }
        Ok(id)
    }

    pub fn resolve_kind(&self, path: &OpfsPath, expected: EntryKind) -> OpfsResult<u64> {
        let id = self.resolve(path)?;
        let actual = self.entry(id)?.kind;
        if actual != expected {
            return Err(OpfsError::TypeMismatch {
                path: path.display(),
                expected,
                actual,
            });
        }
        Ok(id)
    }

    pub fn entry(&self, id: u64) -> OpfsResult<CatalogEntry> {
        let mut entry = self
            .db
            .prepare_cached("SELECT backing,charged_size,sync_revision FROM nodes WHERE id=?")?
            .query_row([id], |row| {
                let backing_id = row.get(0)?;
                Ok(CatalogEntry {
                    kind: kind(backing_id),
                    backing_id,
                    charged_size: row.get(1)?,
                    sync_revision: row.get(2)?,
                })
            })?;
        if let Some(write) = self.pending.get(&id) {
            entry.charged_size = write.size;
            entry.sync_revision = Some(write.revision);
        }
        Ok(entry)
    }

    pub fn child_id(&self, id: u64, name: &str) -> OpfsResult<Option<u64>> {
        Ok(self
            .db
            .prepare_cached("SELECT id FROM nodes WHERE parent=? AND name=?")?
            .query_row(params![id, name], |row| row.get(0))
            .optional()?)
    }

    pub fn children(&self, id: u64) -> OpfsResult<Vec<crate::DirectoryEntry>> {
        Ok(self
            .db
            .prepare_cached("SELECT name,backing FROM nodes WHERE parent=? ORDER BY name")?
            .query_map([id], |row| {
                Ok(crate::DirectoryEntry {
                    name: row.get(0)?,
                    kind: kind(row.get(1)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_children(&self, id: u64) -> OpfsResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM nodes WHERE parent=?)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn usage(&self) -> OpfsResult<u64> {
        self.usage_excluding(None)
    }

    pub fn usage_excluding(&self, removed: Option<u64>) -> OpfsResult<u64> {
        let used: u64 = self
            .db
            .prepare_cached("SELECT usage FROM catalog")?
            .query_row([], |row| row.get(0))?;
        let mut total = i128::from(used);
        for (&id, write) in &self.pending {
            if Some(id) == removed {
                continue;
            }
            total += i128::from(write.size) - i128::from(write.previous_charge)
        }
        u64::try_from(total).map_err(|_| OpfsError::CorruptCatalog("invalid quota usage".into()))
    }

    pub fn create_entry(&self, parent: u64, name: &str, backing: Option<u64>) -> OpfsResult<()> {
        self.db
            .prepare_cached("INSERT INTO nodes(parent,name,backing) VALUES(?,?,?)")?
            .execute(params![parent, name, backing])?;
        Ok(())
    }

    pub fn remove_subtree(&mut self, id: u64) -> OpfsResult<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "WITH RECURSIVE subtree(id) AS (
            VALUES(?) UNION ALL SELECT n.id FROM nodes n JOIN subtree s ON n.parent=s.id)
            DELETE FROM nodes WHERE id IN subtree",
            [id],
        )?;
        // Never materialize the subtree. Only pending in-place writes need
        // reconciliation, and a rollback must retain all their overrides.
        let mut removed = Vec::new();
        if !self.pending.is_empty() {
            let mut exists = tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=?)")?;
            for &id in self.pending.keys() {
                if !exists.query_row([id], |row| row.get::<_, bool>(0))? {
                    removed.push(id);
                }
            }
        }
        tx.commit()?;
        for id in removed {
            self.pending.remove(&id);
        }
        Ok(())
    }

    /// Claim one bounded batch of backings retired by committed deletions.
    pub fn retired_batch(&self, limit: u32) -> OpfsResult<Vec<u64>> {
        let mut stmt = self.db.prepare_cached(
            "DELETE FROM retired
            WHERE backing IN (SELECT backing FROM retired LIMIT ?)
            AND NOT EXISTS(SELECT 1 FROM nodes WHERE nodes.backing=retired.backing)
            RETURNING backing",
        )?;
        Ok(stmt
            .query_map([limit], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn forget_pending(&mut self, id: u64) {
        self.pending.remove(&id);
    }

    pub fn move_entry(&self, id: u64, parent: u64, name: &str) -> OpfsResult<()> {
        self.db.execute(
            "UPDATE nodes SET parent=?,name=? WHERE id=?",
            params![parent, name, id],
        )?;
        Ok(())
    }

    pub fn replace_file_content(&mut self, id: u64, backing: u64, size: u64) -> OpfsResult<()> {
        self.db
            .prepare_cached(
                "UPDATE nodes SET backing=?,charged_size=?,sync_revision=NULL WHERE id=?",
            )?
            .execute(params![backing, size, id])?;
        self.forget_pending(id);
        Ok(())
    }

    /// The first write starts from the reconciled size at handle open.
    /// Later writes keep that baseline until the charge reaches SQLite.
    pub fn record_write(&mut self, id: u64, previous_charge: u64, size: u64, revision: u64) {
        let write = self.pending.entry(id).or_insert(PendingWrite {
            previous_charge,
            size,
            revision,
        });
        write.revision = revision;
        write.size = size;
    }

    /// Idle eviction must not lose a version change after a failed close,
    /// even when the file length did not change.
    pub fn flush_pending(&mut self) -> OpfsResult<()> {
        while let Some((&id, _)) = self.pending.first_key_value() {
            self.flush(id, false)?;
        }
        Ok(())
    }

    pub fn flush(&mut self, id: u64, explicit: bool) -> OpfsResult<()> {
        let Some(write) = self.pending.get(&id) else {
            return Ok(());
        };
        if explicit {
            self.lifetime.set_commit_sync(&self.db, CommitSync::Full)?
        }
        let result = self.db.execute(
            "UPDATE nodes SET sync_revision=?,charged_size=? WHERE id=?",
            params![write.revision, write.size, id],
        );
        if result.is_ok() {
            self.pending.remove(&id);
        }
        if explicit {
            self.lifetime
                .set_commit_sync(&self.db, CommitSync::Normal)?
        }
        result?;
        Ok(())
    }

    pub fn clear(&mut self) -> OpfsResult<()> {
        let instance = random_id()?;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM nodes WHERE id<>0", [])?;
        tx.execute("DELETE FROM retired", [])?;
        tx.execute("UPDATE catalog SET instance=?", [instance])?;
        tx.commit()?;
        self.instance = instance;
        self.pending.clear();
        Ok(())
    }

    pub fn references(&self, backing: u64) -> OpfsResult<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM nodes WHERE backing=?)")?
            .query_row([backing], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_parent_rolls_back_the_node_and_its_charge() {
        let catalog = Catalog::open(None, DatabaseLifetime::Temporary).unwrap();
        assert!(catalog.create_entry(99, "orphan", None).is_err());
        assert_eq!(catalog.usage().unwrap(), 0);
    }

    #[test]
    fn in_place_revisions_only_change_usage_when_the_charge_changes() {
        let mut catalog = Catalog::open(None, DatabaseLifetime::Temporary).unwrap();
        catalog.create_entry(0, "file", Some(10)).unwrap();
        catalog.replace_file_content(1, 11, 4).unwrap();
        assert_eq!(catalog.entry(1).unwrap().sync_revision, None);
        let before = catalog.db.total_changes();
        catalog.record_write(1, 4, 7, 12);
        catalog.record_write(1, 7, 4, 13);
        assert_eq!(catalog.usage().unwrap(), 146 + 8 + 4);
        assert_eq!(catalog.db.total_changes(), before);
        catalog.flush(1, false).unwrap();
        assert_eq!(catalog.db.total_changes() - before, 1);
        assert_eq!(catalog.entry(1).unwrap().sync_revision, Some(13));
        catalog.replace_file_content(1, 14, 4).unwrap();
        assert_eq!(catalog.db.total_changes() - before, 2);
        assert_eq!(catalog.entry(1).unwrap().sync_revision, None);
    }

    #[test]
    fn unrelated_nodes_do_not_increase_publication_work() {
        let mut catalog = Catalog::open(None, DatabaseLifetime::Temporary).unwrap();
        catalog.create_entry(0, "目录", None).unwrap();
        catalog.create_entry(1, "a.txt", Some(10)).unwrap();
        catalog.replace_file_content(2, 11, 4).unwrap();
        assert_eq!(catalog.usage().unwrap(), 146 + 2 * 6 + 146 + 2 * 5 + 4);
        for count in [100, 1000, 10000] {
            catalog.db.execute_batch("BEGIN").unwrap();
            for index in 0..count {
                catalog
                    .create_entry(0, &format!("file{index}"), Some(20 + index))
                    .unwrap();
            }
            let changes = catalog.db.total_changes();
            catalog.replace_file_content(2, 12, 100).unwrap();
            assert_eq!(catalog.db.total_changes() - changes, 2);
            catalog.db.execute_batch("ROLLBACK").unwrap();
            assert_eq!(catalog.entry(2).unwrap().backing_id, Some(11));
        }
    }
}
