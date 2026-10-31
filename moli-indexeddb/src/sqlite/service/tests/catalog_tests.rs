use super::super::catalog::Boundary;
use super::*;
use std::fs;

mod crash_tests;
mod idle_tests;
mod lazy_blob_tests;
mod open_retry_tests;

const OWNER: &[u8] = b"partition/default/top-site/storage-key/bucket-7";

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

fn pages(client: &DatabaseClient) -> u64 {
    let (tx, rx) = mpsc::channel();
    with_database(client, move |database| {
        tx.send(used_page_bytes(&database.connection).unwrap())
            .unwrap()
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn path(client: &DatabaseClient) -> PathBuf {
    match &client.location {
        Location::Disk { path, .. } => path.clone(),
        Location::Memory => panic!("disk client"),
    }
}

fn seed(client: &DatabaseClient) {
    initialize(client);
    let lease = queue(client, "a", TransactionMode::ReadWrite);
    start(client, "a", TransactionMode::ReadWrite, &lease);
    write(client, b"keep");
    execute(
        client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

fn verify_record(client: &DatabaseClient) {
    let lease = queue(client, "a", TransactionMode::ReadOnly);
    start(client, "a", TransactionMode::ReadOnly, &lease);
    assert_eq!(query(client)[0].value, Some(b"keep".to_vec().into()));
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
fn dropping_a_cold_usage_query_does_not_cancel_catalog_recovery() {
    let directory = Directory::new();
    let runtime = moli_sqlite::Runtime::new().unwrap();
    let service =
        Service::deferred_on_disk(directory.0.join("cold"), config(), runtime.handle(), false)
            .unwrap();
    let client = service.client();
    runtime
        .handle()
        .wait(async move {
            // Drop the reply on the single runtime thread before it can
            // poll the newly admitted recovery task.
            let mut query = std::pin::pin!(client.owner_usage_bytes_async(OWNER));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(query.as_mut().poll(&mut cx).is_pending());
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !service.catalog_recovered() {
        assert!(
            Instant::now() < deadline,
            "accepted catalog recovery was lost"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
}

#[test]
fn deferred_catalog_recovers_after_a_transient_io_failure() {
    let directory = Directory::new();
    let unavailable = directory.0.join("unavailable");
    let root = unavailable.join("idb-lite");
    fs::write(&unavailable, b"blocks creation of the catalog directory").unwrap();
    let runtime = moli_sqlite::Runtime::new().unwrap();
    let open = || Service::deferred_on_disk(root.clone(), config(), runtime.handle(), false);
    let mut service = open().unwrap();
    assert!(!service.catalog_recovered());

    let error = service.databases(OWNER).unwrap_err();
    assert!(matches!(error, IndexedDbError::Io(_)));
    assert!(!service.catalog_recovered());
    fs::remove_file(&unavailable).unwrap();
    fs::create_dir(&unavailable).unwrap();

    assert!(service.client().databases(OWNER).unwrap().is_empty());
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
    assert!(root.exists());
    service.shutdown().unwrap();

    let reopened = open().unwrap();
    assert!(reopened.databases(OWNER).unwrap().is_empty());
    assert!(root.join("flat").join("format.json").is_file());
}

#[test]
fn catalog_recovers_the_largest_webidl_version_without_changing_generation_or_records() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut generation = None;
    for version in [1, 1_u64 << 32, (1_u64 << 53) - 1] {
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        let client = resolve(&service, OWNER, "large-version");
        match generation {
            Some(generation) => assert_eq!(client.identity().generation, generation),
            None => {
                generation = Some(client.identity().generation);
                seed(&client);
            }
        }
        if version != 1 {
            execute(
                &client,
                Command::Begin {
                    transaction: TX,
                    mode: TransactionMode::VersionChange,
                    durability: crate::TransactionDurability::Strict,
                    stores: BTreeSet::new(),
                    version: Some(version),
                    admission: None,
                },
            )
            .unwrap();
            execute(
                &client,
                Command::Commit {
                    transaction: TX,
                    quota: None,
                },
            )
            .unwrap();
        }
        assert_eq!(
            service.database_version(OWNER, "large-version").unwrap(),
            Some(version)
        );
        assert_eq!(service.databases(OWNER).unwrap()[0].version, version);
        verify_record(&client);
        service.shutdown().unwrap();
    }
    let service = Service::on_disk(root, config()).unwrap();
    let client = resolve(&service, OWNER, "large-version");
    assert_eq!(client.committed().unwrap().version, (1_u64 << 53) - 1);
    verify_record(&client);
}

#[test]
fn catalog_concurrent_resolve_reuses_one_generation_and_runs_completion_on_worker() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let caller = std::thread::current().id();
    let clients = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..8 {
            let service = &service;
            threads.push(scope.spawn(move || {
                let (sender, receiver) = mpsc::channel();
                let client = service
                    .resolve(OWNER.to_vec(), "same".into(), move |reply| {
                        let _ = sender.send((reply, std::thread::current().id()));
                    })
                    .unwrap();
                let (reply, worker) = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
                reply.result.unwrap();
                assert_ne!(worker, caller);
                client
            }));
        }
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    for client in &clients {
        assert_eq!(client.id(), clients[0].id());
        assert_eq!(
            client.identity().generation,
            clients[0].identity().generation
        );
    }
    assert!(service.databases(OWNER).unwrap().is_empty());
    initialize(&clients[0]);
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    assert_eq!(service.database_version(OWNER, "same").unwrap(), Some(1));
    assert_eq!(service.registry.lock().entries.len(), 1);
}

#[test]
fn catalog_lists_committed_metadata_and_snapshots_survive_upgrade_and_shutdown() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let astral = resolve(&service, OWNER, "\u{10000}");
    let bmp = resolve(&service, OWNER, "\u{e000}");
    let foreign = resolve(&service, b"other-bucket", "hidden");
    for client in [&astral, &bmp, &foreign] {
        initialize(client);
    }
    let snapshot = service.databases(OWNER).unwrap();
    assert_eq!(
        snapshot
            .iter()
            .map(|metadata| String::from_utf16(metadata.name.as_utf16()).unwrap())
            .collect::<Vec<_>>(),
        ["\u{10000}", "\u{e000}"]
    );
    assert_eq!(snapshot[0].name, astral.committed().unwrap().name);
    execute(
        &astral,
        Command::Begin {
            transaction: TX,
            mode: TransactionMode::VersionChange,
            durability: crate::TransactionDurability::Strict,
            stores: BTreeSet::new(),
            version: Some(2),
            admission: None,
        },
    )
    .unwrap();
    assert_eq!(
        service.database_version(OWNER, "\u{10000}").unwrap(),
        Some(1)
    );
    execute(
        &astral,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert_eq!(
        service.database_version(OWNER, "\u{10000}").unwrap(),
        Some(2)
    );
    assert_eq!(snapshot[0].version, 1);
    service.shutdown().unwrap();
    assert_eq!(snapshot[0].version, 1);
    assert!(service.databases(OWNER).is_err());
    assert!(service.database_version(OWNER, "\u{10000}").is_err());
    assert!(matches!(
        service.resolve(OWNER.to_vec(), "late".into(), |_| {}),
        Err(DispatchError::Closed)
    ));
}

#[test]
fn cold_quota_stats_main_and_wal_without_discovery_and_clear_invalidates_it() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let db = resolve(&service, OWNER, "cold");
    seed(&db);
    let file = path(&db);
    service.shutdown().unwrap();

    let writer = rusqlite::Connection::open(&file).unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE; UPDATE database_metadata SET version=2").unwrap();
    let wal = fs::metadata(file.with_extension("sqlite-wal"))
        .unwrap()
        .len();
    assert!(wal > 0);
    let service = Service::on_disk(root, config()).unwrap();
    let bytes = fs::metadata(&file).unwrap().len() + wal;
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), bytes);
    assert!(service.registry.lock().entries.is_empty());
    assert!(service.registry.lock().discovered[OWNER].cold.is_empty());
    drop(writer);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), bytes);
    let active = resolve(&service, OWNER, "cold");
    assert_eq!(active.committed().unwrap().version, 2);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), pages(&active));
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
}

#[test]
fn legacy_generations_are_untouched_by_create_reopen_and_clear() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let legacy_hash = |tag: u8, value: &[u8]| {
        let mut hash = moli_crypto::Sha256Context::new();
        hash.update(b"moli-indexeddb-path-v1\0");
        hash.update([tag]);
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value);
        hash.finish()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let original = root
        .join("live")
        .join(legacy_hash(1, OWNER))
        .join(legacy_hash(2, b"same"))
        .join("c".repeat(32));
    fs::create_dir_all(&original).unwrap();
    let legacy = original.join("db.sqlite");
    fs::write(&legacy, b"legacy generation").unwrap();
    fs::write(root.join("format.json"), b"legacy layout").unwrap();
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    assert!(service.databases(OWNER).unwrap().is_empty());
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
    seed(&resolve(&service, OWNER, "same"));
    service.shutdown().unwrap();
    let service = Service::on_disk(root.clone(), config()).unwrap();
    verify_record(&resolve(&service, OWNER, "same"));
    service
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert_eq!(fs::read(&legacy).unwrap(), b"legacy generation");
    assert_eq!(
        fs::read(root.join("format.json")).unwrap(),
        b"legacy layout"
    );
}

