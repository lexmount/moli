use super::*;
use std::sync::atomic::AtomicUsize;

const OWNER: &[u8] = b"opaque\0bucket/one";

#[test]
fn owner_clear_waits_for_delete_catalog_retirement_after_sqlite_close() {
    let directory = Directory::new();
    let mut service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "delete-and-clear");
    seed(&client);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let held = HeldDatabase(release);
    service
        .catalog_for_test()
        .on_boundary(super::super::catalog::Boundary::Retiring, move || {
            entered.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(10)).unwrap();
        });
    let (deleted, deletion) = mpsc::channel();
    client
        .submit(Command::DeleteDatabase, move |reply| {
            let _ = deleted.send(reply.result);
        })
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(client.is_retired());
    assert!(!client.state.deleted.load(Ordering::Acquire));

    let clear = service.prepare_clear_owner(OWNER.to_vec()).unwrap();
    let (cleared, clearing) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = cleared.send(clear.execute());
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.owner.is_stopping() {
        assert!(
            matches!(clearing.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "clear must not retire a generation while delete still owns it"
        );
        assert!(
            Instant::now() < deadline,
            "clear did not seal the database owner"
        );
        std::thread::yield_now();
    }
    assert!(matches!(
        clearing.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(held);
    deletion
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    clearing
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    thread.join().unwrap();
    assert!(client.state.deleted.load(Ordering::Acquire));
    assert!(service.databases(OWNER).unwrap().is_empty());
    service.shutdown().unwrap();
}

fn resolve(service: &Service, owner: &[u8], name: &str) -> DatabaseClient {
    let (sender, receiver) = mpsc::channel();
    let client = service
        .resolve(owner.to_vec(), name.into(), move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    receive(&receiver).result.unwrap();
    client
}

fn seed(client: &DatabaseClient) {
    initialize(client);
    let lease = queue(client, "a", TransactionMode::ReadWrite);
    start(client, "a", TransactionMode::ReadWrite, &lease);
    write(client, b"committed");
    execute(
        client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn queued_owner_clear_has_no_early_fence() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "reserved");
    seed(&client);
    let request = service.request_clear_owner(OWNER.to_vec()).unwrap();

    assert!(!client.is_closed());
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    let duplicates: Vec<_> = (0..1024)
        .map(|_| service.request_clear_owner(OWNER.to_vec()).unwrap())
        .collect();
    assert!(!client.is_closed());
    drop(duplicates);
    request.execute().unwrap();
    assert!(client.is_retired());

    assert!(service.databases(OWNER).unwrap().is_empty());
}

#[test]
fn duplicate_owner_clear_requests_can_be_dropped_without_mutating_the_owner() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "duplicates");
    seed(&client);
    let first = service.request_clear_owner(OWNER.to_vec()).unwrap();
    let duplicate = service.request_clear_owner(OWNER.to_vec()).unwrap();

    assert!(!client.is_closed());
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    drop((first, duplicate));

    assert!(!client.is_closed());
    service
        .request_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(client.is_retired());
}

#[test]
fn owner_clear_fences_old_clients_and_fifo_until_all_database_owners_confirm_cleanup() {
    let settings = config();
    let service = Service::in_memory_for_test(settings).unwrap();
    let mut clients = Vec::new();
    let mut connections = Vec::new();
    let mut admissions = Vec::new();
    for name in ["a", "b", "c", "d"] {
        let client = resolve(&service, OWNER, name);
        seed(&client);
        let connection = client.open_connection_for_test(Arc::new(|| {})).unwrap();
        let lease = connection
            .queue_transaction_start(
                &[store_by_name(connection.client(), "a")],
                TransactionMode::ReadWrite,
                Arc::new(|| {}),
            )
            .unwrap();
        connections.push(connection);
        start(&client, "a", TransactionMode::ReadWrite, &lease);
        write(&client, b"uncommitted");
        admissions.push(lease);
        clients.push(client);
    }
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake: crate::ConnectionRequestWake = {
        let wakes = wakes.clone();
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        })
    };
    let head = service
        .queue_connection_request(OWNER, "unregistered", wake.clone())
        .unwrap();
    let next = service
        .queue_connection_request(OWNER, "unregistered", wake)
        .unwrap();
    let foreign = service
        .queue_connection_request(b"opaque\0bucket/one-more", "unregistered", Arc::new(|| {}))
        .unwrap();

    let held_worker = hold_database(&clients[0]);
    let clear = service.prepare_clear_owner(OWNER.to_vec()).unwrap();
    assert!(clients.iter().all(DatabaseClient::is_closed));
    assert!(clients.iter().all(|client| !client.is_retired()));
    assert!(
        service
            .resolve(OWNER.to_vec(), "new".into(), |_| {})
            .is_err()
    );
    assert!(
        service
            .open(clients[0].identity().clone(), Location::Memory, |_| {})
            .is_err()
    );
    assert!(service.databases(OWNER).is_err());
    assert!(service.owner_usage_bytes(OWNER).is_err());
    assert_eq!(
        service
            .owner_usage_bytes(b"opaque\0bucket/one-more")
            .unwrap(),
        0
    );
    assert!(
        service
            .queue_connection_request(OWNER, "new", Arc::new(|| {}))
            .is_err()
    );
    assert!(head.handle().is_active() && next.handle().is_active());
    assert!(
        connections
            .iter()
            .all(|connection| !connection.is_forced_closed())
    );
    let (sender, receiver) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = sender.send(clear.execute());
    });
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(held_worker);
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    worker.join().unwrap();
    assert!(clients.iter().all(DatabaseClient::is_retired));
    assert!(connections.iter().all(DatabaseConnection::is_forced_closed));

    assert!(
        admissions
            .iter()
            .all(|lease| lease.handle().status() == TransactionRequestStatus::Canceled)
    );
    assert!(!head.handle().is_active() && !next.handle().is_active());
    assert!(foreign.handle().is_active());
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert!(service.databases(OWNER).unwrap().is_empty());
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);

    let fresh = resolve(&service, OWNER, "a");
    assert_ne!(
        fresh.identity().generation,
        clients[0].identity().generation
    );
    assert_eq!(fresh.committed().unwrap().version, 0);
    assert!(
        clients[0]
            .submit(Command::Abort { transaction: TX }, |_| {})
            .is_err()
    );
}

