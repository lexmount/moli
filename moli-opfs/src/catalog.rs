//! Per-bucket directory index. Uncommitted in-place writes, including
//! failed closes, override the stored lengths until flushed or superseded.
//! The file bytes are never stored in this index.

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
    version INTEGER CHECK(version>0),
    size INTEGER NOT NULL DEFAULT 0 CHECK(size>=0),
    modified INTEGER NOT NULL,
    cost INTEGER GENERATED ALWAYS AS (CASE WHEN id=0 THEN 0
        ELSE 146+2*length(CAST(name AS BLOB))+size END) VIRTUAL,
    CHECK((id=0 AND name='' AND parent IS NULL AND backing IS NULL)
        OR (id>0 AND name!='' AND parent IS NOT NULL)),
    CHECK((backing IS NULL AND version IS NULL AND size=0)
        OR (backing IS NOT NULL AND version IS NOT NULL)),
    UNIQUE(parent,name)
) STRICT;
CREATE TRIGGER add_node AFTER INSERT ON nodes BEGIN
    UPDATE catalog SET usage=usage+NEW.cost;
END;
CREATE TRIGGER update_node AFTER UPDATE ON nodes BEGIN
    UPDATE catalog SET usage=usage-OLD.cost+NEW.cost;
END;
CREATE TRIGGER remove_node AFTER DELETE ON nodes BEGIN
    UPDATE catalog SET usage=usage-OLD.cost;
    INSERT INTO retired SELECT OLD.backing WHERE OLD.backing IS NOT NULL;
END;
INSERT INTO nodes(id,name,modified) VALUES(0,'',0);
PRAGMA user_version=1;";

#[derive(Debug)]
pub(crate) struct Catalog {
    pub db: Connection,
    pub instance: u64,
    lifetime: DatabaseLifetime,
    dirty: BTreeMap<u64, (u64, CatalogEntry)>,
}

