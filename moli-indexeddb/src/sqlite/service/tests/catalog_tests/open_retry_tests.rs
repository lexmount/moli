use super::*;

fn try_create(service: &Service) -> (DatabaseClient, Completion) {
    let (sender, receiver) = mpsc::channel();
    let client = service
        .resolve(OWNER.to_vec(), "retry".into(), move |reply| {
            sender.send(reply).unwrap();
        })
        .unwrap();
    (client, receive(&receiver))
}

#[test]
fn creation_io_errors_retry_the_same_generation_at_each_publication_boundary() {
    for boundary in [Boundary::Allocated, Boundary::SchemaFull] {
        let directory = Directory::new();
        let root = directory.0.join("idb-lite");
        let mut service = Service::on_disk(root.clone(), config()).unwrap();
        service.catalog_for_test().interrupt_at(boundary);
        let (first, reply) = try_create(&service);
        let Err(IndexedDbError::Io(error)) = reply.result else {
            panic!("expected retryable I/O failure, got {:?}", reply.result);
        };
        assert!(first.state.failure.lock().is_none());
        if boundary == Boundary::SchemaFull {
            assert!(error.contains("full"), "{error}");
            // WAL setup has persisted a header, but the schema transaction ran out of pages.
            let file = path(&first);
            assert!(fs::metadata(&file).unwrap().len() > 0);
            let db = rusqlite::Connection::open(file).unwrap();
            let journal: String = db
                .pragma_query_value(None, "journal_mode", |r| r.get(0))
                .unwrap();
            assert_eq!(journal, "wal");
            let objects: i64 = db
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .unwrap();
            assert_eq!(objects, 0);
        }
        let again = resolve(&service, OWNER, "retry");
        assert_eq!(again.id(), first.id());
        assert_eq!(again.identity().generation, first.identity().generation);
        seed(&again);
        verify_record(&again);
        service.shutdown().unwrap();
        let recovered = Service::on_disk(root, config()).unwrap();
        verify_record(&resolve(&recovered, OWNER, "retry"));
    }
}

#[test]
fn failed_preparation_does_not_claim_an_occupied_path_on_retry() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    service.catalog_for_test().interrupt_at(Boundary::Allocated);
    let (client, reply) = try_create(&service);
    assert!(matches!(reply.result, Err(IndexedDbError::Io(_))));
    let file = path(&client);
    let wal = file.with_extension("sqlite-wal");
    fs::write(&file, b"unrelated").unwrap();
    fs::write(&wal, b"untouched").unwrap();
    assert!(matches!(
        try_create(&service).1.result,
        Err(IndexedDbError::InvalidState(_))
    ));
    assert_eq!(fs::read(file).unwrap(), b"unrelated");
    assert_eq!(fs::read(wal).unwrap(), b"untouched");
}

#[cfg(target_os = "linux")]
#[test]
fn fd_exhaustion_during_a_burst_recovers_after_normal_idle_maintenance() {
    const CHILD: &str = "MOLI_TEST_IDB_LOW_FD_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new("sh")
            .args(["-c", "ulimit -n 64; exec \"$@\"", "idb-low-fd-child"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "sqlite::service::tests::catalog_tests::open_retry_tests::fd_exhaustion_during_a_burst_recovers_after_normal_idle_maintenance", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "low-FD child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let mut pending = Vec::new();
    for index in 0..80 {
        let name = format!("burst-{index}");
        let (sender, receiver) = mpsc::channel();
        let client = service
            .resolve(OWNER.to_vec(), name.clone(), move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        pending.push((name, client, receiver));
    }
    let mut failed = Vec::new();
    let mut opened = Vec::new();
    for (name, client, receiver) in pending {
        match receive(&receiver).result {
            Ok(CommandResult::Metadata(_)) => opened.push(client),
            Err(IndexedDbError::Io(_)) => {
                assert!(
                    client.state.failure.lock().is_none(),
                    "temporary I/O must not poison registration"
                );
                failed.push((name, client));
            }
            other => panic!("unexpected burst result: {other:?}"),
        }
    }
    assert!(!failed.is_empty(), "the burst must exercise the FD limit");
    assert!(!opened.is_empty());
    // Observe the real maintenance task. Never reap manually or advance its
    // idle clock; no Web connections or transactions keep these files active.
    let deadline = Instant::now() + Duration::from_secs(15);
    while opened.iter().any(physical_connection) {
        assert!(
            Instant::now() < deadline,
            "normal maintenance did not release the descriptors"
        );
        std::thread::yield_now();
    }
    for (name, original) in failed.into_iter().take(4) {
        let retry = resolve(&service, OWNER, &name);
        assert_eq!(retry.id(), original.id());
        assert_eq!(retry.identity().generation, original.identity().generation);
        seed(&retry);
        verify_record(&retry);
    }
}
