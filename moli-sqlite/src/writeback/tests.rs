use super::*;
use crate::Runtime;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread,
};
use tokio::sync::oneshot;

#[derive(Default)]
struct Control {
    gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    fail: AtomicBool,
    attempts: AtomicUsize,
    attempted: Mutex<Option<oneshot::Sender<()>>>,
    commits: AtomicUsize,
    committed: Mutex<Option<oneshot::Sender<()>>>,
}
#[derive(Default)]
struct Batch {
    values: BTreeMap<i64, i64>,
    control: Option<Arc<Control>>,
}
impl Batch {
    fn put(key: i64, value: i64, control: &Arc<Control>) -> Self {
        Self {
            values: BTreeMap::from([(key, value)]),
            control: Some(control.clone()),
        }
    }
}
impl WriteBatch for Batch {
    fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    fn merge(&mut self, newer: Self) {
        self.values.extend(newer.values);
        self.control = newer.control.or(self.control.take());
    }
    fn write(&self, connection: &mut Connection) -> Result<()> {
        let control = self.control.as_ref().unwrap();
        control.attempts.fetch_add(1, Ordering::AcqRel);
        if let Some(attempted) = control.attempted.lock().take() {
            let _ = attempted.send(());
        }
        let gate = control.gate.lock().take();
        if let Some((started, release)) = gate {
            started.send(()).unwrap();
            release.recv().unwrap();
        }
        if control.fail.swap(false, Ordering::AcqRel) {
            return Err(WritebackError::new("injected failure"));
        }
        let tx = connection.transaction()?;
        for (key, value) in &self.values {
            tx.execute("INSERT INTO data VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",rusqlite::params![key,value])?;
        }
        tx.commit()?;
        control.commits.fetch_add(1, Ordering::AcqRel);
        if let Some(done) = control.committed.lock().take() {
            let _ = done.send(());
        }
        Ok(())
    }
}
fn initialize(connection: &mut Connection) -> Result<()> {
    connection.execute_batch("CREATE TABLE data(key INTEGER PRIMARY KEY,value INTEGER)")?;
    Ok(())
}
fn long_policy() -> WritebackPolicy {
    WritebackPolicy {
        delay: Duration::from_secs(3600),
        early_commit_operations: None,
    }
}
fn owner(runtime: &Runtime, path: PathBuf) -> WritebackOwner<Batch> {
    WritebackOwner::open(
        path,
        OpenMode::Create,
        runtime.handle(),
        long_policy(),
        initialize,
    )
    .unwrap()
}
fn value(client: &WritebackClient<Batch>, key: i64) -> i64 {
    client
        .query(move |connection| {
            Ok(connection.query_row("SELECT value FROM data WHERE key=?1", [key], |r| r.get(0))?)
        })
        .unwrap()
}

#[test]
fn an_unused_deferred_store_never_opens_even_when_flushed_or_closed() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("unused/store.sqlite");
    let runtime = Runtime::new().unwrap();
    let owner = WritebackOwner::<Batch>::deferred(
        path.clone(),
        OpenMode::Create,
        DatabaseLifetime::Persistent,
        runtime.handle(),
        long_policy(),
        |_| panic!("unused store must not initialize"),
    )
    .unwrap();
    let client = owner.client();
    client.ensure_open().unwrap();
    client.flush().unwrap();
    owner.close().unwrap();
    assert!(client.query(|_| Ok(())).is_err());
    assert!(!path.parent().unwrap().exists());
}