#[test]
fn new_generation_discards_stranded_sidecars_before_open() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let old = resolve(&service, OWNER, "same");
    seed(&old);
    let file = path(&old);
    execute(&old, Command::DeleteDatabase).unwrap();
    for suffix in ["sqlite-wal", "sqlite-shm", "sqlite-journal"] {
        fs::write(file.with_extension(suffix), b"previous generation").unwrap();
    }
    let next = resolve(&service, OWNER, "same");
    assert_eq!(file, path(&next));
    assert_ne!(old.identity().generation, next.identity().generation);
    assert_eq!(next.committed().unwrap().version, 0);
    assert!(!file.with_extension("sqlite-journal").exists());
    seed(&next);
    verify_record(&next);
}

#[test]
fn catalog_disk_restart_retains_generation_records_and_never_reads_legacy_storage() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let legacy = directory.0.join("indexeddb");
    fs::write(&legacy, b"not a directory or valid JSON").unwrap();
    let owner = [0xff, 0, 17];
    let name = "a/b\0unicode-\u{10000}";
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    #[cfg(windows)]
    let root = root.canonicalize().unwrap();
    let client = resolve(&service, &owner, name);
    assert_eq!(client.committed().unwrap().version, 0);
    assert!(service.databases(&owner).unwrap().is_empty());
    let file = path(&client);
    assert_eq!(file.extension().unwrap(), "sqlite");
    let parts = file
        .strip_prefix(root.join("flat").join("live"))
        .unwrap()
        .components()
        .collect::<Vec<_>>();
    assert_eq!(
        parts
            .iter()
            .map(|part| part.as_os_str().len())
            .collect::<Vec<_>>(),
        [64, 71]
    );
    assert_eq!(
        fs::read_dir(file.parent().unwrap().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    seed(&client);
    let generation = client.identity().generation;
    service.shutdown().unwrap();
    let reopened = Service::on_disk(root, config()).unwrap();
    assert_eq!(reopened.database_version(&owner, name).unwrap(), Some(1));
    let next = resolve(&reopened, &owner, name);
    assert_eq!(next.identity().generation, generation);
    verify_record(&next);
    assert_eq!(fs::read(legacy).unwrap(), b"not a directory or valid JSON");
}

#[test]
fn catalog_closed_disk_owner_reuses_its_known_path() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let first = resolve(&service, OWNER, "same");
    seed(&first);
    execute(&first, Command::Close).unwrap();

    let next = resolve(&service, OWNER, "same");
    assert_ne!(next.id(), first.id());
    assert_eq!(next.identity().generation, first.identity().generation);
    assert_eq!(path(&next), path(&first));
    verify_record(&next);
}

