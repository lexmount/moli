use super::{
    MemoryWebStorageArea, Result, SharedWebStorageStore, WEB_STORAGE_QUOTA_BYTES,
    sqlite::{Batch, ENTRIES_SCHEMA, encode, read_entries, sqlite_store},
    updated_storage_size,
};
use moli_sqlite::{
    DatabaseLifetime, OpenMode, RuntimeHandle,
    writeback::{WritebackClient, WritebackError, WritebackOwner, WritebackPolicy},
};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

const SESSION_WRITEBACK: WritebackPolicy = WritebackPolicy {
    delay: Duration::from_millis(100),
    early_commit_operations: Some(16),
};

#[cfg(any(test, feature = "test-support"))]
pub fn new_test_web_storage_store() -> SharedWebStorageStore {
    use moli_sqlite::Runtime;

    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    let runtime = RUNTIME
        .get_or_init(|| Runtime::new().expect("Web Storage test runtime"))
        .handle();
    let client = WritebackClient::deferred_in_memory(runtime, SESSION_WRITEBACK, initialize)
        .expect("Web Storage test database");
    sqlite_store(client, Some(SessionNamespace::new(Arc::default())))
}

/// A partition owns one ephemeral database for its top-level namespaces.
pub struct SqliteWebStorageNamespaces {
    owner: WritebackOwner<Batch>,
    ids: Arc<AtomicU64>,
}