#[test]
fn concurrent_first_queries_initialize_one_reused_connection() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let initialized = Arc::new(AtomicUsize::new(0));
    let count = initialized.clone();
    let owner = WritebackOwner::<Batch>::deferred(
        root.path().join("first.sqlite"),
        OpenMode::Create,
        DatabaseLifetime::Persistent,
        runtime.handle(),
        long_policy(),
        move |connection| {
            count.fetch_add(1, Ordering::SeqCst);
            initialize(connection)?;
            // A temporary table identifies this connection, not just the file.
            connection.execute_batch(
                "CREATE TEMP TABLE session(value); INSERT INTO session VALUES (42)",
            )?;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(initialized.load(Ordering::SeqCst), 0);
    thread::scope(|scope| {
        for _ in 0..8 {
            let client = owner.client();
            scope.spawn(move || {
                assert_eq!(
                    client
                        .query(|connection| Ok(connection.query_row(
                            "SELECT value FROM session",
                            [],
                            |r| r.get::<_, i64>(0)
                        )?))
                        .unwrap(),
                    42
                );
            });
        }
    });
    assert_eq!(initialized.load(Ordering::SeqCst), 1);
    owner.close().unwrap();
}

#[test]
fn deferred_initialization_errors_reach_queries_flush_and_close() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let owner = WritebackOwner::<Batch>::deferred(
        root.path().join("broken.sqlite"),
        OpenMode::Create,
        DatabaseLifetime::Persistent,
        runtime.handle(),
        long_policy(),
        |_| Err(WritebackError::new("injected schema failure")),
    )
    .unwrap();
    let client = owner.client();
    client.flush().unwrap();
    for _ in 0..2 {
        assert_eq!(
            client
                .query::<()>(|_| panic!("query must not run"))
                .unwrap_err()
                .to_string(),
            "injected schema failure"
        );
    }
    assert_eq!(
        client.flush().unwrap_err().to_string(),
        "injected schema failure"
    );
    assert_eq!(
        owner.close().unwrap_err().to_string(),
        "injected schema failure"
    );
}

#[test]
fn retained_writes_survive_open_and_commit_failures_in_order() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let mut fail = true;
    let owner = WritebackOwner::<Batch>::deferred(
        root.path().join("retry.sqlite"),
        OpenMode::Create,
        DatabaseLifetime::Persistent,
        runtime.handle(),
        long_policy(),
        move |conn| {
            if std::mem::take(&mut fail) {
                return Err(WritebackError::new("temporary open error"));
            }
            initialize(conn)
        },
    )
    .unwrap();
    let client = owner.client();
    let control = Arc::new(Control::default());
    client.record(Batch::put(1, 1, &control)).unwrap();
    client.record(Batch::put(2, 2, &control)).unwrap();
    assert_eq!(
        client.flush().unwrap_err().to_string(),
        "temporary open error"
    );
    client.record(Batch::put(1, 3, &control)).unwrap();
    control.fail.store(true, Ordering::Release);
    let snapshot = client
        .submit_after_writes::<()>(|_| panic!("failed write must skip query"))
        .unwrap();
    assert_eq!(
        snapshot.recv().unwrap().unwrap_err().to_string(),
        "injected failure"
    );
    assert_eq!(control.commits.load(Ordering::Acquire), 0);

    // Ordinary reads do not replay writes. The next barrier retries both
    // batches together, with the newer value winning on the same key.
    client.query(|_| Ok(())).unwrap();
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    client.flush().unwrap();
    assert_eq!(control.commits.load(Ordering::Acquire), 1);
    assert_eq!(value(&client, 1), 3);
    assert_eq!(value(&client, 2), 2);
    owner.close().unwrap();
}

#[test]
fn a_first_write_opens_and_close_commits_without_a_query() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("write.sqlite");
    let runtime = Runtime::new().unwrap();
    let owner = WritebackOwner::<Batch>::deferred(
        path.clone(),
        OpenMode::Create,
        DatabaseLifetime::Persistent,
        runtime.handle(),
        long_policy(),
        initialize,
    )
    .unwrap();
    let control = Arc::new(Control::default());
    owner.client().record(Batch::put(1, 42, &control)).unwrap();
    assert!(!path.exists());
    owner.close().unwrap();
    let connection = Connection::open(path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT value FROM data WHERE key=1", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        42
    );
}