#[test]
fn catalog_missing_published_file_is_an_error_and_is_never_replaced_with_an_empty_database() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "lost");
    seed(&client);
    execute(&client, Command::Close).unwrap();
    let file = path(&client);
    fs::remove_file(&file).unwrap();
    let (sender, receiver) = mpsc::channel();
    service
        .resolve(OWNER.to_vec(), "lost".into(), move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    assert!(receive(&receiver).result.is_err());
    assert!(service.database_version(OWNER, "lost").is_err());
    assert!(service.databases(OWNER).is_err());
    assert!(service.owner_usage_bytes(OWNER).unwrap() > 0);
    assert!(matches!(
        service.resolve(OWNER.to_vec(), "lost".into(), |_| {}),
        Err(DispatchError::Storage(_))
    ));
    service.shutdown().unwrap();
    assert!(
        Service::on_disk(root, config())
            .unwrap()
            .databases(OWNER)
            .unwrap()
            .is_empty()
    );
    assert!(!file.exists());
}

#[test]
fn catalog_interrupted_preparation_is_recovered_before_any_database_is_published() {
    {
        let boundary = Boundary::Allocated;
        let directory = Directory::new();
        let root = directory.0.join("idb-lite");
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        service.catalog_for_test().interrupt_at(boundary);
        let (sender, receiver) = mpsc::channel();
        let failed = service
            .resolve(OWNER.to_vec(), "new".into(), move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        assert!(receive(&receiver).result.is_err());
        // A failed creation has not published a database. It can be retried
        // in process, or discarded by recovery if the caller leaves it alone.
        assert_eq!(service.database_version(OWNER, "new").unwrap(), None);
        service.shutdown().unwrap();
        let recovered = Service::on_disk(root, config()).unwrap();
        assert!(recovered.databases(OWNER).unwrap().is_empty());
        let next = resolve(&recovered, OWNER, "new");
        assert_ne!(next.identity().generation, failed.identity().generation);
        initialize(&next);
        assert_eq!(recovered.database_version(OWNER, "new").unwrap(), Some(1));
    }
}

#[test]
fn abandoned_delete_keeps_the_connection_queue_until_catalog_retirement() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "abandoned");
    seed(&client);
    let request = service
        .queue_connection_request(OWNER, "abandoned", Arc::new(|| {}))
        .unwrap();
    let (wake, woken) = mpsc::channel();
    let next = service
        .queue_connection_request(OWNER, "abandoned", Arc::new(move || wake.send(()).unwrap()))
        .unwrap();

    let timeout = Duration::from_secs(10);
    let (arrive, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let held = HeldDatabase(resume);
    service
        .catalog_for_test()
        .on_boundary(Boundary::Retiring, move || {
            arrive.send(()).unwrap();
            wait.recv_timeout(timeout).unwrap();
        });
    let (finish, reply) = mpsc::channel();
    client
        .delete_database(&request, move |reply| {
            let _ = finish.send(reply.result);
        })
        .unwrap();
    entered.recv_timeout(timeout).unwrap();
    // The requesting Window or Worker exits after the delete was submitted.
    drop(request);
    assert!(!next.handle().is_head());
    assert!(matches!(woken.try_recv(), Err(mpsc::TryRecvError::Empty)));

    drop(held);
    reply.recv_timeout(timeout).unwrap().unwrap();
    woken.recv_timeout(timeout).unwrap();
    assert!(next.handle().is_head());
    let (finish, result) = mpsc::channel();
    service
        .request_database(
            OWNER.to_vec(),
            "abandoned".into(),
            false,
            next.handle().clone(),
            move |reply| finish.send(reply).unwrap(),
        )
        .unwrap();
    assert!(result.recv_timeout(timeout).unwrap().unwrap().is_none());
}

