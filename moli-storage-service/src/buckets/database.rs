use super::{BucketRecord, StorageBucketDurability, StorageBucketId, StorageBucketIdentity};
use anyhow::{Context, Result, bail};
use moli_sqlite::{ConnectionOptions, OpenMode};
use rusqlite::{Connection, OptionalExtension, Params, Row, params};
use std::path::Path;

mod cache;
pub(super) use cache::{CacheBodyId, StagedCacheEntry, StoredCacheEntry};

const APPLICATION_ID: i32 = 0x4d4c5342; // MLSB
const SCHEMA_VERSION: u32 = 2;
const SCHEMA: &str = "
CREATE TABLE registry (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    next_id BLOB NOT NULL CHECK (length(next_id) = 8 AND next_id != zeroblob(8)),
    imported INTEGER NOT NULL CHECK (imported IN (0, 1)),
    cache_imported INTEGER NOT NULL CHECK (cache_imported IN (0, 1))
) STRICT;
INSERT INTO registry VALUES (1, X'0000000000000001', 0, 0);

CREATE TABLE buckets (
    storage_key TEXT NOT NULL,
    name TEXT NOT NULL,
    id BLOB NOT NULL UNIQUE CHECK (length(id) = 8 AND id != zeroblob(8)),
    expires REAL,
    strict_durability INTEGER NOT NULL CHECK (strict_durability IN (0, 1)),
    quota BLOB CHECK (length(quota) = 8),
    persisted INTEGER NOT NULL CHECK (persisted IN (0, 1)),
    deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    PRIMARY KEY (storage_key, name)
) STRICT, WITHOUT ROWID;
CREATE INDEX bucket_expiration ON buckets(expires)
    WHERE deleted = 0 AND expires IS NOT NULL;
CREATE INDEX bucket_tombstones ON buckets(storage_key, name) WHERE deleted = 1;
";

#[derive(Default)]
pub(super) struct BucketOptions {
    pub expires: Option<f64>,
    pub durability: Option<StorageBucketDurability>,
    pub quota: Option<u64>,
    pub persisted: Option<bool>,
}

impl BucketRecord {
    fn apply(self, options: BucketOptions) -> Self {
        Self {
            expires: options.expires.or(self.expires),
            durability: options.durability.unwrap_or(self.durability),
            quota: options.quota.or(self.quota),
            persisted: options.persisted.unwrap_or(self.persisted),
        }
    }
}

#[derive(Debug)]
pub(super) struct BucketDatabase(Option<Connection>);

impl BucketDatabase {
    fn connection(&self) -> Result<&Connection> {
        self.0.as_ref().context("storage bucket database is closed")
    }

    fn connection_mut(&mut self) -> Result<&mut Connection> {
        self.0.as_mut().context("storage bucket database is closed")
    }