#[test]
fn an_in_flight_acknowledgement_cannot_clear_a_newer_batch_and_another_file_can_progress() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let first = owner(&runtime, root.path().join("first.sqlite"));
    let second = owner(&runtime, root.path().join("second.sqlite"));
    let control = Arc::new(Control::default());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    *control.gate.lock() = Some((started_tx, release_rx));
    let client = first.client();
    client.record(Batch::put(1, 10, &control)).unwrap();
    let receipt = client.submit_flush().unwrap();
    started_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    client.record(Batch::put(1, 20, &control)).unwrap();
    let other = Arc::new(Control::default());
    second.client().record(Batch::put(2, 42, &other)).unwrap();
    second.client().flush().unwrap();
    assert_eq!(value(&second.client(), 2), 42);
    release_tx.send(()).unwrap();
    receipt
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(value(&client, 1), 10);
    client.flush().unwrap();
    assert_eq!(value(&client, 1), 20);
    assert_eq!(control.commits.load(Ordering::Acquire), 2);
    first.close().unwrap();
    assert!(client.record(Batch::put(1, 99, &control)).is_err());
    second.client().record(Batch::put(2, 43, &other)).unwrap();
    second.close().unwrap();
}
#[test]
fn flush_retries_dirty_edits_even_without_new_changes() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let owner = owner(&runtime, root.path().join("failure.sqlite"));
    let client = owner.client();
    let control = Arc::new(Control::default());
    control.fail.store(true, Ordering::Release);
    client.record(Batch::put(1, 10, &control)).unwrap();
    assert!(client.flush().is_err());
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    client.flush().unwrap();
    assert_eq!(control.attempts.load(Ordering::Acquire), 2);
    assert_eq!(value(&client, 1), 10);
    client.record(Batch::put(2, 30, &control)).unwrap();
    client.flush().unwrap();
    assert_eq!(value(&client, 2), 30);
    assert_eq!(value(&client, 1), 10);
    let retained = client.clone();
    thread::spawn(move || owner.close().unwrap())
        .join()
        .unwrap();
    assert!(retained.query(|_| Ok(())).is_err());
}

#[test]
fn a_failed_in_flight_batch_does_not_discard_changes_accepted_during_the_commit() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let owner = owner(&runtime, root.path().join("failure-race.sqlite"));
    let client = owner.client();
    let control = Arc::new(Control::default());
    control.fail.store(true, Ordering::Release);
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    *control.gate.lock() = Some((started_tx, release_rx));
    client.record(Batch::put(1, 10, &control)).unwrap();
    let receipt = client.submit_flush().unwrap();
    started_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    client.record(Batch::put(2, 20, &control)).unwrap();
    release_tx.send(()).unwrap();
    assert!(
        receipt
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .is_err()
    );
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    client.flush().unwrap();
    assert_eq!(value(&client, 2), 20);
    assert_eq!(value(&client, 1), 10);
    assert_eq!(control.attempts.load(Ordering::Acquire), 2);
    assert_eq!(control.commits.load(Ordering::Acquire), 1);
    owner.close().unwrap();
}

