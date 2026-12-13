use super::*;
use std::sync::{Barrier, atomic::AtomicUsize};

#[test]
fn database_fifo_drains_without_consuming_its_completions() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "fifo", Location::Memory);
    let held = hold_database(&client);
    let (sender, receiver) = mpsc::channel();
    for value in 0..32 {
        let sender = sender.clone();
        client
            .owner
            .submit(
                move |owner| {
                    let config = owner.config;
                    let entry = owner.entry()?;
                    entry.connect(config)?;
                    let result: i64 = entry
                        .database
                        .as_ref()
                        .unwrap()
                        .lock()
                        .connection
                        .query_row("SELECT ?1", [value], |row| row.get(0))?;
                    Ok(result)
                },
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .unwrap();
    }
    drop(sender);
    drop(held);
    service.shutdown().unwrap();
    let values = receiver.into_iter().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(values, (0..32).collect::<Vec<_>>());
}

#[test]
fn another_database_runs_while_a_blocking_command_waits() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let slow = open(&service, "slow", Location::Memory);
    let fast = open(&service, "fast", Location::Memory);
    let held = hold_database(&slow);
    with_database(&fast, |database| {
        let value: i64 = database
            .connection
            .query_row("SELECT 42", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 42);
    });
    drop(held);
}

#[test]
fn logical_connection_registration_follows_accepted_commands() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "register-fifo", Location::Memory);
    let held = hold_database(&client);
    let (sender, receiver) = mpsc::channel();
    client
        .open_connection(Arc::new(|| {}), move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    assert!(!client.has_open_connections());
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(held);
    let CommandResult::Connection(connection) = receive(&receiver).result.unwrap() else {
        panic!("connection receipt");
    };
    assert!(client.has_open_connections());
    assert!(!connection.is_closed());
}

#[test]
fn a_failed_blocking_task_rejects_queued_work_without_replay_and_other_databases_continue() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "failed", Location::Memory);
    initialize(&client);
    let connection = client.open_connection_for_test(Arc::new(|| {})).unwrap();
    let other = open(&service, "survivor", Location::Memory);
    let held = hold_database(&client);
    let (failed, running_completion) = mpsc::channel();
    client
        .owner
        .submit::<()>(
            |owner| {
                assert!(owner.entry()?.database.is_some());
                panic!("injected database command panic");
            },
            move |result| {
                let _ = failed.send(result);
            },
        )
        .unwrap();
    let (sender, receiver) = mpsc::channel();
    let executed = Arc::new(AtomicUsize::new(0));
    for _ in 0..3 {
        let count = executed.clone();
        let sender = sender.clone();
        client
            .owner
            .submit(
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                },
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .unwrap();
    }
    drop(sender);
    drop(held);
    assert!(matches!(
        running_completion
            .recv_timeout(Duration::from_secs(10))
            .unwrap(),
        Err(IndexedDbError::Io(_))
    ));
    for _ in 0..3 {
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
            Err(IndexedDbError::Io(_))
        ));
    }
    assert!(matches!(
        receiver.recv_timeout(Duration::from_secs(10)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert_eq!(executed.load(Ordering::Relaxed), 0);
    assert!(client.is_retired());
    assert!(connection.is_forced_closed());
    with_database(&other, |database| {
        let value: i64 = database
            .connection
            .query_row("SELECT 7", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 7);
    });
    assert!(service.shutdown().is_err());
}

#[test]
fn lost_executor_slot_settles_admitted_commands_and_retires_the_generation() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "lost-slot", Location::Memory);
    initialize(&client);
    let connection = client.open_connection_for_test(Arc::new(|| {})).unwrap();
    let held = hold_database(&client);
    client.owner.lose_executor_slot();
    let (send, results) = mpsc::channel();
    for _ in 0..3 {
        let reply = send.clone();
        client
            .owner
            .submit::<()>(
                |_| panic!("lost generation must not execute queued commands"),
                move |result| reply.send(result).unwrap(),
            )
            .unwrap();
    }
    drop(send);
    drop(held);
    for _ in 0..3 {
        assert!(matches!(
            results.recv_timeout(Duration::from_secs(10)).unwrap(),
            Err(IndexedDbError::Io(_))
        ));
    }
    assert!(client.is_retired());
    assert!(connection.is_forced_closed());
    assert!(service.shutdown().is_err());
}