#[test]
fn owner_clear_rejects_a_sql_worker_before_waiting_on_itself() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "worker-reentry");
    seed(&client);
    let controller = service.client();
    let (sender, receiver) = mpsc::channel();
    client
        .owner
        .submit(
            move |_| {
                let _ = sender.send(controller.prepare_clear_owner(OWNER.to_vec()).map(|_| ()));
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Err(IndexedDbError::InvalidState(_))
    ));
    assert!(!client.is_closed());
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    let request = service.request_clear_owner(OWNER.to_vec()).unwrap();
    let (sender, receiver) = mpsc::channel();
    client
        .owner
        .submit(
            move |_| {
                let _ = sender.send(request.execute());
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Err(IndexedDbError::InvalidState(_))
    ));
    assert!(
        !client.is_closed(),
        "deferred clear must reject worker reentry before installing its fence"
    );
    let clear = service.prepare_clear_owner(OWNER.to_vec()).unwrap();
    let (sender, receiver) = mpsc::channel();
    client
        .owner
        .submit(
            move |_| {
                let _ = sender.send(clear.execute());
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Err(IndexedDbError::InvalidState(_))
    ));
    // Its failed fence can be retried from a genuine storage owner thread.
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
}

#[test]
fn canceled_clear_keeps_its_fence_until_a_retry_finishes() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "kept-until-retry");
    seed(&client);
    let lease = service
        .queue_connection_request(OWNER, "unknown", Arc::new(|| {}))
        .unwrap();
    drop(service.prepare_clear_owner(OWNER.to_vec()).unwrap());
    assert!(!client.is_retired());
    assert!(lease.handle().is_active());
    assert!(
        service
            .resolve(OWNER.to_vec(), "new".into(), |_| {})
            .is_err()
    );
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(client.is_retired());
    assert!(!lease.handle().is_active());
    assert!(service.databases(OWNER).unwrap().is_empty());
}

#[test]
fn clearing_an_unregistered_owner_cancels_fifo_without_creating_a_database() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let service = Service::on_disk(root.clone(), config()).unwrap();
    let first = service
        .queue_connection_request(OWNER, "unknown", Arc::new(|| {}))
        .unwrap();
    let second = service
        .queue_connection_request(OWNER, "unknown", Arc::new(|| {}))
        .unwrap();
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(!first.handle().is_active() && !second.handle().is_active());
    assert!(service.databases(OWNER).unwrap().is_empty());
    assert_eq!(
        std::fs::read_dir(root.join("flat").join("live"))
            .unwrap()
            .count(),
        0
    );
    let fresh = service
        .queue_connection_request(OWNER, "unknown", Arc::new(|| {}))
        .unwrap();
    assert!(fresh.handle().is_active() && fresh.handle().is_head());
    assert_ne!(fresh.handle().id(), first.handle().id());
}

