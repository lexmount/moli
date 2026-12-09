use super::{
    Result, SharedWebStorageStore,
    sqlite::{self, Batch, create_sqlite_owner, encode, read_area, sqlite_store},
    store::merge_area,
};
use moli_sqlite::{
    OpenMode, RuntimeHandle,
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

/// A partition owns one ephemeral database for its top-level namespaces.
pub struct SqliteWebStorageNamespaces {
    owner: WritebackOwner<Batch>,
    ids: Arc<AtomicU64>,
}

impl SqliteWebStorageNamespaces {
    pub fn new(path: PathBuf, runtime: RuntimeHandle) -> Result<Self> {
        let owner = create_sqlite_owner(
            path,
            OpenMode::Create,
            runtime,
            WritebackPolicy {
                delay: Duration::from_millis(100),
                early_commit_operations: Some(16),
            },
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
    pub(super) prefix: String,
    ids: Arc<AtomicU64>,
    may_have_rows: AtomicBool,
    snapshot: Option<Arc<SnapshotReceipt>>,
}

impl SessionNamespace {
    fn new(ids: Arc<AtomicU64>) -> Self {
        let next = ids.fetch_add(1, Ordering::Relaxed);
        assert_ne!(next, u64::MAX, "sessionStorage namespace IDs exhausted");
        Self {
            prefix: format!("{next:016x}/"),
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
        let source = self.prefix.clone();
        let target_prefix = namespace.prefix.clone();
        let previous = self.snapshot.clone();
        let alias = alias.map(|(old, new)| (old.to_owned(), new.to_owned()));
        let result = client.submit_after_writes(move |connection| {
            if let Some(previous) = previous {
                previous.wait()?;
            }
            clone_rows(connection, &source, &target_prefix, alias)
        });
        namespace.snapshot = Some(Arc::new(SnapshotReceipt::new(result)));
        namespace.note_mutation();
        sqlite_store(client.clone(), Some(namespace))
    }

    pub(super) fn retire(&self, client: &WritebackClient<Batch>) {
        if self.may_have_rows() {
            let _ = client.record(Batch::retire_namespace(self.prefix.clone()));
        }
    }
}

fn upper_bound(prefix: &str) -> String {
    // All prefixes end in '/'; the first byte after the range is '0'.
    format!("{}0", &prefix[..prefix.len() - 1])
}

fn initialize(connection: &mut Connection) -> SnapshotResult {
    sqlite::initialize(connection)?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_areas(
            storage_key TEXT PRIMARY KEY,
            area_id INTEGER NOT NULL REFERENCES areas(area_id) ON DELETE CASCADE
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS session_areas_by_contents ON session_areas(area_id);",
    )?;
    Ok(())
}

pub(super) fn clear_session_area(connection: &Connection, key: &str) -> SnapshotResult {
    let removed = connection
        .query_row(
            "DELETE FROM session_areas WHERE storage_key = ?1 RETURNING area_id",
            [key],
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

pub(super) fn retire_namespace(connection: &Connection, prefix: &str) -> SnapshotResult {
    let upper = upper_bound(prefix);
    // Delete contents only when every remaining reference belongs to this
    // namespace. The foreign key drops the corresponding aliases.
    connection.execute(
        "DELETE FROM areas
         WHERE area_id IN (
             SELECT area_id FROM session_areas WHERE storage_key >= ?1 AND storage_key < ?2
         )
         AND NOT EXISTS(
             SELECT 1 FROM session_areas AS retained WHERE retained.area_id = areas.area_id
             AND (retained.storage_key < ?1 OR retained.storage_key >= ?2)
         )",
        params![prefix, upper],
    )?;
    connection.execute(
        "DELETE FROM session_areas WHERE storage_key >= ?1 AND storage_key < ?2",
        params![prefix, upper],
    )?;
    Ok(())
}

fn session_area_id(
    connection: &Connection,
    key: &str,
) -> std::result::Result<Option<i64>, WritebackError> {
    Ok(connection
        .query_row(
            "SELECT area_id FROM session_areas WHERE storage_key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn session_area_for_write(
    connection: &Connection,
    key: &str,
) -> std::result::Result<i64, WritebackError> {
    let old = session_area_id(connection, key)?;
    if let Some(area) = old {
        let shared = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_areas WHERE area_id = ?1 AND storage_key != ?2)",
            params![area, key],
            |row| row.get::<_, bool>(0),
        )?;
        if !shared {
            return Ok(area);
        }
    }

    // The inherited schema keeps a unique key on each physical area. Session
    // lookups use session_areas, leaving this identity independent of aliases.
    let area: i64 = connection.query_row(
        "INSERT INTO areas(storage_key) VALUES (lower(hex(randomblob(16)))) RETURNING area_id",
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
        "INSERT INTO session_areas(storage_key, area_id) VALUES (?1, ?2)
         ON CONFLICT(storage_key) DO UPDATE SET area_id = excluded.area_id",
        params![key, area],
    )?;
    Ok(area)
}

fn clone_rows(
    connection: &mut Connection,
    source: &str,
    target: &str,
    alias: Option<(String, String)>,
) -> SnapshotResult {
    let upper = upper_bound(source);
    let tx = connection.transaction()?;
    tx.execute(
        "INSERT INTO session_areas(storage_key, area_id)
         SELECT ?3 || substr(storage_key, length(?1) + 1), area_id
         FROM session_areas WHERE storage_key >= ?1 AND storage_key < ?2",
        params![source, upper, target],
    )?;
    if let Some((old, new)) = alias {
        let source_key = format!("{source}{old}");
        let target_key = format!("{target}{new}");
        if let Some(original) = session_area_id(&tx, &source_key)? {
            match session_area_id(&tx, &target_key)? {
                None => {
                    tx.execute(
                        "INSERT INTO session_areas(storage_key, area_id) VALUES (?1, ?2)",
                        params![target_key, original],
                    )?;
                }
                Some(current) if current != original => {
                    let source = read_area(&tx, &source_key, true)?;
                    let mut mapped = read_area(&tx, &target_key, true)?;
                    merge_area(&mut mapped, source);
                    let area = session_area_for_write(&tx, &target_key)?;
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
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{clone_session_storage_namespace, deep_clone_shared_web_storage_store};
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
        let popup = deep_clone_shared_web_storage_store(&opener);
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
        let child = deep_clone_shared_web_storage_store(&popup);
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

        let popup = deep_clone_shared_web_storage_store(&opener);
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
        let popup = deep_clone_shared_web_storage_store(&opener);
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
        let popup = clone_session_storage_namespace(&opener, Some(("child", "top")));
        assert_eq!(popup.get_item("top", "key").as_deref(), Some("partitioned"));
        assert_eq!(
            popup.get_item("top", "already").as_deref(),
            Some("top-level value")
        );
        assert_eq!(opener.get_item("top", "key"), None);
        Ok(())
    }
}
