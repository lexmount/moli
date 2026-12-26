//! CacheStorage owns its own file, connection and FIFO.

#[cfg(test)]
use super::BucketDatabase;
use super::{Connection, DatabaseLifetime};
use crate::buckets::{
    StorageBucketCacheId, StorageBucketCachedRequest, StorageBucketDurability, StorageBucketId,
};
use anyhow::{Context, Result, ensure};
use moli_fetch_types::FetchResponseHead;
use moli_sqlite::CommitSync;
use rusqlite::{OptionalExtension, params};
use std::ops::Range;

pub(crate) const CACHE_BODY_CHUNK_BYTES: usize = 256 * 1024;

pub(super) const SCHEMA: &str = "
CREATE TABLE cache_instances (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bucket_id BLOB NOT NULL CHECK(length(bucket_id) = 8),
    name TEXT,
    usage_bytes INTEGER NOT NULL DEFAULT 0 CHECK (usage_bytes >= 0),
    UNIQUE (bucket_id, name)
) STRICT;

CREATE INDEX cache_detached ON cache_instances(id) WHERE name IS NULL;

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

const CACHE_APPLICATION: i32 = 0x4d4c4341; // MLCA
const CACHE_VERSION: u32 = 1;

#[derive(Debug)]
pub(in crate::buckets) struct CacheDatabase {
    connection: Connection,
    lifetime: DatabaseLifetime,
    sync: CommitSync,
    abandoned_instance: i64,
    abandoned_body: i64,
    staged_at_open: i64,
}