#[test]
fn owner_clear_refuses_non_catalog_files_without_mutating_the_registration() {
    let directory = Directory::new();
    let service = Service::in_memory_for_test(config()).unwrap();
    let (sender, receiver) = mpsc::channel();
    let client = service
        .open(
            DatabaseIdentity {
                owner_key: OWNER.to_vec(),
                ..identity("raw")
            },
            directory.location("raw.sqlite"),
            move |reply| {
                let _ = sender.send(reply);
            },
        )
        .unwrap();
    receive(&receiver).result.unwrap();
    seed(&client);
    assert!(matches!(
        service.prepare_clear_owner(OWNER.to_vec()),
        Err(IndexedDbError::InvalidState(_))
    ));
    assert!(!client.is_closed());
    assert!(directory.0.join("raw.sqlite").exists());
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
}

#[test]
fn disk_owner_clear_retires_all_generations_and_preserves_other_owners_after_restart() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let settings = config();
    let mut service = Service::on_disk(root.clone(), settings).unwrap();
    let foreign = resolve(&service, b"foreign", "same");
    seed(&foreign);
    let mut paths = Vec::new();
    for name in ["same", "second", "creating-zero"] {
        let client = resolve(&service, OWNER, name);
        if name != "creating-zero" {
            seed(&client);
        }
        let Location::Disk { path, .. } = &client.location else {
            panic!("disk")
        };
        paths.push(path.clone());
    }
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(paths.iter().all(|path| !path.exists()));
    assert_eq!(service.databases(b"foreign").unwrap().len(), 1);
    service.shutdown().unwrap();
    let service = Service::on_disk(root, settings).unwrap();
    assert!(service.databases(OWNER).unwrap().is_empty());
    let foreign = resolve(&service, b"foreign", "same");
    let lease = queue(&foreign, "a", TransactionMode::ReadOnly);
    start(&foreign, "a", TransactionMode::ReadOnly, &lease);
    assert_eq!(query(&foreign)[0].value, Some(b"committed".to_vec().into()));
    execute(
        &foreign,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn uncertain_disk_clear_keeps_owner_fenced_and_restart_uses_durable_locations() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "uncertain");
    seed(&client);
    let generation = client.identity().generation;
    let catalog = service.catalog_for_test();
    catalog.interrupt_at(super::super::catalog::Boundary::Renamed);
    assert!(
        service
            .prepare_clear_owner(OWNER.to_vec())
            .unwrap()
            .execute()
            .is_err()
    );
    assert!(
        service
            .resolve(OWNER.to_vec(), "uncertain".into(), |_| {})
            .is_err()
    );
    assert!(service.owner_usage_bytes(OWNER).is_err());
    service.shutdown().unwrap();
    let service = Service::on_disk(root, config()).unwrap();
    assert!(service.databases(OWNER).unwrap().is_empty());
    let fresh = resolve(&service, OWNER, "uncertain");
    assert_ne!(fresh.identity().generation, generation);
    assert_eq!(fresh.committed().unwrap().version, 0);
}

