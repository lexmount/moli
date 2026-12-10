//! Persistence for CacheStorage in the partition's bucket database.

use super::{BucketDatabase, Connection};
use crate::buckets::{StorageBucketCacheId, StorageBucketCachedRequest, StorageBucketId};
use anyhow::{Context, Result, ensure};
use moli_fetch_types::FetchResponseHead;
use rusqlite::{OptionalExtension, params};
use std::ops::Range;

pub(crate) const CACHE_BODY_CHUNK_BYTES: usize = 256 * 1024;

pub(super) const SCHEMA: &str = "
CREATE TABLE cache_instances (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bucket_id BLOB NOT NULL REFERENCES buckets(id) ON DELETE CASCADE,
    name TEXT,
    usage_bytes INTEGER NOT NULL DEFAULT 0 CHECK (usage_bytes >= 0),
    UNIQUE (bucket_id, name)
) STRICT;

CREATE TABLE cache_bodies (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bucket_id BLOB NOT NULL,
    byte_length INTEGER NOT NULL DEFAULT 0 CHECK (byte_length >= 0),
    state INTEGER NOT NULL DEFAULT 0 CHECK (state IN (0, 1, 2))
) STRICT;
CREATE INDEX cache_bodies_unreferenced ON cache_bodies(id) WHERE state != 1;
CREATE INDEX cache_bodies_staged ON cache_bodies(bucket_id) WHERE state = 0;

CREATE TABLE cache_body_chunks (
    body_id INTEGER NOT NULL REFERENCES cache_bodies(id) ON DELETE CASCADE,
    start INTEGER NOT NULL CHECK (start >= 0),
    bytes BLOB NOT NULL CHECK (length(bytes) BETWEEN 1 AND 262144),
    PRIMARY KEY (body_id, start)
) STRICT, WITHOUT ROWID;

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
    position INTEGER NOT NULL CHECK (position >= 0),
    UNIQUE (cache_id, url_without_fragment)
) STRICT;
CREATE INDEX cache_entries_order ON cache_entries(cache_id, position, id);
CREATE INDEX cache_entries_search ON cache_entries(cache_id, url_without_search, position, id);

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
}

impl BucketDatabase {
    #[cfg(test)]
    pub(crate) fn execute_cache_fault_sql(&self, sql: &str) -> Result<()> {
        self.connection()?.execute_batch(sql)?;
        Ok(())
    }

    pub(crate) fn needs_cache_import(&self) -> Result<bool> {
        Ok(self
            .connection()?
            .query_row("SELECT cache_imported = 0 FROM registry", [], |row| {
                row.get(0)
            })?)
    }

    pub(crate) fn finish_cache_import(&self) -> Result<()> {
        self.connection()?
            .execute("UPDATE registry SET cache_imported = 1", [])?;
        Ok(())
    }