#[test]
fn catalog_delete_publishes_before_reply_and_same_name_gets_a_new_generation() {
    for disk in [false, true] {
        let directory = Directory::new();
        let mut service = if disk {
            Service::on_disk(directory.0.join("idb-lite"), config()).unwrap()
        } else {
            Service::in_memory_for_test(config()).unwrap()
        };
        let old = resolve(&service, OWNER, "recreated");
        seed(&old);
        let snapshot = service.databases(OWNER).unwrap();
        let (sender, receiver) = mpsc::channel();
        old.submit(Command::DeleteDatabase, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
        let reply = receive(&receiver);
        reply.result.unwrap();
        assert!(old.is_closed());
        assert_eq!(service.database_version(OWNER, "recreated").unwrap(), None);
        assert!(service.databases(OWNER).unwrap().is_empty());
        assert_eq!(snapshot[0].version, 1);
        if disk {
            assert!(!path(&old).exists());
        }
        let next = resolve(&service, OWNER, "recreated");
        if disk {
            assert_eq!(path(&old), path(&next));
        }
        assert_ne!(old.id(), next.id());
        assert_ne!(old.identity().generation, next.identity().generation);
        assert_eq!(next.committed().unwrap().version, 0);
        initialize(&next);
        let lease = queue(&next, "a", TransactionMode::ReadOnly);
        start(&next, "a", TransactionMode::ReadOnly, &lease);
        assert!(query(&next).is_empty());
        execute(
            &next,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
        assert!(old.submit(Command::DeleteDatabase, |_| {}).is_err());
        verify_empty_namespace(&service, b"other-owner");
        service.shutdown().unwrap();
    }
}

fn verify_empty_namespace(service: &Service, owner: &[u8]) {
    assert!(service.databases(owner).unwrap().is_empty());
    assert_eq!(service.database_version(owner, "recreated").unwrap(), None);
}

#[test]
fn catalog_failed_trash_move_preserves_data_and_blocks_recreation_until_recovery() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let old = resolve(&service, OWNER, "kept");
    seed(&old);
    let file = path(&old);
    let trash = root.join("flat").join("trash");
    fs::remove_dir(&trash).unwrap();
    fs::write(&trash, b"blocked").unwrap();
    assert!(execute(&old, Command::DeleteDatabase).is_err());
    assert!(file.exists());
    assert!(
        service
            .resolve(OWNER.to_vec(), "kept".into(), |_| {})
            .is_err()
    );
    assert!(service.databases(OWNER).is_err());
    service.shutdown().unwrap();
    fs::remove_file(&trash).unwrap();
    fs::create_dir(trash).unwrap();
    let recovered = Service::on_disk(root, config()).unwrap();
    verify_record(&resolve(&recovered, OWNER, "kept"));
}

#[test]
fn catalog_uncertain_delete_never_recreates_in_process_and_restart_uses_live_trash_locations() {
    {
        let boundary = Boundary::Renamed;
        let directory = Directory::new();
        let root = directory.0.join("idb-lite");
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        let old = resolve(&service, OWNER, "uncertain");
        seed(&old);
        service.catalog_for_test().interrupt_at(boundary);
        assert!(execute(&old, Command::DeleteDatabase).is_err());
        assert!(!path(&old).exists());
        assert!(service.databases(OWNER).is_err());
        assert!(service.database_version(OWNER, "uncertain").is_err());
        assert!(
            service
                .resolve(OWNER.to_vec(), "uncertain".into(), |_| {})
                .is_err()
        );
        assert_eq!(
            fs::read_dir(root.join("flat").join("trash"))
                .unwrap()
                .count(),
            1
        );
        service.shutdown().unwrap();
        let recovered = Service::on_disk(root.clone(), config()).unwrap();
        assert!(recovered.databases(OWNER).unwrap().is_empty());
        assert_eq!(
            fs::read_dir(root.join("flat").join("trash"))
                .unwrap()
                .count(),
            0
        );
        let next = resolve(&recovered, OWNER, "uncertain");
        assert_ne!(next.identity().generation, old.identity().generation);
    }
}

#[test]
fn catalog_recovery_rejects_unknown_formats_and_path_identity_mismatches() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "first");
    let second = resolve(&service, OWNER, "second");
    seed(&first);
    seed(&second);
    let file = path(&first);
    service.shutdown().unwrap();
    assert!(path(&first).exists() && path(&second).exists());
    let mut restored = Service::on_disk(root.clone(), config()).unwrap();
    assert_eq!(restored.databases(OWNER).unwrap().len(), 2);
    restored.shutdown().unwrap();
    let format = root.join("flat").join("format.json");
    let bytes = fs::read(&format).unwrap();
    fs::write(&format, b"{\"backend\":\"indexeddb\",\"layout\":2}\n").unwrap();
    assert!(Service::on_disk(root.clone(), config()).is_err());
    fs::write(&format, bytes).unwrap();
    fs::copy(path(&second), &file).unwrap();
    let restored = Service::on_disk(root, config()).unwrap();
    assert_eq!(restored.database_version(OWNER, "first").unwrap(), None);
    assert_eq!(restored.database_version(OWNER, "second").unwrap(), Some(1));
    verify_record(&resolve(&restored, OWNER, "second"));
    assert!(!file.exists());
}