impl CacheDatabase {
    pub(in crate::buckets) fn open(
        mut connection: Connection,
        lifetime: DatabaseLifetime,
    ) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let application: i32 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if version == 0 && application == 0 {
            let tx = connection.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "application_id", CACHE_APPLICATION)?;
            tx.pragma_update(None, "user_version", CACHE_VERSION)?;
            tx.commit()?;
        } else {
            ensure!(
                application == CACHE_APPLICATION,
                "invalid CacheStorage database"
            );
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
            lifetime,
            sync: CommitSync::Normal,
            abandoned_instance,
            abandoned_body,
            staged_at_open: abandoned_body,
        })
    }

    // The CacheStorage FIFO owns the connection. Select the level before
    // writing so an error never requires restoring a pragma after COMMIT.
    fn write(&mut self, sync: CommitSync) -> Result<&mut Connection> {
        if self.sync != sync {
            self.lifetime.set_commit_sync(&self.connection, sync)?;
            self.sync = sync;
        }
        Ok(&mut self.connection)
    }

    pub(in crate::buckets) fn close(self) -> Result<()> {
        self.connection.close().map_err(|(_, error)| error)?;
        Ok(())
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
                    "SELECT coalesce(max(id),0) FROM cache_bodies WHERE state!=1 AND id<=?1
                     AND (state=2 OR id<=?2)",
                )?
                .query_row([self.abandoned_body, self.staged_at_open], |row| row.get(0))?;
            self.abandoned_body = id - 1;
            if id > 0 {
                return Ok(Some(CacheLeaseKey::Body(CacheBodyId(id))));
            }
        }
        Ok(None)
    }

    pub(crate) fn cache_open(
        &mut self,
        bucket: StorageBucketId,
        name: &str,
    ) -> Result<StorageBucketCacheId> {
        // Even a conflicting INSERT ... DO NOTHING advances sqlite_sequence.
        // Look up first. No other writer can interleave on this connection.
        if let Some(id) = self.cache_named(bucket, name)? {
            return Ok(id);
        }
        let id = self
            .write(CommitSync::Normal)?
            .prepare_cached("INSERT INTO cache_instances(bucket_id, name) VALUES (?1, ?2)")?
            .insert(params![bucket.get().to_be_bytes(), name])?;
        Ok(StorageBucketCacheId::from_raw(id as u64))
    }

    pub(crate) fn cache_named(
        &self,
        bucket: StorageBucketId,
        name: &str,
    ) -> Result<Option<StorageBucketCacheId>> {
        let id: Option<i64> = self
            .connection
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
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM cache_instances WHERE bucket_id = ?1 AND id = ?2)",
            params![bucket.get().to_be_bytes(), i64::try_from(id.get())?],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn cache_names(&self, bucket: StorageBucketId) -> Result<Vec<String>> {
        let mut query = self.connection.prepare_cached(
            "SELECT name FROM cache_instances
             WHERE bucket_id = ?1 AND name IS NOT NULL ORDER BY name",
        )?;
        let names = query.query_map([bucket.get().to_be_bytes()], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn cache_detach(&mut self, id: StorageBucketCacheId) -> Result<()> {
        self.write(CommitSync::Normal)?.execute(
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
        let tx = self.write(CommitSync::Normal)?.transaction()?;
        let key = i64::try_from(id.get())?;
        let page = Self::reap_detached_page(&tx, key, 8)?;
        tx.commit()?;
        Ok(page)
    }

    /// The catalog has already revoked this identity. Even leased cache
    /// instances are stale, but outstanding body leases remain readable.
    pub(crate) fn reap_bucket_page(
        &mut self,
        bucket: StorageBucketId,
        has_reader: impl Fn(CacheBodyId) -> bool,
    ) -> Result<bool> {
        let tx = self.write(CommitSync::Normal)?.transaction()?;
        let key = tx
            .query_row(
                "UPDATE cache_instances SET name=NULL
             WHERE id=(SELECT id FROM cache_instances WHERE bucket_id=?1 LIMIT 1)
             RETURNING id",
                [bucket.get().to_be_bytes()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        let Some(key) = key else { return Ok(false) };
        let (mut retired, _) = Self::reap_detached_page(&tx, key, 512)?;
        // Coalesce small bodies with their page. Keep large bodies, reader
        // leases and failed reclamation on the incremental reaper's path.
        let mut budget = 1024 * 1024_i64;
        {
            let mut delete = tx.prepare_cached(
                "DELETE FROM cache_bodies WHERE id=?1 AND state=2 AND byte_length<=?2
                 RETURNING byte_length",
            )?;
            retired.retain(|&body| {
                if has_reader(body) {
                    return true;
                }
                match delete.query_row([body.0, budget], |row| row.get::<_, i64>(0)) {
                    Ok(bytes) => {
                        budget -= bytes;
                        false
                    }
                    Err(_) => true,
                }
            });
        }
        tx.commit()?;
        // The partial index is the backlog. Do not retain an in-memory list
        // proportional to the number of large bodies in a deleted bucket.
        // Never widen the eligibility of state=0 bodies created this session.
        if let Some(last) = retired.iter().map(|body| body.0).max() {
            self.abandoned_body = self.abandoned_body.max(last);
        }
        Ok(true)
    }

    fn reap_detached_page(
        tx: &Connection,
        key: i64,
        size: usize,
    ) -> Result<(Vec<CacheBodyId>, bool)> {
        let retired = collect_body_ids(
            tx,
            "DELETE FROM cache_entries WHERE id IN (
                SELECT e.id FROM cache_entries e JOIN cache_instances i ON i.id=e.cache_id
                WHERE i.id=?1 AND i.name IS NULL LIMIT ?2
             ) RETURNING body_id",
            params![key, i64::try_from(size)?],
        )?;
        let more = retired.len() == size;
        if !more {
            tx.execute(
                "DELETE FROM cache_instances WHERE id=?1 AND name IS NULL",
                [key],
            )?;
        }
        Ok((retired, more))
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
                request: decode_metadata(row, 1)?,
            });
        }
        Ok(keys)
    }

    pub(crate) fn cache_entry_usage(
        &self,
        cache: StorageBucketCacheId,
        url_without_fragment: &str,
    ) -> Result<u64> {
        Ok(self.connection.prepare_cached(
            "SELECT usage_bytes FROM cache_entries WHERE cache_id = ?1 AND url_without_fragment = ?2",
        )?.query_row(params![i64::try_from(cache.get())?, url_without_fragment], |row| row.get::<_, i64>(0))
            .optional()?.unwrap_or(0).try_into()?)
    }

    pub(crate) fn begin_cache_body(&mut self, bucket: StorageBucketId) -> Result<CacheBodyId> {
        let id = self
            .write(CommitSync::Normal)?
            .prepare_cached("INSERT INTO cache_bodies(bucket_id) VALUES (?1)")?
            .insert([bucket.get().to_be_bytes()])?;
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
        // A staged body is invisible. Its publication selects the bucket's
        // policy and a strict commit syncs all preceding chunks in this WAL.
        let tx = self.write(CommitSync::Normal)?.transaction()?;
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
    }

    /// The caller holds its bucket's shared quota reservation. Metadata is
    /// published only after the body is complete. A failed upsert leaves the
    /// previous entry and any existing reader of it intact.
    pub(crate) fn publish_cache_entry(
        &mut self,
        durability: StorageBucketDurability,
        entry: StagedCacheEntry<'_>,
    ) -> Result<Option<CacheBodyId>> {
        let sync = match durability {
            StorageBucketDurability::Relaxed => CommitSync::Normal,
            StorageBucketDurability::Strict => CommitSync::Full,
        };
        let tx = self.write(sync)?.transaction()?;
        let position: i64 = tx.query_row(
            "SELECT coalesce(max(position), 0) + 1 FROM cache_entries WHERE cache_id = ?1",
            [i64::try_from(entry.cache.get())?],
            |row| row.get(0),
        )?;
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
        let tx = self.write(CommitSync::Normal)?.transaction()?;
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

    /// One reclamation turn frees at most four chunks (1 MiB) per body.
    /// The parent remains retired until the final chunk has been removed.
    pub(crate) fn reap_body_step(&mut self, body: CacheBodyId) -> Result<bool> {
        let tx = self.write(CommitSync::Normal)?.transaction()?;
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

    #[cfg(any(test, feature = "test-support"))]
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

    pub(crate) fn scan_cache_entries(
        &self,
        cache: StorageBucketCacheId,
        url: Option<(&str, bool)>,
        matches: impl Fn(&StoredCacheEntry) -> bool,
        limit: usize,
    ) -> Result<Vec<StoredCacheEntry>> {
        let select_row = "SELECT id, request_url, request, response_head, body_id,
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
            let entry = StoredCacheEntry {
                id: row.get(0)?,
                request_url: row.get(1)?,
                request: decode_metadata(row, 2)?,
                head: decode_metadata(row, 3)?,
                body: CacheBodyId(row.get(4)?),
                body_length: row.get::<_, i64>(5)?.try_into()?,
            };
            if matches(&entry) {
                results.push(entry);
            }
        }
        Ok(results)
    }
}

fn decode_metadata<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> Result<T> {
    postcard::from_bytes(row.get_ref(column)?.as_blob()?)
        .inspect_err(|error| tracing::warn!(%error, "could not decode CacheStorage metadata"))
        .context("invalid CacheStorage metadata")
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
fn partition_journal_policy_survives_cache_appends_and_errors() -> Result<()> {
    use crate::{
        StorageService,
        buckets::{bucket_store, test_runtime},
    };
    for (lifetime, journal, normal, full) in [
        (DatabaseLifetime::Temporary, "memory", 0, 0),
        (DatabaseLifetime::Persistent, "wal", 1, 2),
    ] {
        let dir = tempfile::tempdir()?;
        let store = bucket_store(
            &dir.path().join("buckets.sqlite"),
            None,
            StorageService::in_memory_for_test(),
            test_runtime(),
            lifetime,
        );
        let check = move |connection: &Connection, level: i64| -> Result<()> {
            let actual = moli_sqlite::journal_settings_for_test(connection)?;
            assert_eq!(actual, (journal.to_owned(), level));
            Ok(())
        };
        let bucket = store.execute(move |catalog| {
            check(&catalog.database.connection, normal)?;
            Ok(catalog.open_bucket("site", "images")?.bucket_id())
        })?;
        store.cache.execute_blocking(None, move |cache| {
            let db = &mut cache.database;
            check(&db.connection, normal)?;
            let id = db.cache_open(bucket, "images")?;
            check(&db.connection, normal)?;
            let request = StorageBucketCachedRequest {
                method: "GET".into(),
                headers: Vec::new(),
            };
            let head = FetchResponseHead {
                metadata: Default::default(),
                status: 200,
                status_text: "OK".into(),
                headers: Vec::new(),
            };
            let url = "https://site.test/item";
            let entry = |body| StagedCacheEntry {
                cache: id,
                body,
                url,
                url_without_fragment: url,
                url_without_search: url,
                request: &request,
                response_head: &head,
                usage_bytes: 4,
            };
            for (durability, level) in [
                (StorageBucketDurability::Strict, full),
                (StorageBucketDurability::Relaxed, normal),
            ] {
                let body = db.begin_cache_body(bucket)?;
                check(&db.connection, normal)?;
                db.append_cache_body(body, std::iter::once(b"data"))?;
                check(&db.connection, normal)?;
                db.publish_cache_entry(durability, entry(body))?;
                check(&db.connection, level)?;
            }
            let replacement = db.begin_cache_body(bucket)?;
            let retired = db
                .publish_cache_entry(StorageBucketDurability::Strict, entry(replacement))?
                .unwrap();
            check(&db.connection, full)?;
            assert!(
                db.append_cache_body(replacement, std::iter::once(b"bad"))
                    .is_err()
            );
            check(&db.connection, normal)?;
            db.cache_detach(id)?;
            check(&db.connection, normal)?;
            assert!(!db.reap_body_step(retired)?);
            check(&db.connection, normal)?;
            while db.reap_bucket_page(bucket, |_| false)? {}
            check(&db.connection, normal)
        })?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn opening_an_existing_cache_keeps_the_autoincrement_sequence_unchanged() -> Result<()> {
    let mut db = CacheDatabase::open(
        moli_sqlite::open_private_memory(BucketDatabase::CONNECTION_OPTIONS)?,
        DatabaseLifetime::Temporary,
    )?;
    let bucket = StorageBucketId::new(1).unwrap();
    let first = db.cache_open(bucket, "first")?;
    for _ in 0..10 {
        assert_eq!(db.cache_open(bucket, "first")?, first);
    }
    assert_eq!(db.cache_open(bucket, "second")?.get(), first.get() + 1);
    Ok(())
}

#[test]
fn bucket_reaping_yields_and_does_not_collect_in_progress_writes() -> Result<()> {
    let mut db = CacheDatabase::open(
        moli_sqlite::open_private_memory(BucketDatabase::CONNECTION_OPTIONS)?,
        DatabaseLifetime::Temporary,
    )?;
    let bucket = StorageBucketId::new(1).unwrap();
    let other = StorageBucketId::new(2).unwrap();
    let staged = db.begin_cache_body(other)?;
    let instance = db.cache_open(bucket, "old")?;
    db.execute_cache_fault_sql(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i<1025)
         INSERT INTO cache_bodies(id,bucket_id) SELECT i,zeroblob(8) FROM n;
         INSERT INTO cache_entries(cache_id,request_url,url_without_fragment,url_without_search,
                                   request,response_head,body_id,usage_bytes,position)
         SELECT {},'u'||id,'u'||id,'u'||id,x'',x'',id,0,id FROM cache_bodies WHERE id>1;",
        instance.get(),
    ))?;
    let held = CacheBodyId(7);
    assert!(db.reap_bucket_page(bucket, |id| id == held)?);
    let remaining: i64 =
        db.connection
            .query_row("SELECT count(*) FROM cache_entries", [], |row| row.get(0))?;
    assert!(remaining > 0 && remaining < 1024);
    assert!(db.cache_names(bucket)?.is_empty());
    let live = db.cache_open(other, "unrelated")?;
    while db.reap_bucket_page(bucket, |id| id == held)? {}
    assert!(db.cache_exists(other, live)?);
    assert_eq!(
        db.next_abandoned()?,
        Some(crate::buckets::cache::CacheLeaseKey::Body(held))
    );
    assert_eq!(db.next_abandoned()?, None);
    assert_eq!(db.cache_body_length(staged)?, 0);
    assert_eq!(db.cache_body_length(held)?, 0);
    Ok(())
}

#[test]
fn reclaiming_a_large_body_yields_after_four_chunks() -> Result<()> {
    let mut db = CacheDatabase::open(
        moli_sqlite::open_private_memory(BucketDatabase::CONNECTION_OPTIONS)?,
        DatabaseLifetime::Temporary,
    )?;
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

// These columns are part of the on-disk contract. Changes to field order,
// enum tags or serde representations require an explicit schema decision.
#[test]
fn version_one_cache_metadata_has_a_stable_wire_format() -> Result<()> {
    use moli_fetch_types::{FetchResponseMetadata, FetchResponseType};
    assert_eq!(CACHE_VERSION, 1);
    let request = StorageBucketCachedRequest {
        method: "GET".into(),
        headers: vec![("x".into(), "v".into())],
    };
    let response = FetchResponseHead {
        metadata: FetchResponseMetadata {
            response_type: FetchResponseType::Opaque,
            url_list: vec!["https://a/".parse()?],
            timing_allow_passed: false,
            redirected: true,
        },
        status: 200,
        status_text: "OK".into(),
        headers: vec![("x".into(), vec![0x80, 0xff])],
    };
    const REQUEST: &[u8] = b"\x03GET\x01\x01x\x01v";
    const RESPONSE: &[u8] = b"\x04\x01\x0ahttps://a/\x00\x01\xc8\x01\x02OK\x01\x01x\x02\x80\xff";
    assert_eq!(postcard::to_allocvec(&request)?, REQUEST);
    assert_eq!(postcard::to_allocvec(&response)?, RESPONSE);
    assert_eq!(
        postcard::from_bytes::<StorageBucketCachedRequest>(REQUEST)?,
        request
    );
    assert_eq!(
        postcard::from_bytes::<FetchResponseHead>(RESPONSE)?,
        response
    );
    Ok(())
}