impl SqliteWebStorageNamespaces {
    pub fn new(path: PathBuf, runtime: RuntimeHandle) -> Result<Self> {
        let owner = WritebackOwner::deferred(
            path,
            OpenMode::Create,
            DatabaseLifetime::Temporary,
            runtime,
            SESSION_WRITEBACK,
            initialize,
        )?;
        Ok(Self {
            owner,
            ids: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn create_store(&self) -> SharedWebStorageStore {
        sqlite_store(
            self.owner.client(),
            Some(SessionNamespace::new(self.ids.clone())),
        )
    }

    pub fn flush(&self) -> Result<()> {
        self.owner.client().flush()?;
        Ok(())
    }

    pub fn close(&self) -> Result<()> {
        self.owner.close()?;
        Ok(())
    }
}

type SnapshotResult = std::result::Result<(), WritebackError>;

struct SnapshotReceipt {
    receiver: Mutex<Option<mpsc::Receiver<SnapshotResult>>>,
    result: OnceLock<SnapshotResult>,
}

impl SnapshotReceipt {
    fn new(result: std::result::Result<mpsc::Receiver<SnapshotResult>, WritebackError>) -> Self {
        match result {
            Ok(receiver) => Self {
                receiver: Mutex::new(Some(receiver)),
                result: OnceLock::new(),
            },
            Err(error) => Self {
                receiver: Mutex::new(None),
                result: OnceLock::from(Err(error)),
            },
        }
    }

    fn wait(&self) -> SnapshotResult {
        self.result
            .get_or_init(|| {
                self.receiver
                    .lock()
                    .take()
                    .expect("snapshot receipt is consumed once")
                    .recv()
                    .map_err(|_| WritebackError::new("sessionStorage snapshot did not complete"))?
            })
            .clone()
    }
}

pub(super) struct SessionNamespace {
    pub(super) id: i64,
    ids: Arc<AtomicU64>,
    may_have_rows: AtomicBool,
    snapshot: Option<Arc<SnapshotReceipt>>,
}

impl SessionNamespace {
    fn new(ids: Arc<AtomicU64>) -> Self {
        let id = i64::try_from(ids.fetch_add(1, Ordering::Relaxed))
            .expect("sessionStorage namespace IDs exhausted");
        Self {
            id,
            ids,
            may_have_rows: AtomicBool::new(false),
            snapshot: None,
        }
    }

    pub(super) fn may_have_rows(&self) -> bool {
        self.may_have_rows.load(Ordering::Relaxed)
    }

    pub(super) fn note_mutation(&self) {
        self.may_have_rows.store(true, Ordering::Relaxed);
    }

    pub(super) fn wait_for_snapshot(&self) -> SnapshotResult {
        match &self.snapshot {
            Some(snapshot) => snapshot.wait(),
            None => Ok(()),
        }
    }

    pub(super) fn fresh(&self, client: &WritebackClient<Batch>) -> SharedWebStorageStore {
        sqlite_store(client.clone(), Some(Self::new(self.ids.clone())))
    }

    pub(super) fn snapshot(
        &self,
        client: &WritebackClient<Batch>,
        alias: Option<(&str, &str)>,
    ) -> SharedWebStorageStore {
        if !self.may_have_rows() {
            return self.fresh(client);
        }
        let mut namespace = Self::new(self.ids.clone());
        let source = self.id;
        let target = namespace.id;
        let previous = self.snapshot.clone();
        let alias = alias.map(|(old, new)| (old.to_owned(), new.to_owned()));
        let result = client.submit_after_writes(move |connection| {
            if let Some(previous) = previous {
                previous.wait()?;
            }
            clone_rows(connection, source, target, alias)
        });
        namespace.snapshot = Some(Arc::new(SnapshotReceipt::new(result)));
        namespace.note_mutation();
        sqlite_store(client.clone(), Some(namespace))
    }

    pub(super) fn retire(&self, client: &WritebackClient<Batch>) {
        if self.may_have_rows() {
            let _ = client.record(Batch::retire_namespace(self.id));
        }
    }
}

fn initialize(connection: &mut Connection) -> SnapshotResult {
    connection.pragma_update(None, "foreign_keys", true)?;
    // Session databases live in a partition's temporary directory.
    let tx = connection.transaction()?;
    tx.execute_batch(
        "CREATE TABLE areas(area_id INTEGER PRIMARY KEY);
         CREATE TABLE session_areas(
            namespace_id INTEGER NOT NULL,
            storage_key TEXT NOT NULL,
            area_id INTEGER NOT NULL REFERENCES areas(area_id) ON DELETE CASCADE,
            PRIMARY KEY(namespace_id, storage_key)
         ) WITHOUT ROWID;
         CREATE INDEX session_areas_by_contents ON session_areas(area_id);",
    )?;
    tx.execute_batch(ENTRIES_SCHEMA)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn clear_session_area(
    connection: &Connection,
    namespace_id: i64,
    key: &str,
) -> SnapshotResult {
    let removed = connection
        .query_row(
            "DELETE FROM session_areas WHERE namespace_id = ?1 AND storage_key = ?2 RETURNING area_id",
            params![namespace_id, key],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(area) = removed {
        connection.execute(
            "DELETE FROM areas WHERE area_id = ?1
             AND NOT EXISTS(SELECT 1 FROM session_areas WHERE area_id = ?1)",
            [area],
        )?;
    }
    Ok(())
}

pub(super) fn retire_namespace(connection: &Connection, namespace_id: i64) -> SnapshotResult {
    // Delete contents only when every remaining reference belongs to this
    // namespace. The foreign key drops the corresponding aliases.
    connection.execute(
        "DELETE FROM areas
         WHERE area_id IN (
             SELECT area_id FROM session_areas WHERE namespace_id = ?1
         )
         AND NOT EXISTS(
             SELECT 1 FROM session_areas AS retained WHERE retained.area_id = areas.area_id
             AND retained.namespace_id != ?1
         )",
        [namespace_id],
    )?;
    connection.execute(
        "DELETE FROM session_areas WHERE namespace_id = ?1",
        [namespace_id],
    )?;
    Ok(())
}

pub(super) fn session_area_id(
    connection: &Connection,
    namespace_id: i64,
    key: &str,
) -> std::result::Result<Option<i64>, WritebackError> {
    Ok(connection
        .query_row(
            "SELECT area_id FROM session_areas WHERE namespace_id = ?1 AND storage_key = ?2",
            params![namespace_id, key],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn session_area_for_write(
    connection: &Connection,
    namespace_id: i64,
    key: &str,
) -> std::result::Result<i64, WritebackError> {
    let old = session_area_id(connection, namespace_id, key)?;
    if let Some(area) = old {
        let shared = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_areas WHERE area_id = ?1 AND (namespace_id != ?2 OR storage_key != ?3))",
            params![area, namespace_id, key],
            |row| row.get::<_, bool>(0),
        )?;
        if !shared {
            return Ok(area);
        }
    }

    let area: i64 = connection.query_row(
        "INSERT INTO areas DEFAULT VALUES RETURNING area_id",
        [],
        |row| row.get(0),
    )?;
    if let Some(old) = old {
        connection.execute(
            "INSERT INTO entries(area_id, key, value)
             SELECT ?1, key, value FROM entries WHERE area_id = ?2",
            params![area, old],
        )?;
    }
    connection.execute(
        "INSERT INTO session_areas(namespace_id, storage_key, area_id) VALUES (?1, ?2, ?3)
         ON CONFLICT(namespace_id, storage_key) DO UPDATE SET area_id = excluded.area_id",
        params![namespace_id, key, area],
    )?;
    Ok(area)
}

fn merge_area(target: &mut MemoryWebStorageArea, source: MemoryWebStorageArea) {
    // Match the native per-key quota rule. Sorting keeps the behavior of the
    // old framed-opener copy if conflicting new-key entries already exist.
    let mut values: Vec<_> = source.values.into_iter().collect();
    values.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    for (key, value) in values {
        let size = updated_storage_size(target.size, &key, target.values.get(&key), &value);
        if size <= WEB_STORAGE_QUOTA_BYTES || size <= target.size {
            target.values.insert(key, value);
            target.size = size;
        }
    }
}

fn clone_rows(
    connection: &mut Connection,
    source: i64,
    target: i64,
    alias: Option<(String, String)>,
) -> SnapshotResult {
    let tx = connection.transaction()?;
    tx.execute(
        "INSERT INTO session_areas(namespace_id, storage_key, area_id)
         SELECT ?2, storage_key, area_id FROM session_areas WHERE namespace_id = ?1",
        params![source, target],
    )?;
    if let Some((old, new)) = alias
        && let Some(original) = session_area_id(&tx, source, &old)?
    {
        match session_area_id(&tx, target, &new)? {
            None => {
                tx.execute(
                    "INSERT INTO session_areas(namespace_id, storage_key, area_id) VALUES (?1, ?2, ?3)",
                    params![target, new, original],
                )?;
            }
            Some(current) if current != original => {
                let mut mapped = read_entries(&tx, current)?;
                merge_area(&mut mapped, read_entries(&tx, original)?);
                let area = session_area_for_write(&tx, target, &new)?;
                let mut statement = tx.prepare_cached(
                    "INSERT INTO entries(area_id, key, value) VALUES (?1, ?2, ?3)
                         ON CONFLICT(area_id, key) DO UPDATE SET value = excluded.value",
                )?;
                for (key, value) in mapped.values {
                    statement.execute(params![
                        area,
                        encode(key.as_units()),
                        encode(value.as_units())
                    ])?;
                }
            }
            Some(_) => {}
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_sqlite::Runtime;

    #[test]
    fn clone_sees_earlier_writes_and_survives_source_retirement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sessionstorage.sqlite");
        let runtime = Runtime::new()?;
        let database = SqliteWebStorageNamespaces::new(path.clone(), runtime.handle())?;
        let opener = database.create_store();
        let empty = database.create_store();
        database.flush()?;
        assert!(!path.exists());
        assert!(opener.try_set_item("a", "key", "at open")?);
        assert!(opener.try_set_item("b", "key", "another origin")?);
        let popup = opener.snapshot_session_namespace(None);
        assert!(opener.try_set_item("a", "key", "opener later")?);
        assert!(opener.try_set_item("c", "key", "written afterwards")?);
        drop(opener);

        assert_eq!(popup.get_item("a", "key").as_deref(), Some("at open"));
        assert_eq!(
            popup.get_item("b", "key").as_deref(),
            Some("another origin")
        );
        assert_eq!(popup.get_item("c", "key"), None);
        assert_eq!(empty.get_item("a", "key"), None);
        let child = popup.snapshot_session_namespace(None);
        assert!(popup.try_set_item("a", "key", "popup later")?);
        assert_eq!(child.get_item("a", "key").as_deref(), Some("at open"));
        drop(popup);
        drop(child);

        database.flush()?;
        let count = database.owner.client().query(|connection| {
            Ok(
                connection.query_row("SELECT count(*) FROM entries", [], |row| {
                    row.get::<_, i64>(0)
                })?,
            )
        })?;
        assert_eq!(count, 0);
        database.close()?;
        Ok(())
    }

    #[test]
    fn snapshot_replays_failed_edits_before_later_writes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let runtime = Runtime::new()?;
        let database = SqliteWebStorageNamespaces::new(
            dir.path().join("sessionstorage.sqlite"),
            runtime.handle(),
        )?;
        let opener = database.create_store();
        let unrelated = database.create_store();
        let _visible_opener_area = opener.lease_area("a")?;
        let client = database.owner.client();
        client.query(|connection| {
            connection.execute_batch(
                "CREATE TEMP TRIGGER fail_write BEFORE INSERT ON entries
                 BEGIN SELECT RAISE(FAIL, 'injected sessionStorage failure'); END;",
            )?;
            Ok(())
        })?;

        assert!(opener.try_set_item("a", "lost", "opener-visible")?);
        assert!(database.flush().is_err());
        assert_eq!(
            opener.get_item("a", "lost").as_deref(),
            Some("opener-visible")
        );
        client.query(|connection| {
            connection.execute_batch("DROP TRIGGER fail_write;")?;
            Ok(())
        })?;
        assert!(unrelated.try_set_item("b", "next", "committed")?);
        database.flush()?;

        let popup = opener.snapshot_session_namespace(None);
        assert!(opener.try_set_item("a", "lost", "after snapshot")?);
        assert_eq!(
            popup.get_item("a", "lost").as_deref(),
            Some("opener-visible")
        );
        assert_eq!(popup.get_item("b", "next"), None);
        Ok(())
    }

    #[test]
    fn retiring_a_namespace_discards_failed_writes_and_retries_the_deletion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let runtime = Runtime::new()?;
        let database = SqliteWebStorageNamespaces::new(
            dir.path().join("sessionstorage.sqlite"),
            runtime.handle(),
        )?;
        let retiring = database.create_store();
        assert!(retiring.try_set_item("a", "persisted", "old")?);
        database.flush()?;

        let client = database.owner.client();
        client.query(|connection| {
            connection.execute_batch(
                "CREATE TEMP TRIGGER fail_write BEFORE INSERT ON entries
                 BEGIN SELECT RAISE(FAIL, 'injected sessionStorage write failure'); END;
                 CREATE TEMP TRIGGER fail_retire BEFORE DELETE ON areas
                 BEGIN SELECT RAISE(FAIL, 'injected sessionStorage retirement failure'); END;",
            )?;
            Ok(())
        })?;
        assert!(retiring.try_set_item("a", "uncommitted", "still live")?);
        assert!(
            database
                .flush()
                .unwrap_err()
                .to_string()
                .contains("write failure")
        );
        drop(retiring);
        let retirement_error = database.flush().unwrap_err();
        assert!(
            retirement_error.to_string().contains("retirement failure"),
            "{retirement_error}"
        );

        client.query(|connection| {
            // Retirement must recover even while inserts continue to fail.
            connection.execute_batch("DROP TRIGGER fail_retire;")?;
            Ok(())
        })?;
        database.flush()?;
        let remaining = client.query(|connection| {
            Ok(connection.query_row(
                "SELECT (SELECT count(*) FROM entries) + (SELECT count(*) FROM session_areas)",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })?;
        assert_eq!(remaining, 0);
        Ok(())
    }

    #[test]
    fn cloned_areas_share_rows_until_the_first_write() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let runtime = Runtime::new()?;
        let database = SqliteWebStorageNamespaces::new(
            dir.path().join("sessionstorage.sqlite"),
            runtime.handle(),
        )?;
        let opener = database.create_store();
        assert!(opener.try_set_item("a", "key", "original")?);
        let popup = opener.snapshot_session_namespace(None);
        let counts = || {
            database.owner.client().query(|connection| {
                let aliases =
                    connection.query_row("SELECT count(*) FROM session_areas", [], |row| {
                        row.get::<_, i64>(0)
                    })?;
                let entries = connection.query_row("SELECT count(*) FROM entries", [], |row| {
                    row.get::<_, i64>(0)
                })?;
                Ok((aliases, entries))
            })
        };
        database.flush()?;
        assert_eq!(counts()?, (2, 1));
        assert!(popup.try_set_item("a", "key", "replacement")?);
        assert!(opener.try_set_item("a", "extra", "following write")?);
        database.flush()?;
        assert_eq!(counts()?, (2, 3));
        assert_eq!(opener.get_item("a", "key").as_deref(), Some("original"));
        assert_eq!(popup.get_item("a", "key").as_deref(), Some("replacement"));
        assert_eq!(popup.get_item("a", "extra"), None);
        drop(popup);
        database.flush()?;
        assert_eq!(counts()?, (1, 2));
        Ok(())
    }

    #[test]
    fn framed_opener_alias_does_not_change_the_source_area() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let runtime = Runtime::new()?;
        let database = SqliteWebStorageNamespaces::new(
            dir.path().join("sessionstorage.sqlite"),
            runtime.handle(),
        )?;
        let opener = database.create_store();
        assert!(opener.try_set_item("child", "key", "partitioned")?);
        assert!(opener.try_set_item("top", "already", "top-level value")?);
        let popup = opener.snapshot_session_namespace(Some(("child", "top")));
        assert_eq!(popup.get_item("top", "key").as_deref(), Some("partitioned"));
        assert_eq!(
            popup.get_item("top", "already").as_deref(),
            Some("top-level value")
        );
        assert_eq!(opener.get_item("top", "key"), None);
        Ok(())
    }
}