#[test]
fn catalog_refuses_a_second_owner_and_unsupported_sql_schema_without_erasing_data() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "protected");
    // This native fixture has no profile lock. Keep a Web connection open so
    // it specifically tests the physical connection's exclusive SQLite lock.
    let _connection = client.open_connection_for_test(Arc::new(|| {})).unwrap();
    seed(&client);
    assert!(
        Service::on_disk(root.clone(), config())
            .unwrap()
            .databases(OWNER)
            .is_err()
    );
    verify_record(&client);
    service.shutdown().unwrap();
    let file = path(&client);
    let connection =
        moli_sqlite::open_disk(&file, OpenMode::Existing, config().connection).unwrap();
    connection
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    connection.close().unwrap();
    assert!(
        Service::on_disk(root.clone(), config())
            .unwrap()
            .databases(OWNER)
            .is_err()
    );
    let connection =
        moli_sqlite::open_disk(&file, OpenMode::Existing, config().connection).unwrap();
    assert_eq!(
        connection
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        i64::from(SCHEMA_VERSION + 1)
    );
    connection
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .unwrap();
    connection
        .execute_batch(
            "PRAGMA ignore_check_constraints=ON; UPDATE database_info SET backend='other'",
        )
        .unwrap();
    connection.close().unwrap();
    assert!(
        Service::on_disk(root.clone(), config())
            .unwrap()
            .databases(OWNER)
            .is_err()
    );
    Connection::open(&file)
        .unwrap()
        .execute("UPDATE database_info SET backend='indexeddb'", [])
        .unwrap();
    let recovered = Service::on_disk(root, config()).unwrap();
    verify_record(&resolve(&recovered, OWNER, "protected"));
}

#[test]
fn catalog_delete_removes_database_version() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "bounded");
    initialize(&client);

    assert_eq!(service.database_version(OWNER, "bounded").unwrap(), Some(1));
    execute(&client, Command::DeleteDatabase).unwrap();
    assert_eq!(service.database_version(OWNER, "bounded").unwrap(), None);
}

#[test]
fn catalog_does_not_follow_directory_or_database_symlinks() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let directory = Directory::new();
        let root = directory.0.join("idb-lite");
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        let client = resolve(&service, OWNER, "link");
        initialize(&client);
        let file = path(&client);
        service.shutdown().unwrap();
        let outside = directory.0.join("outside.sqlite");
        fs::rename(&file, &outside).unwrap();
        symlink(&outside, &file).unwrap();
        assert!(
            Service::on_disk(root, config())
                .unwrap()
                .databases(OWNER)
                .is_err()
        );
        assert!(outside.exists());
    }
}

#[test]
fn catalog_usage_includes_only_committed_live_databases_for_the_exact_owner() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let first = resolve(&service, OWNER, "first");
    let second = resolve(&service, OWNER, "second");
    let foreign = resolve(&service, b"different-bucket", "first");
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
    for client in [&first, &second, &foreign] {
        initialize(client);
    }
    let before = service.owner_usage_bytes(OWNER).unwrap();
    assert_eq!(before, pages(&first) + pages(&second));
    assert_eq!(
        service.owner_usage_bytes(b"different-bucket").unwrap(),
        pages(&foreign)
    );
    let lease = queue(&first, "a", TransactionMode::ReadWrite);
    start(&first, "a", TransactionMode::ReadWrite, &lease);
    write(&first, &[1; 8192]);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), before);
    execute(&first, Command::Abort { transaction: TX }).unwrap();
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), before);
    let lease = queue(&first, "a", TransactionMode::ReadWrite);
    start(&first, "a", TransactionMode::ReadWrite, &lease);
    write(&first, &[1; 8192]);
    execute(
        &first,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert!(service.owner_usage_bytes(OWNER).unwrap() > before);
    execute(&first, Command::DeleteDatabase).unwrap();
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), pages(&second));
    assert_eq!(service.owner_usage_bytes(b"missing").unwrap(), 0);
}

#[test]
fn missing_or_truncated_layout_hint_does_not_hide_current_generations() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "first");
    seed(&first);
    seed(&resolve(&service, OWNER, "second"));
    service.shutdown().unwrap();
    let marker = root.join("flat").join("format.json");
    fs::remove_file(&marker).unwrap();
    for damaged in [
        None,
        Some(br#"{"backend":"indexeddb","layout":"#.as_slice()),
    ] {
        if let Some(bytes) = damaged {
            fs::write(&marker, bytes).unwrap();
        }
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        let recovered = resolve(&service, OWNER, "first");
        assert_eq!(recovered.identity().generation, first.identity().generation);
        verify_record(&recovered);
        verify_record(&resolve(&service, OWNER, "second"));
        service.shutdown().unwrap();
    }
    for unsupported in [
        r#"{"layout": 2, "backend":"indexeddb"}"#,
        r#"{"backend":"foreign","layout":1}"#,
    ] {
        fs::write(&marker, unsupported).unwrap();
        assert!(Service::on_disk(root.clone(), config()).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), unsupported);
        assert!(path(&first).exists());
    }
}

