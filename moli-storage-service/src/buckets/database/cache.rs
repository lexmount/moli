//! CacheStorage owns its own file, connection and FIFO.

use super::{BucketDatabase, Connection};
use crate::buckets::{
    StorageBucketCacheId, StorageBucketCacheName, StorageBucketCachedRequest, StorageBucketId,
};
use anyhow::{Context, Result, ensure};
use moli_fetch_types::{FetchResponseHead, FetchResponseMetadata, FetchResponseType};
use rusqlite::{OptionalExtension, params};
use std::ops::Range;

pub(crate) const CACHE_BODY_CHUNK_BYTES: usize = 256 * 1024;

const INSTANCE_SCHEMA: &str = "
CREATE TABLE cache_instances (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bucket_id BLOB NOT NULL CHECK(length(bucket_id) = 8),
    name BLOB,
    usage_bytes INTEGER NOT NULL DEFAULT 0 CHECK (usage_bytes >= 0),
    UNIQUE (bucket_id, name)
) STRICT;
CREATE INDEX cache_detached ON cache_instances(id) WHERE name IS NULL;

";

const SCHEMA: &str = "
CREATE TABLE cache_bodies (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bucket_id BLOB NOT NULL,
    byte_length INTEGER NOT NULL DEFAULT 0 CHECK (byte_length >= 0),
    state INTEGER NOT NULL DEFAULT 0 CHECK (state IN (0, 1, 2))
) STRICT;
CREATE INDEX cache_bodies_unreferenced ON cache_bodies(id) WHERE state != 1;

CREATE TABLE cache_body_chunks (
    body_id INTEGER NOT NULL REFERENCES cache_bodies(id) ON DELETE CASCADE,
    start INTEGER NOT NULL CHECK (start >= 0),
    bytes BLOB NOT NULL CHECK (length(bytes) BETWEEN 1 AND 262144),
    PRIMARY KEY (body_id, start)
) STRICT, WITHOUT ROWID;

";

const ENTRY_SCHEMA: &str = "
CREATE TABLE cache_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cache_id INTEGER NOT NULL REFERENCES cache_instances(id) ON DELETE CASCADE,
    request_url TEXT NOT NULL,
    url_without_fragment TEXT NOT NULL,
    url_without_search TEXT NOT NULL,
    request BLOB NOT NULL,
    response_head BLOB NOT NULL,
    body_id INTEGER NOT NULL UNIQUE REFERENCES cache_bodies(id),
    usage_bytes INTEGER NOT NULL CHECK (usage_bytes >= 0),
    position INTEGER NOT NULL CHECK (position >= 0)
) STRICT;
CREATE INDEX cache_entries_order ON cache_entries(cache_id, position, id);
CREATE INDEX cache_entries_url ON cache_entries(cache_id, url_without_fragment, position, id);
CREATE INDEX cache_entries_search ON cache_entries(cache_id, url_without_search, position, id);

";

const ENTRY_TRIGGERS: &str = "
CREATE TRIGGER cache_entry_attached AFTER INSERT ON cache_entries
BEGIN
    UPDATE cache_bodies SET state = 1 WHERE id = NEW.body_id;
    UPDATE cache_instances SET usage_bytes = usage_bytes + NEW.usage_bytes WHERE id = NEW.cache_id;
END;
CREATE TRIGGER cache_entry_detached AFTER DELETE ON cache_entries
BEGIN
    UPDATE cache_bodies SET state = 2 WHERE id = OLD.body_id;
    UPDATE cache_instances SET usage_bytes = usage_bytes - OLD.usage_bytes WHERE id = OLD.cache_id;
END;
";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct CacheBodyId(i64);

#[derive(Debug)]
pub(crate) struct StagedCacheEntry<'a> {
    pub cache: StorageBucketCacheId,
    pub body: CacheBodyId,
    pub url: &'a str,
    pub url_without_fragment: &'a str,
    pub url_without_search: &'a str,
    pub request: &'a StorageBucketCachedRequest,
    pub response_head: &'a FetchResponseHead,
    pub usage_bytes: u64,
}

