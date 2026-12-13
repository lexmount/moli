use std::ops::Range;

use moli_file_api::BlobData;

use super::*;

/// A request may roll back independently of its transaction, including reuse
/// of the same object IDs. Publish its changes only after RELEASE succeeds.
#[derive(Default)]
pub(super) struct StagedBlobs {
    pending: BTreeMap<i64, BlobData>,
    request: Vec<(i64, Option<BlobData>)>,
}

impl StagedBlobs {
    pub(super) fn stage(&mut self, id: i64, data: BlobData) {
        self.request.push((id, Some(data)));
    }

    pub(super) fn remove(&mut self, id: i64) {
        if self.pending.contains_key(&id) {
            self.request.push((id, None));
        }
    }

    pub(super) fn accept_request(&mut self) {
        for (id, data) in self.request.drain(..) {
            if let Some(data) = data {
                self.pending.insert(id, data);
            } else {
                self.pending.remove(&id);
            }
        }
    }

    pub(super) fn discard_request(&mut self) {
        self.request.clear();
    }

    pub(super) fn get(&self, id: i64) -> Option<&BlobData> {
        self.pending.get(&id)
    }

    pub(super) fn entries(&self) -> &BTreeMap<i64, BlobData> {
        &self.pending
    }

    pub(super) fn take_deferred(&mut self) -> std::collections::VecDeque<(i64, BlobData)> {
        self.pending
            .extract_if(.., |_, data| data.as_bytes().is_none() && !data.is_empty())
            .collect()
    }
}

impl Database {
    pub(super) fn sync_blob_refs(&mut self) -> Result<(), IndexedDbError> {
        // Releasing the last lease can free pages outside a web transaction.
        if let Some(owner) = self.owner.upgrade()
            && owner.sync_refs(&self.connection)?
            && self.committed.version != 0
        {
            self.committed_bytes = used_page_bytes(&self.connection)?;
            if let Some(charge) = &self.charge {
                charge.set(self.committed_bytes);
            }
        }
        Ok(())
    }

    /// The catalog calls this only on a fresh physical connection. A crash
    /// leaves no runtime references, and the deletion trigger owns payloads.
    pub(super) fn sweep_objects(&mut self) -> Result<(), IndexedDbError> {
        let removed = self.connection.execute(
            "DELETE FROM external_objects WHERE NOT EXISTS
                (SELECT 1 FROM record_objects r WHERE r.object_id=external_objects.object_id)",
            [],
        )?;
        if removed != 0 && self.committed.version != 0 {
            self.committed_bytes = used_page_bytes(&self.connection)?;
        }
        Ok(())
    }

    /// Preserve every allocator high-water mark for leased object rows.
    /// Only the logical database generation is replaced.
    pub(super) fn reset(&mut self) -> Result<[u8; 16], IndexedDbError> {
        self.rollback_for_close()?;
        let mut generation = [0; 16];
        moli_crypto::fill_secure_random(&mut generation)
            .map_err(|error| IndexedDbError::Io(error.to_string()))?;
        let identity = Arc::new(DatabaseIdentity {
            generation,
            ..self.identity.as_ref().clone()
        });
        let tx = self.connection.transaction()?;
        tx.execute_batch(
            "DELETE FROM record_objects;
             DELETE FROM record_chunks;
             DELETE FROM index_entries;
             DELETE FROM records;
             DELETE FROM indexes;
             DELETE FROM object_stores;",
        )?;
        tx.execute(
            "UPDATE database_metadata SET generation=?1, version=0, state='creating'
             WHERE singleton=1",
            [generation.as_slice()],
        )?;
        let metadata = schema::read_metadata(&tx)?;
        tx.commit()?;
        self.identity = identity;
        self.committed = metadata;
        self.committed_bytes = 0;
        let _ = self.trim_unused_pages();
        Ok(generation)
    }

    pub(super) fn trim_unused_pages(&self) -> Result<(), IndexedDbError> {
        let free: i64 = self
            .connection
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        let pages: i64 = self
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        if free >= 256 && free * 4 >= pages * 3 {
            // A single large vacuum can spill pages to the WAL just before
            // truncating them. Bound each step to a small working set.
            let mut statement = self.connection.prepare("PRAGMA incremental_vacuum(128)")?;
            loop {
                let mut rows = statement.query([])?;
                if rows.next()?.is_none() {
                    break;
                }
                while rows.next()?.is_some() {}
            }
            self.connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        }
        Ok(())
    }

    /// Validate chunk metadata and fetch only chunks intersecting the read.
    /// No row identifier or connection is borrowed by a returned Blob.
    pub(super) fn read_blob_range(
        &self,
        id: i64,
        expected: usize,
        range: Range<usize>,
    ) -> Result<Vec<u8>, IndexedDbError> {
        let size: Option<i64> = self
            .connection
            .query_row(
                "SELECT size FROM external_objects WHERE object_id=?1 AND kind IN ('blob','file')",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if size.and_then(|size| usize::try_from(size).ok()) != Some(expected) {
            return Err(corruption("IndexedDB Blob source changed"));
        }
        if range.start > range.end || range.end > expected {
            return Err(corruption("Invalid Blob read range"));
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(range.len())
            .map_err(|_| IndexedDbError::Io("Unable to allocate Blob read".into()))?;
        if range.is_empty() {
            return Ok(bytes);
        }
        // Our writer fills every chunk except the last. Seek directly to the
        // requested ordinals; a stream read must not rescan the whole body.
        let first = range.start / CHUNK_BYTES;
        let last = (range.end - 1) / CHUNK_BYTES;
        let count = expected.div_ceil(CHUNK_BYTES);
        let extra: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM blob_chunks WHERE object_id=?1 AND chunk_no>=?2)",
            rusqlite::params![id, count as i64],
            |row| row.get(0),
        )?;
        if extra {
            return Err(corruption("IndexedDB Blob has extra chunks"));
        }
        let mut statement = self.connection.prepare_cached("SELECT chunk_no, bytes FROM blob_chunks WHERE object_id=?1 AND chunk_no BETWEEN ?2 AND ?3 ORDER BY chunk_no")?;
        let mut rows = statement.query(rusqlite::params![id, first as i64, last as i64])?;
        let mut ordinal = first;
        while let Some(row) = rows.next()? {
            let chunk = row
                .get_ref(1)?
                .as_blob()
                .map_err(|_| corruption("Invalid Blob chunk"))?;
            let offset = ordinal * CHUNK_BYTES;
            let length = CHUNK_BYTES.min(expected - offset);
            if row.get::<_, i64>(0)? != ordinal as i64 || chunk.len() != length {
                return Err(corruption("Invalid Blob chunks"));
            }
            bytes.extend_from_slice(
                &chunk[range.start.saturating_sub(offset)..length.min(range.end - offset)],
            );
            ordinal += 1;
        }
        if ordinal != last + 1 {
            return Err(corruption("IndexedDB Blob is truncated"));
        }
        Ok(bytes)
    }
}