#[test]
fn catalog_root_initialization_is_retryable_but_never_fills_holes_in_published_or_unknown_layouts()
{
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(root.join("flat").join("live")).unwrap();
    fs::write(
        root.join("flat")
            .join(".format-00000000000000000000000000000000.tmp"),
        b"partial",
    )
    .unwrap();
    let mut recovered = Service::on_disk(root.clone(), config()).unwrap();
    assert!(recovered.databases(OWNER).unwrap().is_empty());
    recovered.shutdown().unwrap();
    fs::remove_dir(root.join("flat").join("live")).unwrap();
    assert!(Service::on_disk(root.clone(), config()).is_err());
    assert!(!root.join("flat").join("live").exists());
    let unknown = directory.0.join("future");
    fs::create_dir_all(unknown.join("flat")).unwrap();
    let marker = unknown.join("flat").join("format.json");
    fs::write(&marker, b"{\"backend\":\"indexeddb\",\"layout\":2}").unwrap();
    assert!(Service::on_disk(unknown.clone(), config()).is_err());
    assert_eq!(fs::read_dir(unknown.join("flat")).unwrap().count(), 1);
    assert!(!unknown.join("flat").join("live").exists());
    let old = directory.0.join("not-our-root");
    fs::create_dir_all(old.join("flat")).unwrap();
    fs::write(old.join("flat").join("owner.json"), b"legacy or foreign").unwrap();
    assert!(Service::on_disk(old.clone(), config()).is_err());
    assert!(!old.join("flat").join("format.json").exists());
    assert_eq!(
        fs::read(old.join("flat").join("owner.json")).unwrap(),
        b"legacy or foreign"
    );
}

fn resolve_dom_name(service: &Service, name: crate::IndexedDbName) -> DatabaseClient {
    let (sender, receiver) = mpsc::channel();
    let client = service
        .resolve_named(OWNER.to_vec(), name, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    receive(&receiver).result.unwrap();
    client
}

#[test]
fn catalog_utf16_database_names_survive_recovery_without_path_or_identity_collisions() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut names = [
        vec![],
        vec![0],
        vec![0xd800],
        vec![0xd801],
        vec![0xfffd],
        vec![0xd800, 0xdc00],
        vec![0xdc00, 0xd800],
        vec![0xd800, 0],
    ]
    .into_iter()
    .map(crate::IndexedDbName::from_utf16)
    .collect::<Vec<_>>();
    names.sort();
    let mut first_paths = None;
    for write in [true, false] {
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        let mut paths = Vec::new();
        for name in &names {
            let client = resolve_dom_name(&service, name.clone());
            if write {
                seed(&client);
            }
            verify_record(&client);
            assert_eq!(&client.identity().name, name);
            assert_eq!(
                service.database_version_named(OWNER, name).unwrap(),
                Some(1)
            );
            paths.push(path(&client));
        }
        assert_eq!(
            service
                .databases(OWNER)
                .unwrap()
                .into_iter()
                .map(|metadata| metadata.name.clone())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!(
            paths
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            names.len()
        );
        if let Some(first) = &first_paths {
            assert_eq!(&paths, first);
        } else {
            first_paths = Some(paths);
        }
        service.shutdown().unwrap();
    }
}

#[test]
fn utf16_connection_requests_share_only_the_exact_code_unit_name() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let surrogate = crate::IndexedDbName::from_utf16(vec![0xd800]);
    let replacement = crate::IndexedDbName::from("\u{fffd}");
    let first = service
        .queue_connection_request_named(OWNER, &surrogate, Arc::new(|| {}))
        .unwrap();
    let second = service
        .queue_connection_request_named(OWNER, &surrogate, Arc::new(|| {}))
        .unwrap();
    let independent = service
        .queue_connection_request_named(OWNER, &replacement, Arc::new(|| {}))
        .unwrap();
    assert!(first.handle().is_head());
    assert!(!second.handle().is_head());
    assert!(independent.handle().is_head());
    drop(first);
    assert!(second.handle().is_head());
    assert!(independent.handle().is_head());
}

#[test]
fn utf16_database_names_keep_transaction_admission_separate() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let clients = [0xd800, 0xdfff, 0xfffd].map(|unit| {
        let client = resolve_dom_name(&service, crate::IndexedDbName::from_utf16(vec![unit]));
        initialize(&client);
        client
    });
    let leases = clients
        .each_ref()
        .map(|client| queue(client, "a", TransactionMode::ReadWrite));
    let same = queue(&clients[0], "a", TransactionMode::ReadWrite);
    assert!(leases.iter().all(|lease| lease.handle().is_ready()));
    assert!(!same.handle().is_ready());
    for (index, (client, lease)) in clients.iter().zip(leases).enumerate() {
        start(client, "a", TransactionMode::ReadWrite, &lease);
        write(client, &[index as u8]);
        execute(
            client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
    }
    assert!(same.handle().is_ready());
    start(&clients[0], "a", TransactionMode::ReadWrite, &same);
    assert_eq!(query(&clients[0])[0].value, Some(vec![0].into()));
    execute(
        &clients[0],
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn utf16_database_name_quota_rollback_preserves_other_database_versions_and_usage() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let clients = [0xd800, 0xdfff, 0xfffd].map(|unit| {
        let client = resolve_dom_name(&service, crate::IndexedDbName::from_utf16(vec![unit]));
        execute(
            &client,
            Command::Begin {
                transaction: TX,
                mode: TransactionMode::VersionChange,
                durability: crate::TransactionDurability::Strict,
                stores: BTreeSet::new(),
                version: Some(1),
                admission: None,
            },
        )
        .unwrap();
        execute(
            &client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
        client
    });
    let initial = service.owner_usage_bytes(OWNER).unwrap();
    assert_eq!(initial, 3 * pages(&clients[0]));
    let client = &clients[0];
    execute(
        client,
        Command::Begin {
            transaction: TX,
            mode: TransactionMode::VersionChange,
            durability: crate::TransactionDurability::Strict,
            stores: BTreeSet::new(),
            version: Some(2),
            admission: None,
        },
    )
    .unwrap();
    execute(
        client,
        Command::CreateStore {
            transaction: TX,
            store: client.allocate_store_id().unwrap(),
            name: "new".repeat(4096).into(),
            options: Default::default(),
        },
    )
    .unwrap();
    assert!(matches!(
        execute(
            client,
            Command::Commit {
                transaction: TX,
                quota: Some(QuotaCheck {
                    quota: initial,
                    committed_usage: initial
                })
            }
        ),
        Err(IndexedDbError::QuotaExceeded { .. })
    ));
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), initial);
    assert!(
        service
            .databases(OWNER)
            .unwrap()
            .iter()
            .all(|metadata| metadata.version == 1)
    );
}

