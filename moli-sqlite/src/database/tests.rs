use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use crate::{Database, Runtime, RuntimeError};

type Failure = Box<dyn Error + Send + Sync>;
type TestDb = Database<Failure>;
const TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn admission_orders_clones_even_when_futures_are_ignored_or_polled_backwards() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let count = opens.clone();
    let db = TestDb::deferred(
        runtime.handle(),
        dir.path().join("db"),
        Default::default(),
        true,
        move |conn| {
            count.fetch_add(1, Ordering::SeqCst);
            conn.execute_batch("CREATE TEMP TABLE events(n INTEGER)")?;
            Ok(())
        },
    );
    let other = TestDb::deferred(
        runtime.handle(),
        dir.path().join("other"),
        Default::default(),
        true,
        |_| Ok(()),
    );
    let (started, running) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let first = db.execute(move |conn| {
        started.send(())?;
        wait.recv_timeout(TIMEOUT)?;
        conn.execute_batch("INSERT INTO events VALUES(1)")?;
        Ok(())
    });
    running.recv_timeout(TIMEOUT).unwrap();
    drop(db.clone().execute(|conn| {
        conn.execute_batch("INSERT INTO events VALUES(2)")?;
        Ok(())
    }));
    let (sent, received) = mpsc::channel();
    db.submit(
        Some(false),
        |conn| {
            conn.execute_batch("INSERT INTO events VALUES(3)")?;
            Ok(true)
        },
        move |result| sent.send(result).unwrap(),
    )
    .unwrap();
    let last = db.execute(|conn| {
        Ok(conn.query_row(
            "SELECT group_concat(n, '' ORDER BY rowid) FROM events",
            [],
            |row| row.get::<_, String>(0),
        )?)
    });
    assert_eq!(other.execute(|_| Ok(42)).await.unwrap(), 42);
    assert!(matches!(
        received.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    release.send(()).unwrap();
    assert_eq!(last.await.unwrap(), "123");
    assert!(received.recv_timeout(TIMEOUT).unwrap().unwrap());
    first.await.unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    db.close().unwrap();
}

#[test]
fn cold_initialization_rebuilds_once_only_for_sqlite_corruption() {
    use rusqlite::ffi;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    for code in [
        ffi::SQLITE_BUSY,
        ffi::SQLITE_FULL,
        ffi::SQLITE_IOERR,
        ffi::SQLITE_READONLY,
        ffi::SQLITE_CORRUPT,
    ] {
        let path = dir.path().join(code.to_string());
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        let db = TestDb::deferred(
            runtime.handle(),
            path.clone(),
            Default::default(),
            false,
            move |conn| {
                let attempt = count.fetch_add(1, Ordering::SeqCst);
                conn.execute_batch("CREATE TABLE sentinel(attempt INTEGER)")?;
                conn.execute("INSERT INTO sentinel VALUES(?1)", [attempt as i64])?;
                Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into())
            },
        );
        let result = db.execute_blocking(None::<()>, |_| panic!("failed state was published"));
        let error = result.unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<rusqlite::Error>()
                .unwrap()
                .sqlite_error()
                .unwrap()
                .extended_code
                .get(),
            code
        );
        db.close().unwrap();
        let expected = usize::from(code == ffi::SQLITE_CORRUPT);
        assert_eq!(attempts.load(Ordering::SeqCst), expected + 1);
        let db = rusqlite::Connection::open(path).unwrap();
        assert_eq!(
            db.query_row("SELECT attempt FROM sentinel", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            expected as i64
        );
    }
}

#[test]
fn missing_reads_and_close_stay_cold_and_failed_initialization_retries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new/db");
    let runtime = Runtime::new().unwrap();
    let cold = TestDb::deferred(
        runtime.handle(),
        path.clone(),
        Default::default(),
        false,
        |_| panic!("unexpected open"),
    );
    cold.drain().unwrap();
    assert_eq!(
        cold.execute_blocking(Some(7), |_| unreachable!()).unwrap(),
        7
    );
    cold.close_with(|_| panic!("unexpected maintenance"))
        .unwrap();
    assert!(!path.parent().unwrap().exists());
    let mut fail = true;
    let db = TestDb::deferred(
        runtime.handle(),
        path.clone(),
        Default::default(),
        true,
        move |conn| {
            if std::mem::take(&mut fail) {
                return Err("interrupted migration".into());
            }
            conn.execute_batch("CREATE TABLE t(n INTEGER)")?;
            Ok(())
        },
    );
    assert!(db.execute_blocking(None, |_| Ok(())).is_err());
    db.execute_blocking(None, |conn| {
        Ok(conn.execute_batch("INSERT INTO t VALUES(5)")?)
    })
    .unwrap();
    assert!(
        db.execute_blocking::<()>(None, |_| Err("query failed".into()))
            .is_err()
    );
    assert_eq!(
        db.execute_blocking(Some(0), |conn| Ok(conn.query_row(
            "SELECT n FROM t",
            [],
            |r| r.get::<_, i64>(0)
        )?))
        .unwrap(),
        5
    );
    assert!(db.close_with(|_| Err("maintenance".into())).is_err());
    assert!(db.execute_blocking(Some(0), |_| Ok(1)).is_err());
    let reopened = crate::open_disk(&path, crate::OpenMode::Existing, Default::default()).unwrap();
    assert_eq!(
        reopened
            .query_row("SELECT n FROM t", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
}

#[test]
fn close_seals_admission_then_drains_accepted_work_including_dropped_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let mut runtime = Runtime::new().unwrap();
    let db = TestDb::deferred(
        runtime.handle(),
        dir.path().join("db"),
        Default::default(),
        true,
        |_| Ok(()),
    );
    let (entered, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    drop(db.execute(move |_| {
        entered.send(())?;
        wait.recv_timeout(TIMEOUT)?;
        Ok(())
    }));
    started.recv_timeout(TIMEOUT).unwrap();
    let (reply, result) = mpsc::channel();
    db.submit(
        None,
        |conn| Ok(conn.execute_batch("CREATE TEMP TABLE done(n)")?),
        move |r| reply.send(r).unwrap(),
    )
    .unwrap();
    let owner = db.clone();
    let close = std::thread::spawn(move || {
        owner.close_with(move |conn| {
            assert!(result.try_recv().unwrap().is_ok());
            conn.execute_batch("DROP TABLE done")?;
            Ok(())
        })
    });
    let deadline = std::time::Instant::now() + TIMEOUT;
    while db.queue.tail.lock().is_some() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(matches!(
        db.submit(None, |_| Ok(()), |_| panic!("not admitted")),
        Err(RuntimeError::Closed)
    ));
    assert!(!close.is_finished());
    release.send(()).unwrap();
    close.join().unwrap().unwrap();
    db.close().unwrap();
    runtime.shutdown().unwrap();
}

#[tokio::test]
async fn a_panicking_operation_releases_waiters_and_never_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::new().unwrap();
    let db = TestDb::deferred(
        runtime.handle(),
        dir.path().join("db"),
        Default::default(),
        true,
        |_| Ok(()),
    );
    let panic = db.execute::<(), _>(|_| panic!("lost SQL state"));
    let next = db.execute::<(), _>(|_| panic!("must not reuse the connection"));
    assert!(matches!(
        panic.await.unwrap_err().downcast_ref::<RuntimeError>(),
        Some(RuntimeError::Task(_))
    ));
    assert!(matches!(
        next.await.unwrap_err().downcast_ref::<RuntimeError>(),
        Some(RuntimeError::Stopped)
    ));
    assert!(db.close().is_err());
}