#[derive(Debug)]
pub(crate) struct StoredCacheEntry {
    pub id: i64,
    pub request_url: String,
    pub request: StorageBucketCachedRequest,
    pub head: FetchResponseHead,
    pub body: CacheBodyId,
    pub body_length: usize,
    pub usage_bytes: u64,
}

const CACHE_APPLICATION: i32 = 0x4d4c4341; // MLCA
const CACHE_VERSION: u32 = 3;

#[derive(Debug)]
pub(in crate::buckets) struct CacheDatabase {
    connection: Connection,
    abandoned_instance: i64,
    abandoned_body: i64,
}

impl CacheDatabase {
    pub(in crate::buckets) fn open(mut connection: Connection) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let application: i32 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if version == 0 && application == 0 {
            let tx = connection.transaction()?;
            create_schema(&tx)?;
            tx.pragma_update(None, "application_id", CACHE_APPLICATION)?;
            tx.pragma_update(None, "user_version", CACHE_VERSION)?;
            tx.commit()?;
        } else {
            ensure!(
                application == CACHE_APPLICATION,
                "invalid CacheStorage database"
            );
            if matches!(version, 1 | 2) {
                let tx = connection.transaction()?;
                migrate_cache_tables(&tx, version == 1)?;
                tx.pragma_update(None, "user_version", CACHE_VERSION)?;
                tx.commit()?;
            }
            moli_sqlite::require_schema_version(&connection, CACHE_VERSION)?;
        }
        // Freeze the upper bounds before accepting new writers or detached
        // handles. The partial indexes make these probes independent of payload size.
        let abandoned_instance = connection.query_row(
            "SELECT coalesce(max(id),0) FROM cache_instances WHERE name IS NULL",
            [],
            |row| row.get(0),
        )?;
        let abandoned_body = connection.query_row(
            "SELECT coalesce(max(id),0) FROM cache_bodies WHERE state != 1",
            [],
            |row| row.get(0),
        )?;
        Ok(Self {
            connection,
            abandoned_instance,
            abandoned_body,
        })
    }

    pub(in crate::buckets) fn close(self) -> Result<()> {
        self.connection.close().map_err(|(_, error)| error)?;
        Ok(())
    }

    pub(in crate::buckets) fn cache_for_import(path: &std::path::Path) -> Result<Self> {
        Self::open(moli_sqlite::open_disk(
            &path.with_extension("cache.sqlite"),
            moli_sqlite::OpenMode::Create,
            BucketDatabase::CONNECTION_OPTIONS,
        )?)
    }

    #[cfg(test)]
    pub(crate) fn execute_cache_fault_sql(&self, sql: &str) -> Result<()> {
        self.connection.execute_batch(sql)?;
        Ok(())
    }

    pub(in crate::buckets) fn has_abandoned(&self) -> bool {
        self.abandoned_instance > 0 || self.abandoned_body > 0
    }

    pub(in crate::buckets) fn next_abandoned(
        &mut self,
    ) -> Result<Option<crate::buckets::cache::CacheLeaseKey>> {
        use crate::buckets::cache::CacheLeaseKey;
        if self.abandoned_instance > 0 {
            let id: i64 = self
                .connection
                .prepare_cached(
                    "SELECT coalesce(max(id),0) FROM cache_instances WHERE name IS NULL AND id<=?1",
                )?
                .query_row([self.abandoned_instance], |row| row.get(0))?;
            self.abandoned_instance = id - 1;
            if id > 0 {
                return Ok(Some(CacheLeaseKey::Instance(
                    StorageBucketCacheId::from_raw(id.try_into()?),
                )));
            }
        }
        if self.abandoned_body > 0 {
            let id: i64 = self
                .connection
                .prepare_cached(
                    "SELECT coalesce(max(id),0) FROM cache_bodies WHERE state!=1 AND id<=?1",
                )?
                .query_row([self.abandoned_body], |row| row.get(0))?;
            self.abandoned_body = id - 1;
            if id > 0 {
                return Ok(Some(CacheLeaseKey::Body(CacheBodyId(id))));
            }
        }
        Ok(None)
    }

    pub(crate) fn cache_open(
        &self,
        bucket: StorageBucketId,
        name: impl Into<StorageBucketCacheName>,
    ) -> Result<StorageBucketCacheId> {
        let connection = &self.connection;
        let key = bucket.get().to_be_bytes();
        let name = name.into();
        connection.execute(
            "INSERT INTO cache_instances(bucket_id, name) VALUES (?1, ?2)
             ON CONFLICT(bucket_id, name) DO NOTHING",
            params![key, name.to_database_key()],
        )?;
        let id = self
            .cache_named(bucket, &name)?
            .context("opened cache is missing")?;
        Ok(id)
    }

    pub(crate) fn cache_named(
        &self,
        bucket: StorageBucketId,
        name: impl Into<StorageBucketCacheName>,
    ) -> Result<Option<StorageBucketCacheId>> {
        let id: Option<i64> = self
            .connection
            .prepare_cached("SELECT id FROM cache_instances WHERE bucket_id = ?1 AND name = ?2")?
            .query_row(
                params![bucket.get().to_be_bytes(), name.into().to_database_key()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(id.map(|id| StorageBucketCacheId::from_raw(id as u64)))
    }

    pub(crate) fn cache_exists(
        &self,
        bucket: StorageBucketId,
        id: StorageBucketCacheId,
    ) -> Result<bool> {
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM cache_instances WHERE bucket_id = ?1 AND id = ?2)",
            params![bucket.get().to_be_bytes(), i64::try_from(id.get())?],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn cache_names(
        &self,
        bucket: StorageBucketId,
    ) -> Result<Vec<StorageBucketCacheName>> {
        let mut query = self.connection.prepare_cached(
            "SELECT name FROM cache_instances
             WHERE bucket_id = ?1 AND name IS NOT NULL ORDER BY id",
        )?;
        let mut rows = query.query([bucket.get().to_be_bytes()])?;
        let mut names = Vec::new();
        while let Some(row) = rows.next()? {
            names.push(StorageBucketCacheName::from_database_key(
                row.get_ref(0)?.as_blob()?,
            )?);
        }
        Ok(names)
    }

    pub(crate) fn cache_detach(&self, id: StorageBucketCacheId) -> Result<()> {
        self.connection.execute(
            "UPDATE cache_instances SET name = NULL WHERE id = ?1",
            [i64::try_from(id.get())?],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn cache_delete(&mut self, id: StorageBucketCacheId) -> Result<Vec<CacheBodyId>> {
        self.cache_detach(id)?;
        let mut retired = Vec::new();
        loop {
            let (page, more) = self.reap_instance(id)?;
            retired.extend(page);
            if !more {
                return Ok(retired);
            }
        }
    }

    /// The name has already been detached. Bound both the transaction and
    /// the work it can hand off to body reclamation, even for huge caches.
    pub(crate) fn reap_instance(
        &mut self,
        id: StorageBucketCacheId,
    ) -> Result<(Vec<CacheBodyId>, bool)> {
        let tx = self.connection.transaction()?;
        let key = i64::try_from(id.get())?;
        let retired = collect_body_ids(
            &tx,
            "DELETE FROM cache_entries WHERE id IN (
                SELECT e.id FROM cache_entries e JOIN cache_instances i ON i.id=e.cache_id
                WHERE i.id=?1 AND i.name IS NULL LIMIT 8
             ) RETURNING body_id",
            [key],
        )?;
        let more = retired.len() == 8;
        if !more {
            tx.execute(
                "DELETE FROM cache_instances WHERE id=?1 AND name IS NULL",
                [key],
            )?;
        }
        tx.commit()?;
        Ok((retired, more))
    }

    pub(crate) fn cache_delete_bucket(
        &mut self,
        bucket: StorageBucketId,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection.transaction()?;
        let bodies = delete_bucket_caches(&tx, bucket)?;
        tx.commit()?;
        Ok(bodies)
    }

    pub(crate) fn cache_usage(&self, bucket: StorageBucketId) -> Result<u64> {
        Ok(self
            .connection
            .prepare_cached(
                "SELECT coalesce(sum(usage_bytes), 0) FROM cache_instances
                 WHERE bucket_id = ?1 AND name IS NOT NULL",
            )?
            .query_row([bucket.get().to_be_bytes()], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(crate) fn total_usage(&self, buckets: &[StorageBucketId]) -> Result<u64> {
        buckets.iter().try_fold(0_u64, |sum, id| {
            Ok(sum.saturating_add(self.cache_usage(*id)?))
        })
    }

    pub(crate) fn cache_request_keys(
        &self,
        cache: StorageBucketCacheId,
    ) -> Result<Vec<super::super::CacheStorageRequest>> {
        let mut query = self.connection.prepare_cached(
            "SELECT request_url, request FROM cache_entries WHERE cache_id = ?1 ORDER BY position, id",
        )?;
        let mut rows = query.query([i64::try_from(cache.get())?])?;
        let mut keys = Vec::new();
        while let Some(row) = rows.next()? {
            keys.push(super::super::CacheStorageRequest {
                url: row.get(0)?,
                request: serde_json::from_slice(row.get_ref(1)?.as_blob()?)?,
            });
        }
        Ok(keys)
    }

    pub(crate) fn begin_cache_body(&self, bucket: StorageBucketId) -> Result<CacheBodyId> {
        let connection = &self.connection;
        let id = connection.query_row(
            "INSERT INTO cache_bodies(bucket_id) VALUES (?1) RETURNING id",
            [bucket.get().to_be_bytes()],
            |row| row.get(0),
        )?;
        Ok(CacheBodyId(id))
    }

    pub(crate) fn cache_body_length(&self, body: CacheBodyId) -> Result<u64> {
        Ok(self
            .connection
            .prepare_cached("SELECT byte_length FROM cache_bodies WHERE id = ?1")?
            .query_row([body.0], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(crate) fn append_cache_body(
        &mut self,
        body: CacheBodyId,
        chunks: impl Iterator<Item = impl AsRef<[u8]>>,
    ) -> Result<u64> {
        let connection = &mut self.connection;
        // Staged chunks cannot be observed by a cache reader. The FULL WAL
        // commit that publishes the entry also syncs its preceding chunks.
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        let result = (|| {
            let tx = connection.transaction()?;
            let mut offset: i64 = tx.query_row(
                "SELECT byte_length FROM cache_bodies WHERE id = ?1 AND state = 0",
                [body.0],
                |row| row.get(0),
            )?;
            {
                let mut insert = tx.prepare_cached(
                    "INSERT INTO cache_body_chunks(body_id, start, bytes) VALUES (?1, ?2, ?3)",
                )?;
                for chunk in chunks {
                    let chunk = chunk.as_ref();
                    for slice in chunk.chunks(CACHE_BODY_CHUNK_BYTES) {
                        insert.execute(params![body.0, offset, slice])?;
                        offset = offset
                            .checked_add(i64::try_from(slice.len())?)
                            .context("cache body is too large")?;
                    }
                }
            }
            tx.execute(
                "UPDATE cache_bodies SET byte_length = ?2 WHERE id = ?1",
                params![body.0, offset],
            )?;
            tx.commit()?;
            Ok(offset.try_into()?)
        })();
        connection.pragma_update(None, "synchronous", "FULL")?;
        result
    }

    /// The caller holds its bucket's shared quota reservation. Metadata is
    /// published only after the body is complete. A failed upsert leaves the
    /// previous entry and any existing reader of it intact.
    pub(crate) fn publish_cache_entries(
        &mut self,
        cache: StorageBucketCacheId,
        entries: &[StagedCacheEntry<'_>],
        replaced: impl IntoIterator<Item = i64>,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection.transaction()?;
        let mut position: i64 = tx.query_row(
            "SELECT coalesce(max(position), 0) + 1 FROM cache_entries WHERE cache_id = ?1",
            [i64::try_from(cache.get())?],
            |row| row.get(0),
        )?;
        let retired = delete_cache_entries_in_transaction(&tx, replaced)?;
        for entry in entries {
            Self::insert_cache_entry(&tx, entry, position)?;
            position = position
                .checked_add(1)
                .context("cache entry order exhausted")?;
        }
        tx.commit()?;
        Ok(retired)
    }

    pub(crate) fn publish_imported_cache_entry(
        &mut self,
        entry: StagedCacheEntry<'_>,
        position: u64,
    ) -> Result<Option<CacheBodyId>> {
        let position = i64::try_from(position)?;
        let tx = self.connection.transaction()?;
        let retired = tx.query_row(
            "DELETE FROM cache_entries WHERE cache_id = ?1 AND position = ?2 AND request_url = ?3 RETURNING body_id",
            params![i64::try_from(entry.cache.get())?, position, entry.url],
            |row| row.get(0),
        ).optional()?.map(CacheBodyId);
        Self::insert_cache_entry(&tx, &entry, position)?;
        tx.commit()?;
        Ok(retired)
    }

    fn insert_cache_entry(
        tx: &rusqlite::Transaction<'_>,
        entry: &StagedCacheEntry<'_>,
        position: i64,
    ) -> Result<()> {
        let request = serde_json::to_vec(entry.request)?;
        let response_head = serde_json::to_vec(entry.response_head)?;
        let state: i64 = tx.query_row(
            "SELECT state FROM cache_bodies WHERE id = ?1",
            [entry.body.0],
            |row| row.get(0),
        )?;
        ensure!(state == 0, "cache body has already been attached");
        tx.execute(
            "INSERT INTO cache_entries(cache_id, request_url, url_without_fragment, url_without_search,
                 request, response_head, body_id, usage_bytes, position)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![i64::try_from(entry.cache.get())?, entry.url, entry.url_without_fragment, entry.url_without_search,
                request, response_head, entry.body.0, i64::try_from(entry.usage_bytes)?, position],
        )?;
        Ok(())
    }

    pub(crate) fn delete_cache_entries(
        &mut self,
        entries: impl IntoIterator<Item = i64>,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection.transaction()?;
        let retired = delete_cache_entries_in_transaction(&tx, entries)?;
        tx.commit()?;
        Ok(retired)
    }

    /// One reclamation turn frees at most four chunks (1 MiB) per body.
    /// The parent remains retired until the final chunk has been removed.
    pub(crate) fn reap_body_step(&mut self, body: CacheBodyId) -> Result<bool> {
        let tx = self.connection.transaction()?;
        let count = tx.prepare_cached(
            "DELETE FROM cache_body_chunks WHERE body_id=?1
             AND EXISTS (SELECT 1 FROM cache_bodies WHERE id=?1 AND state != 1)
             AND start IN (SELECT start FROM cache_body_chunks WHERE body_id=?1 ORDER BY start LIMIT 4)"
        )?.execute([body.0])?;
        let more = count == 4;
        if !more {
            tx.prepare_cached("DELETE FROM cache_bodies WHERE id=?1 AND state!=1")?
                .execute([body.0])?;
        }
        tx.commit()?;
        Ok(more)
    }

    pub(crate) fn reap_cache_body(&mut self, body: CacheBodyId) -> Result<()> {
        while self.reap_body_step(body)? {}
        Ok(())
    }

    pub(crate) fn read_cache_body(
        &self,
        body: CacheBodyId,
        range: Range<usize>,
    ) -> Result<Vec<u8>> {
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = self.connection.prepare_cached(
            "SELECT start, bytes FROM cache_body_chunks
             WHERE body_id = ?1 AND start < ?3 AND start >= (
                 SELECT max(start) FROM cache_body_chunks WHERE body_id = ?1 AND start <= ?2
             ) ORDER BY start",
        )?;
        let mut rows = query.query(params![
            body.0,
            i64::try_from(range.start)?,
            i64::try_from(range.end)?
        ])?;
        let mut expected = range.start;
        let mut data = Vec::new();
        data.try_reserve_exact(range.len())?;
        while let Some(row) = rows.next()? {
            let start = usize::try_from(row.get::<_, i64>(0)?)?;
            let bytes = row.get_ref(1)?.as_blob()?;
            let begin = start.max(range.start);
            let end = (start + bytes.len()).min(range.end);
            ensure!(
                begin == expected && begin < end,
                "missing bytes in stored cache body"
            );
            data.extend_from_slice(&bytes[begin - start..end - start]);
            expected = end;
        }
        ensure!(expected == range.end, "missing bytes in stored cache body");
        Ok(data)
    }

    pub(crate) fn scan_cache_entries<T>(
        &self,
        cache: StorageBucketCacheId,
        url: Option<(&str, bool)>,
        mut select: impl FnMut(StoredCacheEntry) -> Result<Option<T>>,
        limit: usize,
    ) -> Result<Vec<T>> {
        let select_row = "SELECT id, request_url, request, response_head, body_id, usage_bytes,
            (SELECT byte_length FROM cache_bodies AS body WHERE body.id = cache_entries.body_id) AS body_length FROM cache_entries";
        let connection = &self.connection;
        let (mut query, key) = match url {
            None => (
                connection.prepare_cached(&format!(
                    "{select_row} WHERE cache_id = ?1 ORDER BY position, id"
                ))?,
                None,
            ),
            Some((url, ignore_search)) => {
                let column = if ignore_search {
                    "url_without_search"
                } else {
                    "url_without_fragment"
                };
                (
                    connection.prepare_cached(&format!(
                        "{select_row} WHERE cache_id = ?1 AND {column} = ?2 ORDER BY position, id"
                    ))?,
                    Some(url),
                )
            }
        };
        let mut rows = if let Some(key) = key {
            query.query(params![i64::try_from(cache.get())?, key])?
        } else {
            query.query([i64::try_from(cache.get())?])?
        };
        let mut results = Vec::new();
        while results.len() < limit
            && let Some(row) = rows.next()?
        {
            let request = serde_json::from_slice(row.get_ref(2)?.as_blob()?)?;
            let head = serde_json::from_slice(row.get_ref(3)?.as_blob()?)?;
            let entry = StoredCacheEntry {
                id: row.get(0)?,
                request_url: row.get(1)?,
                request,
                head,
                body: CacheBodyId(row.get(4)?),
                usage_bytes: row.get::<_, i64>(5)?.try_into()?,
                body_length: row.get::<_, i64>(6)?.try_into()?,
            };
            if let Some(result) = select(entry)? {
                results.push(result);
            }
        }
        Ok(results)
    }
}

fn delete_cache_entries_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    entries: impl IntoIterator<Item = i64>,
) -> Result<Vec<CacheBodyId>> {
    let mut delete =
        tx.prepare_cached("DELETE FROM cache_entries WHERE id = ?1 RETURNING body_id")?;
    let mut retired = Vec::new();
    for id in entries {
        if let Some(body) = delete.query_row([id], |row| row.get(0)).optional()? {
            retired.push(CacheBodyId(body));
        }
    }
    Ok(retired)
}

fn create_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(INSTANCE_SCHEMA)?;
    connection.execute_batch(SCHEMA)?;
    connection.execute_batch(ENTRY_SCHEMA)?;
    connection.execute_batch(ENTRY_TRIGGERS)?;
    Ok(())
}

#[derive(serde::Deserialize)]
struct CacheResponseMetadataV1 {
    response_type: FetchResponseType,
    url_list: Vec<String>,
    timing_allow_passed: bool,
    redirected: bool,
}

#[derive(serde::Deserialize)]
struct CacheResponseHeadV1 {
    metadata: CacheResponseMetadataV1,
    status: u16,
    status_text: String,
    headers: Vec<(String, Vec<u8>)>,
}

#[derive(serde::Deserialize)]
struct CacheRequestV1 {
    method: String,
    headers: Vec<(String, String)>,
}

fn migrate_cache_tables(connection: &Connection, postcard_entries: bool) -> Result<()> {
    connection.execute_batch(
        "DROP TRIGGER cache_entry_attached;
        DROP TRIGGER cache_entry_detached;
        DROP INDEX cache_entries_order;
        DROP INDEX cache_entries_search;
        DROP INDEX IF EXISTS cache_entries_url;
        DROP INDEX cache_detached;
        ALTER TABLE cache_instances RENAME TO cache_instances_legacy;
         ALTER TABLE cache_entries RENAME TO cache_entries_legacy;",
    )?;
    connection.execute_batch(INSTANCE_SCHEMA)?;
    {
        let mut read = connection
            .prepare("SELECT id, bucket_id, name, usage_bytes FROM cache_instances_legacy")?;
        let mut write = connection.prepare(
            "INSERT INTO cache_instances(id, bucket_id, name, usage_bytes) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let name = row
                .get::<_, Option<String>>(2)?
                .map(|name| StorageBucketCacheName::from(name).to_database_key());
            write.execute(params![
                row.get::<_, i64>(0)?,
                row.get_ref(1)?.as_blob()?,
                name,
                row.get::<_, i64>(3)?
            ])?;
        }
    }
    connection.execute_batch(ENTRY_SCHEMA)?;
    // Copy entries without attach/detach triggers so their committed body
    // states and bucket usage remain valid across the schema upgrade.
    connection.execute_batch("INSERT INTO cache_entries SELECT * FROM cache_entries_legacy;")?;
    if postcard_entries {
        let mut read =
            connection.prepare("SELECT id, request, response_head FROM cache_entries_legacy")?;
        let mut write = connection
            .prepare("UPDATE cache_entries SET request = ?2, response_head = ?3 WHERE id = ?1")?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let request: CacheRequestV1 = postcard::from_bytes(row.get_ref(1)?.as_blob()?)?;
            let request = StorageBucketCachedRequest {
                method: request.method,
                headers: request.headers,
                metadata: Default::default(),
            };
            let response: CacheResponseHeadV1 = postcard::from_bytes(row.get_ref(2)?.as_blob()?)?;
            let head = FetchResponseHead {
                body_is_null: matches!(response.status, 204 | 205 | 304),
                metadata: FetchResponseMetadata {
                    request_include_credentials: true,
                    response_type: response.metadata.response_type,
                    url_list: response
                        .metadata
                        .url_list
                        .into_iter()
                        .map(|url| url.parse())
                        .collect::<std::result::Result<_, _>>()?,
                    timing_allow_passed: response.metadata.timing_allow_passed,
                    redirected: response.metadata.redirected,
                    ..FetchResponseMetadata::default()
                },
                status: response.status,
                status_text: response.status_text,
                headers: response.headers,
            };
            write.execute(params![
                row.get::<_, i64>(0)?,
                serde_json::to_vec(&request)?,
                serde_json::to_vec(&head)?
            ])?;
        }
    }
    connection
        .execute_batch("DROP TABLE cache_entries_legacy; DROP TABLE cache_instances_legacy;")?;
    connection.execute_batch(ENTRY_TRIGGERS)?;
    Ok(())
}

pub(super) fn delete_bucket_caches(
    connection: &Connection,
    bucket: StorageBucketId,
) -> Result<Vec<CacheBodyId>> {
    let key = bucket.get().to_be_bytes();
    let bodies = collect_body_ids(
        connection,
        "SELECT body_id FROM cache_entries JOIN cache_instances AS cache
         ON cache.id = cache_id WHERE cache.bucket_id = ?1",
        [key],
    )?;
    connection.execute("DELETE FROM cache_instances WHERE bucket_id = ?1", [key])?;
    Ok(bodies)
}

fn collect_body_ids(
    connection: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<CacheBodyId>> {
    let mut statement = connection.prepare_cached(sql)?;
    let ids = statement.query_map(params, |row| row.get(0).map(CacheBodyId))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn reclaiming_a_large_body_yields_after_four_chunks() -> Result<()> {
    let mut db = CacheDatabase::open(moli_sqlite::open_private_memory(
        BucketDatabase::CONNECTION_OPTIONS,
    )?)?;
    let body = db.begin_cache_body(StorageBucketId::new(1).unwrap())?;
    db.append_cache_body(body, (0..10).map(|_| [1u8]))?;
    for (remaining, more) in [(6, true), (2, true), (0, false)] {
        assert_eq!(db.reap_body_step(body)?, more);
        let count: i64 =
            db.connection
                .query_row("SELECT count(*) FROM cache_body_chunks", [], |row| {
                    row.get(0)
                })?;
        assert_eq!(count, remaining);
    }
    assert!(db.cache_body_length(body).is_err());
    Ok(())
}