#[test]
fn corrupt_generation_does_not_hide_healthy_siblings() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let broken = resolve(&service, OWNER, "broken");
    let missing = resolve(&service, OWNER, "missing");
    seed(&broken);
    seed(&missing);
    seed(&resolve(&service, OWNER, "healthy"));
    service.shutdown().unwrap();
    fs::write(path(&broken), b"bad database").unwrap();
    Connection::open(path(&missing))
        .unwrap()
        .execute("DELETE FROM database_metadata", [])
        .unwrap();
    let restored = Service::on_disk(root, config()).unwrap();
    assert_eq!(restored.databases(OWNER).unwrap().len(), 1);
    assert!(!path(&missing).exists());
    verify_record(&resolve(&restored, OWNER, "healthy"));
    let fresh = resolve(&restored, OWNER, "broken");
    assert_ne!(fresh.identity().generation, broken.identity().generation);
    seed(&fresh);
}

#[test]
fn file_estimate_survives_pending_and_busy_open_and_is_replaced_once() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "first");
    seed(&first);
    seed(&resolve(&service, OWNER, "second"));
    let expected = service.databases(OWNER).unwrap();
    let total = service.owner_usage_bytes(OWNER).unwrap();
    service.shutdown().unwrap();

    let service = Service::on_disk(root, config()).unwrap();
    assert_eq!(service.databases(OWNER).unwrap(), expected);
    let sibling = resolve(&service, OWNER, "second");
    let locked = rusqlite::Connection::open(path(&first)).unwrap();
    locked.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; SELECT version FROM database_metadata;").unwrap();
    let (arrive, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    service
        .catalog_for_test()
        .on_boundary(Boundary::Opening, move || {
            arrive.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
        });
    let (tx, rx) = mpsc::channel();
    let cold = service
        .resolve(OWNER.to_vec(), "first".into(), move |msg| {
            tx.send(msg).unwrap()
        })
        .unwrap();
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    let check = || {
        assert_eq!(service.databases(OWNER).unwrap(), expected);
        assert_eq!(service.database_version(OWNER, "first").unwrap(), Some(1));
        assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), total);
    };
    check();
    resume.send(()).unwrap();
    assert!(matches!(receive(&rx).result, Err(IndexedDbError::Io(_))));
    assert!(cold.committed().is_none());
    check();
    let lease = queue(&sibling, "a", TransactionMode::ReadWrite);
    start(&sibling, "a", TransactionMode::ReadWrite, &lease);
    write(&sibling, &[7; 65536]);
    let committed_usage = service.owner_usage_bytes(OWNER).unwrap();
    assert!(matches!(
        execute(
            &sibling,
            Command::Commit {
                transaction: TX,
                quota: Some(QuotaCheck {
                    quota: total,
                    committed_usage
                })
            }
        ),
        Err(IndexedDbError::QuotaExceeded { .. })
    ));
    drop(locked);
    let active = resolve(&service, OWNER, "first");
    assert_eq!(active.id(), cold.id());
    check();
    verify_record(&active);
    execute(&active, Command::DeleteDatabase).unwrap();
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), pages(&sibling));
    assert_eq!(service.database_version(OWNER, "first").unwrap(), None);
}

#[test]
fn cold_schema_corruption_retires_only_the_damaged_generation() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "broken");
    seed(&first);
    seed(&resolve(&service, OWNER, "healthy"));
    service.shutdown().unwrap();
    let file = path(&first);
    rusqlite::Connection::open(&file).unwrap().execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE object_stores SET name=X'00' WHERE store_id=(SELECT min(store_id) FROM object_stores)").unwrap();
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    assert_eq!(service.databases(OWNER).unwrap().len(), 2);
    let sibling = resolve(&service, OWNER, "healthy");
    let (tx, rx) = mpsc::channel();
    let failed = service
        .resolve(OWNER.to_vec(), "broken".into(), move |msg| {
            tx.send(msg).unwrap()
        })
        .unwrap();
    assert!(matches!(
        receive(&rx).result,
        Err(IndexedDbError::Corruption(_))
    ));
    assert!(failed.is_closed());
    assert!(!file.exists());
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    assert_eq!(service.database_version(OWNER, "broken").unwrap(), None);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), pages(&sibling));
    verify_record(&sibling);
    let replacement = resolve(&service, OWNER, "broken");
    assert_ne!(
        replacement.identity().generation,
        first.identity().generation
    );
    assert_eq!(replacement.committed().unwrap().version, 0);
    seed(&replacement);
    service.shutdown().unwrap();
    let service = Service::on_disk(root, config()).unwrap();
    verify_record(&resolve(&service, OWNER, "broken"));
    verify_record(&resolve(&service, OWNER, "healthy"));
}