    /// Staged writes and detached cache objects are process-local. Any rows for
    /// them left by an interrupted shutdown no longer have an owner.
    pub(crate) fn reap_abandoned_cache_storage(&mut self) -> Result<()> {
        let tx = self.connection_mut()?.transaction()?;
        tx.execute("DELETE FROM cache_instances WHERE name IS NULL", [])?;
        tx.execute("DELETE FROM cache_bodies WHERE state != 1", [])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn cache_open(
        &self,
        bucket: StorageBucketId,
        name: &str,
    ) -> Result<StorageBucketCacheId> {
        let connection = self.connection()?;
        let key = bucket.get().to_be_bytes();
        connection.execute(
            "INSERT INTO cache_instances(bucket_id, name) VALUES (?1, ?2)
             ON CONFLICT(bucket_id, name) DO NOTHING",
            params![key, name],
        )?;
        let id = self
            .cache_named(bucket, name)?
            .context("opened cache is missing")?;
        Ok(id)
    }

    pub(crate) fn cache_named(
        &self,
        bucket: StorageBucketId,
        name: &str,
    ) -> Result<Option<StorageBucketCacheId>> {
        let id: Option<i64> = self
            .connection()?
            .prepare_cached("SELECT id FROM cache_instances WHERE bucket_id = ?1 AND name = ?2")?
            .query_row(params![bucket.get().to_be_bytes(), name], |row| row.get(0))
            .optional()?;
        Ok(id.map(|id| StorageBucketCacheId::from_raw(id as u64)))
    }

    pub(crate) fn cache_exists(
        &self,
        bucket: StorageBucketId,
        id: StorageBucketCacheId,
    ) -> Result<bool> {
        Ok(self.connection()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM cache_instances WHERE bucket_id = ?1 AND id = ?2)",
            params![bucket.get().to_be_bytes(), i64::try_from(id.get())?],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn cache_names(&self, bucket: StorageBucketId) -> Result<Vec<String>> {
        let mut query = self.connection()?.prepare_cached(
            "SELECT name FROM cache_instances
             WHERE bucket_id = ?1 AND name IS NOT NULL ORDER BY name",
        )?;
        let names = query.query_map([bucket.get().to_be_bytes()], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn cache_detach(&self, id: StorageBucketCacheId) -> Result<()> {
        self.connection()?.execute(
            "UPDATE cache_instances SET name = NULL WHERE id = ?1",
            [i64::try_from(id.get())?],
        )?;
        Ok(())
    }

    pub(crate) fn cache_delete(&mut self, id: StorageBucketCacheId) -> Result<Vec<CacheBodyId>> {
        self.delete_cache(id, false)
    }

    pub(crate) fn cache_delete_detached(
        &mut self,
        id: StorageBucketCacheId,
    ) -> Result<Vec<CacheBodyId>> {
        self.delete_cache(id, true)
    }

    fn delete_cache(
        &mut self,
        id: StorageBucketCacheId,
        detached_only: bool,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection_mut()?.transaction()?;
        let bodies = collect_body_ids(
            &tx,
            "SELECT body_id FROM cache_entries JOIN cache_instances AS cache ON cache.id = cache_id
             WHERE cache_id = ?1 AND (NOT ?2 OR cache.name IS NULL)",
            params![i64::try_from(id.get())?, detached_only],
        )?;
        tx.execute(
            "DELETE FROM cache_instances WHERE id = ?1 AND (NOT ?2 OR name IS NULL)",
            params![i64::try_from(id.get())?, detached_only],
        )?;
        tx.commit()?;
        Ok(bodies)
    }

    pub(crate) fn cache_delete_bucket(
        &mut self,
        bucket: StorageBucketId,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection_mut()?.transaction()?;
        let bodies = delete_bucket_caches(&tx, bucket)?;
        tx.commit()?;
        Ok(bodies)
    }

    pub(crate) fn cache_usage(&self, bucket: StorageBucketId) -> Result<u64> {
        Ok(self
            .connection()?
            .prepare_cached(
                "SELECT coalesce(sum(usage_bytes), 0) FROM cache_instances
                 WHERE bucket_id = ?1 AND name IS NOT NULL",
            )?
            .query_row([bucket.get().to_be_bytes()], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(crate) fn cache_origin_usage(&self, storage_key: &str) -> Result<u64> {
        Ok(self
            .connection()?
            .prepare_cached(
                "SELECT coalesce(sum(cache.usage_bytes), 0) FROM cache_instances AS cache
             JOIN buckets ON buckets.id = cache.bucket_id
             WHERE buckets.storage_key = ?1 AND buckets.deleted = 0 AND cache.name IS NOT NULL",
            )?
            .query_row([storage_key], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(crate) fn cache_request_keys(
        &self,
        cache: StorageBucketCacheId,
    ) -> Result<Vec<super::super::CacheStorageRequest>> {
        let mut query = self.connection()?.prepare_cached(
            "SELECT request_url, request FROM cache_entries WHERE cache_id = ?1 ORDER BY position, id",
        )?;
        let mut rows = query.query([i64::try_from(cache.get())?])?;
        let mut keys = Vec::new();
        while let Some(row) = rows.next()? {
            keys.push(super::super::CacheStorageRequest {
                url: row.get(0)?,
                request: postcard::from_bytes(row.get_ref(1)?.as_blob()?)?,
            });
        }
        Ok(keys)
    }

    pub(crate) fn cache_entry_usage(
        &self,
        cache: StorageBucketCacheId,
        url_without_fragment: &str,
    ) -> Result<u64> {
        Ok(self.connection()?.prepare_cached(
            "SELECT usage_bytes FROM cache_entries WHERE cache_id = ?1 AND url_without_fragment = ?2",
        )?.query_row(params![i64::try_from(cache.get())?, url_without_fragment], |row| row.get::<_, i64>(0))
            .optional()?.unwrap_or(0).try_into()?)
    }

    pub(crate) fn begin_cache_body(&self, bucket: StorageBucketId) -> Result<CacheBodyId> {
        let connection = self.connection()?;
        let id = connection.query_row(
            "INSERT INTO cache_bodies(bucket_id) VALUES (?1) RETURNING id",
            [bucket.get().to_be_bytes()],
            |row| row.get(0),
        )?;
        Ok(CacheBodyId(id))
    }

    pub(crate) fn cache_body_length(&self, body: CacheBodyId) -> Result<u64> {
        Ok(self
            .connection()?
            .prepare_cached("SELECT byte_length FROM cache_bodies WHERE id = ?1")?
            .query_row([body.0], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(crate) fn append_cache_body(
        &mut self,
        body: CacheBodyId,
        chunks: impl Iterator<Item = impl AsRef<[u8]>>,
    ) -> Result<u64> {
        let connection = self.connection_mut()?;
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
    pub(crate) fn publish_cache_entry(
        &mut self,
        entry: StagedCacheEntry<'_>,
    ) -> Result<Option<CacheBodyId>> {
        let tx = self.connection_mut()?.transaction()?;
        let position = tx.query_row(
            "SELECT coalesce(max(position), 0) + 1 FROM cache_entries WHERE cache_id = ?1",
            [i64::try_from(entry.cache.get())?],
            |row| row.get(0),
        )?;
        Self::publish_cache_entry_at(tx, entry, position)
    }

    pub(crate) fn publish_imported_cache_entry(
        &mut self,
        entry: StagedCacheEntry<'_>,
        position: u64,
    ) -> Result<Option<CacheBodyId>> {
        let position = i64::try_from(position)?;
        let tx = self.connection_mut()?.transaction()?;
        Self::publish_cache_entry_at(tx, entry, position)
    }

    fn publish_cache_entry_at(
        tx: rusqlite::Transaction<'_>,
        entry: StagedCacheEntry<'_>,
        position: i64,
    ) -> Result<Option<CacheBodyId>> {
        let request = postcard::to_allocvec(entry.request)?;
        let response_head = postcard::to_allocvec(entry.response_head)?;
        let cache_id = i64::try_from(entry.cache.get())?;
        let old_body = tx
            .query_row(
                "DELETE FROM cache_entries WHERE cache_id = ?1 AND url_without_fragment = ?2
             RETURNING body_id",
                params![cache_id, entry.url_without_fragment],
                |row| row.get(0),
            )
            .optional()?
            .map(CacheBodyId);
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
            params![cache_id, entry.url, entry.url_without_fragment, entry.url_without_search,
                request, response_head, entry.body.0, i64::try_from(entry.usage_bytes)?, position],
        )?;
        tx.commit()?;
        Ok(old_body)
    }

    pub(crate) fn delete_cache_entries(
        &mut self,
        entries: impl IntoIterator<Item = i64>,
    ) -> Result<Vec<CacheBodyId>> {
        let tx = self.connection_mut()?.transaction()?;
        let mut retired = Vec::new();
        {
            let mut delete =
                tx.prepare_cached("DELETE FROM cache_entries WHERE id = ?1 RETURNING body_id")?;
            for id in entries {
                if let Some(body) = delete.query_row([id], |row| row.get(0)).optional()? {
                    retired.push(CacheBodyId(body));
                }
            }
        }
        tx.commit()?;
        Ok(retired)
    }

    pub(crate) fn reap_cache_body(&self, body: CacheBodyId) -> Result<()> {
        self.connection()?
            .prepare_cached("DELETE FROM cache_bodies WHERE id = ?1 AND state != 1")?
            .execute([body.0])?;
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
        let mut query = self.connection()?.prepare_cached(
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
        let select_row = "SELECT id, request_url, request, response_head, body_id,
            (SELECT byte_length FROM cache_bodies AS body WHERE body.id = cache_entries.body_id) AS body_length FROM cache_entries";
        let connection = self.connection()?;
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
            let request = postcard::from_bytes(row.get_ref(2)?.as_blob()?)?;
            let head = postcard::from_bytes(row.get_ref(3)?.as_blob()?)?;
            let entry = StoredCacheEntry {
                id: row.get(0)?,
                request_url: row.get(1)?,
                request,
                head,
                body: CacheBodyId(row.get(4)?),
                body_length: row.get::<_, i64>(5)?.try_into()?,
            };
            if let Some(result) = select(entry)? {
                results.push(result);
            }
        }
        Ok(results)
    }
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