#[test]
fn runtime_shutdown_joins_queued_mutations_without_their_receivers() {
    let dir = tempfile::tempdir().unwrap();
    let mut runtime = Runtime::new().unwrap();
    let db = TestDb::deferred(
        runtime.handle(),
        dir.path().join("db"),
        Default::default(),
        true,
        |_| Ok(()),
    );
    let other = db.clone();
    let (release, wait) = mpsc::channel();
    drop(db.execute(move |conn| {
        wait.recv_timeout(TIMEOUT)?;
        assert!(other.close().is_err());
        assert!(other.execute_blocking(None, |_| Ok(())).is_err());
        conn.execute_batch("CREATE TEMP TABLE t(n INTEGER)")?;
        Ok(())
    }));
    let (reply, result) = mpsc::channel();
    db.submit(
        None,
        |conn| Ok(conn.execute("INSERT INTO t VALUES(1)", [])?),
        move |r| reply.send(r).unwrap(),
    )
    .unwrap();
    release.send(()).unwrap();
    runtime.shutdown().unwrap();
    assert_eq!(result.try_recv().unwrap().unwrap(), 1);
    assert!(matches!(
        db.submit(None, |_| Ok(()), |_| unreachable!()),
        Err(RuntimeError::Closed)
    ));
}

#[tokio::test]
async fn stateful_database_retires_behind_accepted_commands_without_reopening() {
    let runtime = Runtime::new().unwrap();
    let db = Database::<RuntimeError, _>::from_state(runtime.handle(), Vec::new());
    let first = db.execute(|state| {
        state.push(1);
        Ok(())
    });
    drop(db.execute(|state| {
        state.push(2);
        Ok(())
    }));
    let retirement = db.retire(|state| {
        assert_eq!(state, [1, 2]);
        Ok(())
    });
    assert!(matches!(
        db.execute(|_| Ok(())).await,
        Err(RuntimeError::Closed)
    ));
    retirement.wait().await.unwrap();
    first.await.unwrap();
}

#[test]
fn maintenance_skips_an_existing_database_until_first_use() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cold.db");
    rusqlite::Connection::open(&path).unwrap().close().unwrap();
    let runtime = Runtime::new().unwrap();
    let db = TestDb::deferred(runtime.handle(), path, Default::default(), false, |_| {
        panic!("maintenance must not initialize an existing file")
    });
    let (send, receive) = mpsc::channel();
    db.maintain(
        |_| panic!("no open connection to inspect"),
        |_| panic!("no maintenance needed"),
        move |result| send.send(result).unwrap(),
    )
    .unwrap();
    receive.recv_timeout(TIMEOUT).unwrap().unwrap();
    db.close().unwrap();
}

#[test]
fn abandoned_retirement_still_runs_and_repeats_the_same_failure() {
    let runtime = Runtime::new().unwrap();
    let db = Database::<Failure, _>::from_state(runtime.handle(), ());
    let (release, gate) = mpsc::channel();
    let (send, done) = mpsc::channel();
    drop(db.retire(move |()| {
        gate.recv_timeout(TIMEOUT)?;
        send.send(())?;
        Err("final cleanup failed".into())
    }));
    let second = db.retire(|_| panic!("duplicate cleanup"));
    assert!(db.is_retiring());
    assert!(second.result().is_none());
    release.send(()).unwrap();
    done.recv_timeout(TIMEOUT).unwrap();
    for _ in 0..2 {
        let error = db.close_state(|_| panic!("duplicate cleanup")).unwrap_err();
        assert_eq!(error.to_string(), "final cleanup failed");
    }
    assert!(second.result().unwrap().is_err());
}