#[test]
fn point_open_reuses_the_probed_connection_and_avoids_double_charging() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    seed(&resolve(&service, OWNER, "one"));
    seed(&resolve(&service, OWNER, "two"));
    let expected = service.databases(OWNER).unwrap();
    let total = service.owner_usage_bytes(OWNER).unwrap();
    service.shutdown().unwrap();

    let service = Service::on_disk(root, config()).unwrap();
    // A second SQLite open of the target would hit this failure.
    service.catalog_for_test().interrupt_at(Boundary::Opening);
    let first = resolve(&service, OWNER, "one");
    verify_record(&first);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), total);
    assert_eq!(service.databases(OWNER).unwrap(), expected);
    let first_bytes = pages(&first);
    execute(&first, Command::DeleteDatabase).unwrap();
    assert_eq!(
        service.owner_usage_bytes(OWNER).unwrap(),
        total - first_bytes
    );
}

#[test]
fn cancelled_discovery_cannot_create_a_database_for_an_abandoned_request() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let service = Service::on_disk(root.clone(), config()).unwrap();
    let request = service
        .queue_connection_request(OWNER, "unused", Arc::new(|| {}))
        .unwrap();
    let (arrive, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let (finish, reply) = mpsc::channel();
    let timeout = Duration::from_secs(10);
    service
        .catalog_for_test()
        .on_boundary(Boundary::Discovered, move || {
            arrive.send(()).unwrap();
            wait.recv_timeout(timeout).unwrap();
        });
    service
        .request_database(
            OWNER.to_vec(),
            "unused".into(),
            true,
            request.handle().clone(),
            move |result| finish.send(result.is_err()).unwrap(),
        )
        .unwrap();
    entered.recv_timeout(timeout).unwrap();
    drop(request);
    resume.send(()).unwrap();
    assert!(reply.recv_timeout(timeout).unwrap());
    assert!(service.registry.lock().entries.is_empty());
    assert_eq!(
        fs::read_dir(root.join("flat").join("live"))
            .unwrap()
            .count(),
        0
    );
    seed(&resolve(&service, OWNER, "unused"));
}

#[test]
fn discovery_limits_disk_access_to_the_requested_name_or_owner() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "first");
    let sibling = resolve(&service, OWNER, "sibling");
    let foreign = resolve(&service, b"other", "foreign");
    for client in [&first, &sibling, &foreign] {
        seed(client);
    }
    let usage = service.owner_usage_bytes(OWNER).unwrap();
    service.shutdown().unwrap();
    // A future schema in a sibling must only be observed by a wider scan.
    let stamp = |client: &DatabaseClient, version: u32| {
        let db = rusqlite::Connection::open(path(client)).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
    };
    stamp(&sibling, SCHEMA_VERSION + 1);
    stamp(&foreign, SCHEMA_VERSION + 1);
    let restored = Service::on_disk(root, config()).unwrap();
    assert_eq!(restored.database_version(OWNER, "first").unwrap(), Some(1));
    assert!(restored.databases(OWNER).is_err());
    stamp(&sibling, SCHEMA_VERSION);
    let set_application = |value: i32| {
        rusqlite::Connection::open(path(&sibling))
            .unwrap()
            .pragma_update(None, "application_id", value)
            .unwrap();
    };
    set_application(1234);
    assert!(restored.databases(OWNER).is_err());
    assert!(path(&sibling).exists());
    set_application(0);
    assert_eq!(restored.databases(OWNER).unwrap().len(), 2);
    assert_eq!(restored.owner_usage_bytes(OWNER).unwrap(), usage);
    assert!(restored.registry.lock().entries.is_empty());
    verify_record(&resolve(&restored, OWNER, "first"));
    assert_eq!(restored.registry.lock().entries.len(), 1);
    assert_eq!(restored.owner_usage_bytes(OWNER).unwrap(), usage);
    restored
        .prepare_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(restored.databases(OWNER).unwrap().is_empty());
    assert!(!path(&sibling).exists());
    assert!(path(&foreign).exists());
}

#[test]
fn owner_clear_fences_a_completed_scan_before_publication() {
    let dir = Directory::new();
    let root = dir.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let original = resolve(&service, OWNER, "records");
    seed(&original);
    service.shutdown().unwrap();
    let restored = Service::on_disk(root, config()).unwrap();
    let (arrive, entered) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let (finish, receipt) = mpsc::channel();
    let timeout = Duration::from_secs(10);
    restored
        .catalog_for_test()
        .on_boundary(Boundary::Discovered, move || {
            arrive.send(()).unwrap();
            wait.recv_timeout(timeout).unwrap();
        });
    restored
        .request_discovery(OWNER.to_vec(), move |result| finish.send(result).unwrap())
        .unwrap();
    entered.recv_timeout(timeout).unwrap();
    let clear = restored.prepare_clear_owner(OWNER.to_vec()).unwrap();
    let task = std::thread::spawn(move || clear.execute());
    assert!(restored.databases(b"another-owner").unwrap().is_empty());
    assert!(!task.is_finished());
    release.send(()).unwrap();
    assert!(receipt.recv_timeout(timeout).unwrap().is_err());
    task.join().unwrap().unwrap();
    assert!(restored.databases(OWNER).unwrap().is_empty());
    assert!(!path(&original).exists());
    let rebuilt = resolve(&restored, OWNER, "records");
    assert_ne!(
        rebuilt.identity().generation,
        original.identity().generation
    );
    seed(&rebuilt);
}