#[test]
fn queued_flush_seals_its_preceding_edits() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let owner = owner(&runtime, root.path().join("flush-order.sqlite"));
    let client = owner.client();
    let control = Arc::new(Control::default());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let blocked_client = client.clone();
    let blocked = thread::spawn(move || {
        blocked_client.query(move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
    });
    started_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    client.record(Batch::put(1, 10, &control)).unwrap();
    let receipt = client.submit_flush().unwrap();
    client.record(Batch::put(2, 20, &control)).unwrap();
    release_tx.send(()).unwrap();
    blocked.join().unwrap().unwrap();
    receipt
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(value(&client, 1), 10);
    assert_eq!(
        client
            .query(|connection| {
                Ok(
                    connection.query_row("SELECT count(*) FROM data WHERE key=2", [], |row| {
                        row.get::<_, i64>(0)
                    })?,
                )
            })
            .unwrap(),
        0
    );
    assert_eq!(control.commits.load(Ordering::Acquire), 1);
    owner.close().unwrap();
    assert_eq!(control.commits.load(Ordering::Acquire), 2);
}
fn virtual_client(
    runtime: &Runtime,
    policy: WritebackPolicy,
) -> (WritebackClient<Batch>, tokio::task::JoinHandle<Result<()>>) {
    let mut connection = Connection::open_in_memory().unwrap();
    initialize(&mut connection).unwrap();
    let mut connection = Some(connection);
    let (client, receiver) =
        WritebackClient::pair(runtime.handle(), move || Ok(connection.take().unwrap()));
    let shared = client.shared.clone();
    let task = tokio::spawn(async move { run_timer(&shared, receiver, policy).await });
    (client, task)
}
#[tokio::test(start_paused = true)]
async fn the_first_dirty_deadline_is_not_extended_by_later_writes() {
    let runtime = Runtime::new().unwrap();
    let (client, task) = virtual_client(
        &runtime,
        WritebackPolicy {
            delay: Duration::from_secs(5),
            early_commit_operations: None,
        },
    );
    let control = Arc::new(Control::default());
    let (done_tx, done_rx) = oneshot::channel();
    *control.committed.lock() = Some(done_tx);
    client.record(Batch::put(1, 10, &control)).unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(2500)).await;
    client.record(Batch::put(1, 20, &control)).unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(2499)).await;
    tokio::task::yield_now().await;
    assert_eq!(control.commits.load(Ordering::Acquire), 0);
    tokio::time::advance(Duration::from_millis(1)).await;
    done_rx.await.unwrap();
    assert_eq!(control.commits.load(Ordering::Acquire), 1);
    client.request_close();
    task.await.unwrap().unwrap();
}
#[tokio::test(start_paused = true)]
async fn early_commit_counts_accepted_operations_even_when_the_same_key_is_coalesced() {
    let runtime = Runtime::new().unwrap();
    let (client, task) = virtual_client(
        &runtime,
        WritebackPolicy {
            delay: Duration::from_secs(30),
            early_commit_operations: Some(512),
        },
    );
    let control = Arc::new(Control::default());
    let (done_tx, done_rx) = oneshot::channel();
    *control.committed.lock() = Some(done_tx);
    let start = tokio::time::Instant::now();
    for value in 0..512 {
        client.record(Batch::put(1, value, &control)).unwrap();
    }
    assert_eq!(client.shared.pending.lock().batch.values.len(), 1);
    done_rx.await.unwrap();
    assert_eq!(tokio::time::Instant::now(), start);
    client.request_close();
    task.await.unwrap().unwrap();
}

async fn barrier(client: &WritebackClient<Batch>) {
    client.shared.database.execute(|_| Ok(())).await.unwrap();
}
fn next_attempt(control: &Control) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    *control.attempted.lock() = Some(tx);
    rx
}
fn prevent_time_auto_advance() -> tokio::task::JoinHandle<()> {
    // Blocking SQL runs on another runtime. Keep virtual time under the test's
    // control while awaiting those workers, instead of skipping normal deadlines.
    tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    })
}

#[tokio::test(start_paused = true)]
async fn a_retained_failure_does_not_rearm_idle_timers_or_shorten_new_dirty_delay() {
    let awake = prevent_time_auto_advance();
    let runtime = Runtime::new().unwrap();
    let (client, task) = virtual_client(
        &runtime,
        WritebackPolicy {
            delay: Duration::from_secs(5),
            early_commit_operations: None,
        },
    );
    let control = Arc::new(Control::default());
    control.fail.store(true, Ordering::Release);
    let attempted = next_attempt(&control);
    client.record(Batch::put(1, 10, &control)).unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(5)).await;
    attempted.await.unwrap();
    barrier(&client).await;
    assert!(
        client
            .shared
            .database
            .execute(|writer| Ok(writer.retained.is_some()))
            .await
            .unwrap()
    );
    tokio::time::advance(Duration::from_secs(3600)).await;
    barrier(&client).await;
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    client.record(Batch::put(2, 20, &control)).unwrap();
    barrier(&client).await;
    let attempted = next_attempt(&control);
    tokio::time::advance(Duration::from_millis(4999)).await;
    barrier(&client).await;
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    tokio::time::advance(Duration::from_millis(1)).await;
    attempted.await.unwrap();
    barrier(&client).await;
    assert_eq!(control.commits.load(Ordering::Acquire), 1);
    client.request_close();
    task.await.unwrap().unwrap();
    awake.abort();
}