#[test]
fn lost_slot_cleanup_yields_to_other_databases_and_precedes_retirement() {
    // Let the test pause both payload destruction and the error callback.
    // Dropping the release sender also unblocks cleanup on test failure.
    struct PauseOnDrop(mpsc::Sender<mpsc::Sender<()>>);
    impl Drop for PauseOnDrop {
        fn drop(&mut self) {
            let (release, wait) = mpsc::channel();
            if self.0.send(release).is_ok() {
                let _ = wait.recv();
            }
        }
    }

    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "lost", Location::Memory);
    let other = open(&service, "independent", Location::Memory);
    let held = hold_database(&client);
    client.owner.lose_executor_slot();
    let (entered, paused) = mpsc::channel();
    let payload = PauseOnDrop(entered.clone());
    let (send, results) = mpsc::channel();
    client
        .owner
        .submit(
            move |_| {
                drop(payload);
                Ok(())
            },
            move |result| {
                let _ = send.send(result);
                drop(PauseOnDrop(entered));
            },
        )
        .unwrap();
    let retirement = client.owner.stop();
    drop(held);

    for _ in 0..2 {
        let release = paused.recv_timeout(Duration::from_secs(10)).unwrap();
        with_database(&other, |database| {
            database.connection.execute_batch("SELECT 1").unwrap();
        });
        assert!(retirement.result().is_none());
        drop(release);
    }
    assert!(matches!(
        results.recv_timeout(Duration::from_secs(10)).unwrap(),
        Err(IndexedDbError::Io(_))
    ));
    assert!(service.shutdown().is_err());
    assert!(matches!(retirement.result(), Some(Err(_))));
}

#[test]
fn repeated_stop_waits_for_the_same_accepted_work() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "shared-close", Location::Memory);
    initialize(&client);
    let held = hold_database(&client);
    let (send, receive) = mpsc::channel();
    client
        .owner
        .submit(
            |_| Ok(42),
            move |result| {
                let _ = send.send(result);
            },
        )
        .unwrap();

    let first = client.owner.stop();
    let second = client.owner.stop();
    assert!(first.result().is_none());
    assert!(second.result().is_none());
    assert!(client.owner.submit(|_| Ok(()), |_| {}).is_err());

    drop(held);
    service.shutdown().unwrap();
    assert_eq!(
        receive
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap(),
        42
    );
    for receipt in [first, second] {
        assert!(matches!(receipt.result(), Some(Ok(()))));
    }
}

#[test]
fn shutdown_orders_its_stop_after_every_accepted_concurrent_submission() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "shutdown-race", Location::Memory);
    let accepted = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(5));
    let submitters: Vec<_> = (0..4)
        .map(|_| {
            let owner = client.owner.clone();
            let accepted = accepted.clone();
            let completed = completed.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                for index in 0..129 {
                    if index == 1 {
                        // Every producer has accepted work before shutdown
                        // races the remaining submissions.
                        barrier.wait();
                    }
                    let completed = completed.clone();
                    if owner
                        .submit(
                            |owner| {
                                owner.entry()?;
                                Ok(())
                            },
                            move |result| {
                                result.unwrap();
                                completed.fetch_add(1, Ordering::Relaxed);
                            },
                        )
                        .is_err()
                    {
                        break;
                    }
                    accepted.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    barrier.wait();
    service.shutdown().unwrap();
    for submitter in submitters {
        submitter.join().unwrap();
    }
    assert!(accepted.load(Ordering::Relaxed) >= 4);
    assert_eq!(
        completed.load(Ordering::Relaxed),
        accepted.load(Ordering::Relaxed)
    );
    assert!(client.owner.submit(|_| Ok(()), |_| {}).is_err());
}

#[test]
fn closing_one_service_on_a_shared_runtime_preserves_the_other_namespace() {
    let mut runtime = Runtime::new().unwrap();
    let mut first = Service::with_runtime(config(), runtime.handle()).unwrap();
    let mut second = Service::with_runtime(config(), runtime.handle()).unwrap();
    let retired = open(&first, "same-name", Location::Memory);
    let live = open(&second, "same-name", Location::Memory);
    let held = hold_database(&retired);
    with_database(&live, |database| {
        assert_eq!(
            database
                .connection
                .query_row("SELECT 42", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
    });
    drop(held);
    first.shutdown().unwrap();
    assert!(retired.is_closed());
    assert!(first.client().is_closed());
    assert!(!second.client().is_closed());
    with_database(&live, |database| {
        assert_eq!(
            database
                .connection
                .query_row("SELECT 43", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            43
        );
    });
    second.shutdown().unwrap();
    assert!(live.is_closed());
    runtime.shutdown().unwrap();
}