#[derive(Clone, Debug)]
pub(crate) struct CatalogEntry {
    pub kind: EntryKind,
    pub backing_id: Option<u64>,
    pub version_id: Option<u64>,
    pub size: u64,
    pub modified_ms: u64,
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
            (APPLICATION_ID, 1) => {}
            _ => {
                return Err(OpfsError::io(
                    "open unsupported catalog",
                    "catalog.sqlite",
                    io::Error::other(format!("unknown catalog {application} schema {version}")),
                ));
            }
        }
        // Every node must be reachable through directories from the sole root.
        let valid_tree = "WITH RECURSIVE tree(id,backing) AS (
            SELECT id,backing FROM nodes WHERE id=0 AND parent IS NULL
            UNION ALL SELECT n.id,n.backing FROM nodes n JOIN tree t ON n.parent=t.id WHERE t.backing IS NULL)
            SELECT instance FROM catalog WHERE singleton=1 AND instance>0
                AND (SELECT count(*) FROM tree)=(SELECT count(*) FROM nodes)
                AND usage=(SELECT sum(cost) FROM nodes)";
        let instance = db
            .query_row(valid_tree, [], |row| row.get(0))
            .optional()?
            .ok_or_else(|| OpfsError::CorruptCatalog("invalid namespace or usage".into()))?;
        Ok(Self {
            db,
            instance,
            lifetime,
            dirty: BTreeMap::new(),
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
        if let Some((_, entry)) = self.dirty.get(&id) {
            return Ok(entry.clone());
        }
        Ok(self
            .db
            .prepare_cached("SELECT backing,version,size,modified FROM nodes WHERE id=?")?
            .query_row([id], |row| {
                let backing_id = row.get(0)?;
                Ok(CatalogEntry {
                    kind: kind(backing_id),
                    backing_id,
                    version_id: row.get(1)?,
                    size: row.get(2)?,
                    modified_ms: row.get(3)?,
                })
            })?)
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
        for (&id, (old, entry)) in &self.dirty {
            if Some(id) == removed {
                continue;
            }
            total += i128::from(entry.size) - i128::from(*old)
        }
        u64::try_from(total).map_err(|_| OpfsError::CorruptCatalog("invalid quota usage".into()))
    }

    pub fn create_entry(
        &self,
        parent: u64,
        name: &str,
        backing: Option<u64>,
        now: u64,
    ) -> OpfsResult<()> {
        self.db
            .prepare_cached(
                "INSERT INTO nodes(parent,name,backing,version,modified) VALUES(?,?,?,?,?)",
            )?
            .execute(params![parent, name, backing, backing, now])?;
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
        if !self.dirty.is_empty() {
            let mut exists = tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=?)")?;
            for &dirty in self.dirty.keys() {
                if !exists.query_row([dirty], |row| row.get::<_, bool>(0))? {
                    removed.push(dirty);
                }
            }
        }
        tx.commit()?;
        for id in removed {
            self.dirty.remove(&id);
        }
        Ok(())
    }

    /// Keep a large recursive delete out of the result set. A crash or
    /// unlink failure after this batch is handled by the cold orphan scan.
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

    pub fn forget_dirty(&mut self, id: u64) {
        self.dirty.remove(&id);
    }

    pub fn move_entry(&self, id: u64, parent: u64, name: &str, now: u64) -> OpfsResult<()> {
        self.db.execute(
            "UPDATE nodes SET parent=?,name=?,modified=? WHERE id=?",
            params![parent, name, now, id],
        )?;
        Ok(())
    }

    pub fn replace_file_content(
        &self,
        id: u64,
        backing: u64,
        size: u64,
        now: u64,
    ) -> OpfsResult<()> {
        self.db
            .prepare_cached(
                "UPDATE nodes SET backing=?1,version=?1,size=?2,modified=?3 WHERE id=?4",
            )?
            .execute(params![backing, size, now, id])?;
        Ok(())
    }

    pub fn apply_in_place_mutation(
        &mut self,
        id: u64,
        version: u64,
        size: u64,
        now: u64,
    ) -> OpfsResult<()> {
        let entry = self.entry(id)?;
        let (_, entry) = self.dirty.entry(id).or_insert((entry.size, entry));
        entry.version_id = Some(version);
        entry.size = size;
        entry.modified_ms = now;
        Ok(())
    }

    /// Idle eviction must not lose a version change after a failed close,
    /// even when the file length did not change.
    pub fn flush_pending(&mut self) -> OpfsResult<()> {
        while let Some((&id, _)) = self.dirty.first_key_value() {
            self.flush(id, false)?;
        }
        Ok(())
    }

    pub fn flush(&mut self, id: u64, explicit: bool) -> OpfsResult<()> {
        let Some((_, entry)) = self.dirty.get(&id) else {
            return Ok(());
        };
        if explicit {
            self.lifetime.set_commit_sync(&self.db, CommitSync::Full)?
        }
        let result = self.db.execute(
            "UPDATE nodes SET version=?,size=?,modified=? WHERE id=?",
            params![entry.version_id, entry.size, entry.modified_ms, id],
        );
        if result.is_ok() {
            self.dirty.remove(&id);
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
        self.dirty.clear();
        Ok(())
    }

    pub fn references(&self, backing: u64) -> OpfsResult<bool> {
        if backing > i64::MAX as u64 {
            return Ok(false);
        }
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
    fn unrelated_nodes_do_not_increase_publication_work() {
        let catalog = Catalog::open(None, DatabaseLifetime::Temporary).unwrap();
        catalog.create_entry(0, "目录", None, 1).unwrap();
        catalog.create_entry(1, "a.txt", Some(10), 1).unwrap();
        catalog.replace_file_content(2, 11, 4, 2).unwrap();
        assert_eq!(catalog.usage().unwrap(), 146 + 2 * 6 + 146 + 2 * 5 + 4);
        for count in [100, 1000, 10000] {
            let tx = catalog.db.unchecked_transaction().unwrap();
            for index in 0..count {
                catalog
                    .create_entry(0, &format!("file{index}"), Some(20 + index), 1)
                    .unwrap();
            }
            let changes = catalog.db.total_changes();
            catalog.replace_file_content(2, 12, 100, 3).unwrap();
            assert_eq!(catalog.db.total_changes() - changes, 2);
            tx.rollback().unwrap();
            assert_eq!(catalog.entry(2).unwrap().backing_id, Some(11));
        }
    }
}