#[test]
fn prefix_clear_fences_new_owners_and_retires_unregistered_factory_requests() {
    let settings = config();
    let service = Service::in_memory_for_test(settings).unwrap();
    let first = resolve(&service, b"origin\0first", "records");
    let second = resolve(&service, b"origin\0second", "records");
    let foreign = resolve(&service, b"origins\0first", "records");
    for client in [&first, &second, &foreign] {
        seed(client);
    }
    let lease = queue(&first, "a", TransactionMode::ReadWrite);
    start(&first, "a", TransactionMode::ReadWrite, &lease);
    write(&first, b"uncommitted");
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake = wakes.clone();
    let unregistered = service
        .queue_connection_request(
            b"origin\0unregistered",
            "new",
            Arc::new(move || {
                wake.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
    let foreign_request = service
        .queue_connection_request(b"origins\0unregistered", "new", Arc::new(|| {}))
        .unwrap();

    let clear = service
        .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
        .unwrap();
    assert!(first.is_closed() && second.is_closed());
    assert!(!foreign.is_closed());
    assert!(
        service
            .resolve(b"origin\0never".to_vec(), "new".into(), |_| {})
            .is_err()
    );
    assert!(service.databases(b"origin\0never").is_err());
    assert!(service.owner_usage_bytes(b"origin\0never").is_err());
    assert!(service.owner_usage_bytes(b"origins\0first").unwrap() > 0);

    clear.execute().unwrap();
    assert!(first.is_retired() && second.is_retired());
    assert!(!unregistered.handle().is_active());
    assert!(foreign_request.handle().is_active());
    assert_eq!(wakes.load(Ordering::Relaxed), 1);

    assert!(service.databases(b"origin\0first").unwrap().is_empty());
    assert_eq!(service.databases(b"origins\0first").unwrap().len(), 1);
    let fresh = resolve(&service, b"origin\0never", "new");
    assert_eq!(fresh.committed().unwrap().version, 0);
}

#[test]
fn broader_prefix_retry_replaces_an_abandoned_exact_fence() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let first = resolve(&service, b"origin\0first", "records");
    let second = resolve(&service, b"origin\0second", "records");
    seed(&first);
    seed(&second);
    let exact = service
        .prepare_clear_owner(b"origin\0first".to_vec())
        .unwrap();
    assert!(
        service
            .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
            .is_err()
    );
    drop(exact);
    let prefix = service
        .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
        .unwrap();
    assert!(
        service
            .prepare_clear_owner(b"origin\0second".to_vec())
            .is_err()
    );
    drop(prefix);
    assert!(
        service
            .resolve(b"origin\0new".to_vec(), "new".into(), |_| {})
            .is_err()
    );
    service
        .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(first.is_retired() && second.is_retired());
    assert!(service.databases(b"origin\0first").unwrap().is_empty());
    assert!(service.databases(b"origin\0second").unwrap().is_empty());
}

#[test]
fn prefix_disk_clear_reopens_without_retired_generations_or_a_foreign_owner_loss() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, b"origin\0first", "records");
    let second = resolve(&service, b"origin\0second", "records");
    let foreign = resolve(&service, b"origins\0first", "records");
    for client in [&first, &second, &foreign] {
        seed(client);
    }
    service
        .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
        .unwrap()
        .execute()
        .unwrap();
    service.shutdown().unwrap();
    let service = Service::on_disk(root, config()).unwrap();
    assert_eq!(service.owner_usage_bytes(b"origin\0first").unwrap(), 0);
    assert_eq!(service.owner_usage_bytes(b"origin\0second").unwrap(), 0);
    assert!(service.owner_usage_bytes(b"origins\0first").unwrap() > 0);
    assert_eq!(service.databases(b"origins\0first").unwrap().len(), 1);
    service
        .prepare_clear_owners_with_prefix(vec![])
        .unwrap()
        .execute()
        .unwrap();
    assert!(service.databases(b"origins\0first").unwrap().is_empty());
}

#[test]
fn exact_clear_needs_no_header_and_cold_prefix_clear_checks_ownership() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let exact = resolve(&service, OWNER, "unreadable");
    seed(&exact);
    seed(&resolve(&service, b"origin\0bucket", "remove"));
    seed(&resolve(&service, b"origins\0bucket", "keep"));
    service.shutdown().unwrap();

    // A future schema cannot be opened, but an explicit clear owns the directory.
    let path = exact.location.disk_path().unwrap();
    rusqlite::Connection::open(path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    let service = Service::on_disk(root, config()).unwrap();
    assert!(service.databases(OWNER).is_err());
    service
        .request_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(!service.catalog_for_test().owner_path(OWNER).exists());
    service
        .prepare_clear_owners_with_prefix(b"origin\0".to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(service.databases(b"origin\0bucket").unwrap().is_empty());
    assert_eq!(service.databases(b"origins\0bucket").unwrap().len(), 1);
}

#[test]
fn async_owner_clear_recovers_a_cold_catalog_on_its_own_runtime() {
    let directory = Directory::new();
    let root = directory.0.join("cold");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    seed(&resolve(&service, OWNER, "drop-me"));
    seed(&resolve(&service, b"foreign", "keep-me"));
    service.shutdown().unwrap();

    let runtime = moli_sqlite::Runtime::new().unwrap();
    let mut service =
        Service::deferred_on_disk(root.clone(), config(), runtime.handle(), false).unwrap();
    assert!(!service.catalog_recovered());
    let client = service.client();
    runtime
        .handle()
        .wait(async move {
            let request = client.request_clear_owner(OWNER.to_vec()).unwrap();
            request.execute_async().await.unwrap();
            assert_eq!(client.owner_usage_bytes_async(OWNER).await.unwrap(), 0);
            assert!(client.owner_usage_bytes_async(b"foreign").await.unwrap() > 0);
        })
        .unwrap();
    service.shutdown().unwrap();
    let reopened = Service::on_disk(root, config()).unwrap();
    assert!(reopened.databases(OWNER).unwrap().is_empty());
    assert_eq!(reopened.databases(b"foreign").unwrap().len(), 1);
}