#[tokio::test(start_paused = true)]
async fn a_failed_early_commit_resets_its_operation_count_and_allows_the_next_batch() {
    let awake = prevent_time_auto_advance();
    let runtime = Runtime::new().unwrap();
    let (client, task) = virtual_client(
        &runtime,
        WritebackPolicy {
            delay: Duration::from_secs(30),
            early_commit_operations: Some(512),
        },
    );
    let control = Arc::new(Control::default());
    control.fail.store(true, Ordering::Release);
    let attempted = next_attempt(&control);
    for value in 0..512 {
        client.record(Batch::put(1, value, &control)).unwrap();
    }
    attempted.await.unwrap();
    barrier(&client).await;
    assert!(
        client
            .shared
            .database
            .execute(|writer| Ok(writer.retained.is_some()))
            .await
            .unwrap()
    );
    for value in 0..511 {
        client.record(Batch::put(2, value, &control)).unwrap();
    }
    barrier(&client).await;
    assert_eq!(control.attempts.load(Ordering::Acquire), 1);
    let attempted = next_attempt(&control);
    let now = tokio::time::Instant::now();
    client.record(Batch::put(2, 511, &control)).unwrap();
    attempted.await.unwrap();
    barrier(&client).await;
    assert_eq!(tokio::time::Instant::now(), now);
    assert_eq!(control.attempts.load(Ordering::Acquire), 2);
    client.request_close();
    task.await.unwrap().unwrap();
    awake.abort();
}

#[tokio::test(start_paused = true)]
async fn close_retries_a_failed_early_commit_and_reports_a_persistent_failure() {
    let awake = prevent_time_auto_advance();
    let runtime = Runtime::new().unwrap();
    let (client, task) = virtual_client(
        &runtime,
        WritebackPolicy {
            delay: Duration::from_secs(30),
            early_commit_operations: Some(1),
        },
    );
    let control = Arc::new(Control::default());
    control.fail.store(true, Ordering::Release);
    let attempted = next_attempt(&control);
    client.record(Batch::put(1, 10, &control)).unwrap();
    attempted.await.unwrap();
    barrier(&client).await;
    control.fail.store(true, Ordering::Release);
    client.request_close();
    assert!(task.await.unwrap().is_err());
    assert_eq!(control.attempts.load(Ordering::Acquire), 2);
    awake.abort();
}

#[test]
fn ordered_query_seals_only_preceding_edits_even_when_an_earlier_query_is_blocked() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let owner = owner(&runtime, root.path().join("snapshot-order.sqlite"));
    let client = owner.client();
    let control = Arc::new(Control::default());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let blocked = client
        .submit(false, move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
    started_rx.recv_timeout(Duration::from_secs(10)).unwrap();

    client.record(Batch::put(1, 10, &control)).unwrap();
    let snapshot = client
        .submit_after_writes(|connection| {
            Ok(
                connection.query_row("SELECT value FROM data WHERE key=1", [], |row| {
                    row.get::<_, i64>(0)
                })?,
            )
        })
        .unwrap();
    client.record(Batch::put(1, 20, &control)).unwrap();
    release_tx.send(()).unwrap();
    blocked
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(
        snapshot
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap(),
        10
    );
    client.flush().unwrap();
    assert_eq!(value(&client, 1), 20);
}

#[test]
fn abandoned_snapshot_and_later_edits_are_ordered_before_close() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let path = root.path().join("abandoned.sqlite");
    let owner = owner(&runtime, path.clone());
    let control = Arc::new(Control::default());
    let client = owner.client();
    client.record(Batch::put(1, 10, &control)).unwrap();
    drop(
        client
            .submit_after_writes(|connection| {
                connection
                    .execute_batch("CREATE TABLE snapshot AS SELECT value FROM data WHERE key=1")?;
                Ok(())
            })
            .unwrap(),
    );
    client.record(Batch::put(1, 20, &control)).unwrap();
    owner.close().unwrap();
    assert!(client.query(|_| Ok(())).is_err());
    let reopened = Connection::open(path).unwrap();
    let values: (i64, i64) = reopened
        .query_row(
            "SELECT snapshot.value, data.value FROM snapshot, data WHERE data.key=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(values, (10, 20));
}