    pub(super) fn close(&mut self) -> Result<()> {
        if let Some(connection) = self.0.take()
            && let Err((connection, error)) = connection.close()
        {
            self.0 = Some(connection);
            return Err(error.into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn execute_batch_for_test(&self, sql: &str) -> Result<()> {
        Ok(self.connection()?.execute_batch(sql)?)
    }

    const CONNECTION_OPTIONS: ConnectionOptions = ConnectionOptions {
        cache_kib: 256,
        statement_cache_capacity: 16,
    };

    pub(super) fn unopened() -> Self {
        Self(None)
    }

    pub(super) fn open(path: &Path, fresh: bool) -> Result<Self> {
        let connection = moli_sqlite::open_disk(path, OpenMode::Create, Self::CONNECTION_OPTIONS)?;
        // Other stores reference an ID or remove its files only after
        // this commit. The ID allocation or tombstone must survive it.
        connection.pragma_update(None, "synchronous", "FULL")?;
        Self::initialize(connection, fresh)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn open_memory_for_test() -> Result<Self> {
        Self::initialize(
            moli_sqlite::open_private_memory(Self::CONNECTION_OPTIONS)?,
            false,
        )
    }

    fn initialize(mut connection: Connection, fresh: bool) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let application: i32 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if version == 0 && application == 0 {
            let tx = connection.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch(cache::SCHEMA)?;
            if fresh {
                tx.execute("UPDATE registry SET imported = 1, cache_imported = 1", [])?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.commit()?;
        } else {
            if application != APPLICATION_ID {
                bail!("SQLite file is not a storage bucket registry");
            }
            if version == 1 {
                let tx = connection.transaction()?;
                tx.execute_batch(
                    "ALTER TABLE registry ADD COLUMN cache_imported INTEGER NOT NULL DEFAULT 0
                     CHECK (cache_imported IN (0, 1));
                     ALTER TABLE registry DROP COLUMN legacy_cache_layout;",
                )?;
                tx.execute_batch(cache::SCHEMA)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                tx.commit()?;
            }
            moli_sqlite::require_schema_version(&connection, SCHEMA_VERSION)?;
        }
        Ok(Self(Some(connection)))
    }

    pub(super) fn needs_import(&self) -> Result<bool> {
        Ok(self
            .connection()?
            .query_row("SELECT imported = 0 FROM registry", [], |row| row.get(0))?)
    }

    pub(super) fn import(
        &mut self,
        next_id: u64,
        live: impl IntoIterator<Item = (StorageBucketIdentity, BucketRecord)>,
        deleted: impl IntoIterator<Item = StorageBucketIdentity>,
    ) -> Result<()> {
        let tx = self.connection_mut()?.transaction()?;
        for (identity, record) in live {
            Self::insert(&tx, &identity, record, false)?;
        }
        for identity in deleted {
            Self::insert(&tx, &identity, BucketRecord::default(), true)?;
        }
        tx.execute(
            "UPDATE registry SET next_id = ?1, imported = 1",
            [next_id.max(1).to_be_bytes()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn open_bucket(
        &mut self,
        storage_key: &str,
        name: &str,
        options: BucketOptions,
    ) -> Result<(StorageBucketIdentity, BucketRecord)> {
        let tx = self.connection_mut()?.transaction()?;
        let existing = tx
            .query_row(
                "SELECT id, expires, strict_durability, quota, persisted, deleted
                 FROM buckets WHERE storage_key = ?1 AND name = ?2",
                params![storage_key, name],
                |row| Ok((bucket_id(row, 0)?, record(row, 1)?, row.get::<_, bool>(5)?)),
            )
            .optional()?;
        let result = if let Some((id, previous, deleted)) = existing {
            if deleted {
                bail!("storage bucket `{name}` deletion is still pending");
            }
            let record = previous.apply(options);
            if record != previous {
                tx.execute(
                    "UPDATE buckets SET expires = ?2, strict_durability = ?3,
                     quota = ?4, persisted = ?5 WHERE id = ?1",
                    params![
                        id.get().to_be_bytes(),
                        record.expires,
                        record.durability == StorageBucketDurability::Strict,
                        record.quota.map(u64::to_be_bytes),
                        record.persisted,
                    ],
                )?;
            }
            (StorageBucketIdentity::new(storage_key, name, id), record)
        } else {
            let bytes: [u8; 8] =
                tx.query_row("SELECT next_id FROM registry", [], |row| row.get(0))?;
            let value = u64::from_be_bytes(bytes);
            let next = value
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            let id = StorageBucketId::new(value).context("storage bucket ID cannot be zero")?;
            let identity = StorageBucketIdentity::new(storage_key, name, id);
            let record = BucketRecord::default().apply(options);
            Self::insert(&tx, &identity, record, false)?;
            tx.execute("UPDATE registry SET next_id = ?1", [next.to_be_bytes()])?;
            (identity, record)
        };
        tx.commit()?;
        Ok(result)
    }

    fn insert(
        connection: &Connection,
        identity: &StorageBucketIdentity,
        record: BucketRecord,
        deleted: bool,
    ) -> Result<()> {
        connection.execute(
            "INSERT INTO buckets
                (storage_key, name, id, expires, strict_durability, quota, persisted, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                identity.storage_key(),
                identity.name(),
                identity.bucket_id().get().to_be_bytes(),
                record.expires,
                record.durability == StorageBucketDurability::Strict,
                record.quota.map(u64::to_be_bytes),
                record.persisted,
                deleted,
            ],
        )?;
        Ok(())
    }

    pub(super) fn by_name(
        &self,
        storage_key: &str,
        name: &str,
    ) -> Result<Option<(StorageBucketId, BucketRecord)>> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT id, expires, strict_durability, quota, persisted
             FROM buckets WHERE storage_key = ?1 AND name = ?2 AND deleted = 0",
                params![storage_key, name],
                |row| Ok((bucket_id(row, 0)?, record(row, 1)?)),
            )
            .optional()?)
    }

    pub(super) fn by_id(
        &self,
        id: StorageBucketId,
    ) -> Result<Option<(StorageBucketIdentity, BucketRecord)>> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT storage_key, name, expires, strict_durability, quota, persisted
             FROM buckets WHERE id = ?1 AND deleted = 0",
                [id.get().to_be_bytes()],
                |row| {
                    let key: String = row.get(0)?;
                    let name: String = row.get(1)?;
                    Ok((StorageBucketIdentity::new(&key, &name, id), record(row, 2)?))
                },
            )
            .optional()?)
    }

    pub(super) fn identities(
        &self,
        filter: &'static str,
        values: impl Params,
    ) -> Result<Vec<StorageBucketIdentity>> {
        let sql = format!(
            "SELECT storage_key, name, id FROM buckets WHERE {filter} ORDER BY storage_key, name"
        );
        let mut rows = self.connection()?.prepare_cached(&sql)?;
        Ok(rows
            .query_map(values, identity)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn revoke(
        &mut self,
        filter: &'static str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<(Vec<StorageBucketIdentity>, Vec<CacheBodyId>)> {
        let tx = self.connection_mut()?.transaction()?;
        let pending = {
            let sql = format!(
                "SELECT storage_key, name, id FROM buckets
                 WHERE deleted = 1 AND ({filter}) ORDER BY storage_key, name"
            );
            let mut rows = tx.prepare_cached(&sql)?;
            rows.query_map(values, identity)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut changed = {
            let sql = format!(
                "UPDATE buckets SET deleted = 1 WHERE deleted = 0 AND ({filter})
                 RETURNING storage_key, name, id"
            );
            let mut rows = tx.prepare_cached(&sql)?;
            rows.query_map(values, identity)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        changed
            .sort_unstable_by(|a, b| (a.storage_key(), a.name()).cmp(&(b.storage_key(), b.name())));
        let identities: Vec<_> = pending.into_iter().chain(changed).collect();
        let mut retired_bodies = Vec::new();
        for identity in &identities {
            retired_bodies.extend(cache::delete_bucket_caches(&tx, identity.bucket_id())?);
        }
        tx.commit()?;
        Ok((identities, retired_bodies))
    }

    pub(super) fn set_expires(
        &mut self,
        identity: &StorageBucketIdentity,
        expires: Option<f64>,
    ) -> Result<bool> {
        Ok(self.connection()?.execute(
            "UPDATE buckets SET expires = ?4
             WHERE storage_key = ?1 AND name = ?2 AND id = ?3 AND deleted = 0",
            params![
                identity.storage_key(),
                identity.name(),
                identity.bucket_id().get().to_be_bytes(),
                expires
            ],
        )? == 1)
    }

    pub(super) fn finish_deletion(&mut self, identity: &StorageBucketIdentity) -> Result<bool> {
        Ok(self.connection()?.execute(
            "DELETE FROM buckets WHERE storage_key = ?1 AND name = ?2 AND id = ?3 AND deleted = 1",
            params![
                identity.storage_key(),
                identity.name(),
                identity.bucket_id().get().to_be_bytes()
            ],
        )? == 1)
    }
}

fn bucket_id(row: &Row<'_>, index: usize) -> rusqlite::Result<StorageBucketId> {
    let bytes = row.get::<_, [u8; 8]>(index)?;
    StorageBucketId::new(u64::from_be_bytes(bytes))
        .ok_or(rusqlite::Error::IntegralValueOutOfRange(index, 0))
}

fn identity(row: &Row<'_>) -> rusqlite::Result<StorageBucketIdentity> {
    let key: String = row.get(0)?;
    let name: String = row.get(1)?;
    Ok(StorageBucketIdentity::new(&key, &name, bucket_id(row, 2)?))
}

fn record(row: &Row<'_>, offset: usize) -> rusqlite::Result<BucketRecord> {
    Ok(BucketRecord {
        expires: row.get(offset)?,
        durability: if row.get(offset + 1)? {
            StorageBucketDurability::Strict
        } else {
            StorageBucketDurability::Relaxed
        },
        quota: row
            .get::<_, Option<[u8; 8]>>(offset + 2)?
            .map(u64::from_be_bytes),
        persisted: row.get(offset + 3)?,
    })
}
