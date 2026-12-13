use super::{BucketRecord, StorageBucketDurability, StorageBucketId, StorageBucketIdentity};
use anyhow::{Result, bail};
use moli_sqlite::{ConnectionOptions, DatabaseLifetime};
use rusqlite::{Connection, OptionalExtension, Params, Row, params};

mod cache;
pub(super) use cache::{CacheBodyId, CacheDatabase, StagedCacheEntry, StoredCacheEntry};

const APPLICATION_ID: i32 = 0x4d4c5342; // MLSB
const SCHEMA_VERSION: u32 = 4;
const SCHEMA: &str = "
CREATE TABLE buckets (
    storage_key TEXT NOT NULL,
    name TEXT NOT NULL,
    id BLOB NOT NULL CHECK (length(id) = 8 AND id != zeroblob(8)),
    expires REAL,
    strict_durability INTEGER NOT NULL CHECK (strict_durability IN (0, 1)),
    quota BLOB CHECK (length(quota) = 8),
    persisted INTEGER NOT NULL CHECK (persisted IN (0, 1)),
    deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    PRIMARY KEY (id)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX bucket_name ON buckets(storage_key, name) WHERE deleted = 0;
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
pub(super) struct BucketDatabase {
    connection: Connection,
}

impl BucketDatabase {
    pub(super) fn close(self) -> Result<()> {
        self.connection.close().map_err(|(_, error)| error)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn execute_batch_for_test(&self, sql: &str) -> Result<()> {
        Ok(self.connection.execute_batch(sql)?)
    }

    pub(super) const CONNECTION_OPTIONS: ConnectionOptions = ConnectionOptions {
        cache_kib: 256,
        statement_cache_capacity: 16,
        lifetime: DatabaseLifetime::Persistent,
    };

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn open_memory_for_test() -> Result<Self> {
        Self::on_disk(moli_sqlite::open_private_memory(Self::CONNECTION_OPTIONS)?)
    }

    pub(super) fn on_disk(mut connection: Connection) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let application: i32 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if version == 0 && application == 0 {
            let tx = connection.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.commit()?;
        } else {
            if application != APPLICATION_ID {
                bail!("SQLite file is not a storage bucket registry");
            }
            moli_sqlite::require_schema_version(&connection, SCHEMA_VERSION)?;
        }
        Ok(Self { connection })
    }

    pub(super) fn open_bucket(
        &mut self,
        storage_key: &str,
        name: &str,
        options: BucketOptions,
    ) -> Result<(
        StorageBucketIdentity,
        BucketRecord,
        Option<StorageBucketIdentity>,
    )> {
        let tx = self.connection.transaction()?;
        let mut existing = tx
            .query_row(
                "SELECT id, expires, strict_durability, quota, persisted
                 FROM buckets WHERE storage_key = ?1 AND name = ?2 AND deleted = 0",
                params![storage_key, name],
                |row| Ok((bucket_id(row, 0)?, record(row, 1)?)),
            )
            .optional()?;
        let mut retired = None;
        if let Some((id, record)) = existing
            && !record.is_live()
        {
            tx.execute(
                "UPDATE buckets SET deleted=1 WHERE id=?1",
                [id.get().to_be_bytes()],
            )?;
            retired = Some(StorageBucketIdentity::new(storage_key, name, id));
            existing = None;
        }
        let result = if let Some((id, previous)) = existing {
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
            let record = BucketRecord::default().apply(options);
            let id = Self::allocate(&tx, storage_key, name, record, || {
                let mut bytes = [0; 8];
                moli_crypto::fill_secure_random(&mut bytes)?;
                Ok(u64::from_be_bytes(bytes))
            })?;
            (StorageBucketIdentity::new(storage_key, name, id), record)
        };
        tx.commit()?;
        Ok((result.0, result.1, retired))
    }

    fn allocate(
        connection: &Connection,
        storage_key: &str,
        name: &str,
        record: BucketRecord,
        mut random: impl FnMut() -> Result<u64>,
    ) -> Result<StorageBucketId> {
        // Persisted IDB handles use a signed SQLite integer. Only an ID
        // collision (including a tombstone) can be retried here.
        for _ in 0..16 {
            let Some(id) = StorageBucketId::new(random()? & i64::MAX as u64) else {
                continue;
            };
            if connection.execute(
                "INSERT INTO buckets
                   (storage_key, name, id, expires, strict_durability, quota, persisted, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0) ON CONFLICT(id) DO NOTHING",
                params![
                    storage_key,
                    name,
                    id.get().to_be_bytes(),
                    record.expires,
                    record.durability == StorageBucketDurability::Strict,
                    record.quota.map(u64::to_be_bytes),
                    record.persisted
                ],
            )? == 1
            {
                return Ok(id);
            }
        }
        bail!("failed to allocate a unique storage bucket ID")
    }

    pub(super) fn by_name(
        &self,
        storage_key: &str,
        name: &str,
    ) -> Result<Option<(StorageBucketId, BucketRecord)>> {
        Ok(self
            .connection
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
            .connection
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
        let mut rows = self.connection.prepare_cached(&sql)?;
        Ok(rows
            .query_map(values, identity)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn revoke(
        &mut self,
        filter: &'static str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<StorageBucketIdentity>> {
        let tx = self.connection.transaction()?;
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
        tx.commit()?;
        Ok(identities)
    }

    pub(super) fn set_expires(
        &mut self,
        identity: &StorageBucketIdentity,
        expires: Option<f64>,
    ) -> Result<bool> {
        Ok(self.connection.execute(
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
        Ok(self.connection.execute(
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

#[test]
fn bucket_ids_retry_collisions_including_deleted_rows() -> Result<()> {
    let db = BucketDatabase::open_memory_for_test()?;
    let create = |name, mut values: std::vec::IntoIter<u64>| {
        BucketDatabase::allocate(&db.connection, "key", name, BucketRecord::default(), || {
            values
                .next()
                .ok_or_else(|| anyhow::anyhow!("test entropy exhausted"))
        })
    };
    create("old", vec![7].into_iter())?;
    db.connection.execute("UPDATE buckets SET deleted=1", [])?;
    create("live", vec![8].into_iter())?;
    assert_eq!(
        create("new", vec![0, 7, 8, u64::MAX].into_iter())?.get(),
        i64::MAX as u64
    );
    assert!(
        create("new", vec![9].into_iter())
            .unwrap_err()
            .to_string()
            .contains("UNIQUE")
    );
    Ok(())
}
