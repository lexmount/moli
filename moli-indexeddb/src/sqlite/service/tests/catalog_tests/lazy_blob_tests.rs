use super::*;
use moli_file_api::BlobData;

mod commit_tests;
mod shutdown_tests;

fn read_async(blob: &BlobData) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    blob.read_all(Box::new(move |result| {
        let _ = sender.send(result);
    }));
    receiver
}

fn read_result(receiver: &mpsc::Receiver<std::io::Result<Vec<u8>>>) -> std::io::Result<Vec<u8>> {
    receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("Blob read must complete after the owner closes")
}

fn committed_blob(client: &DatabaseClient) -> BlobData {
    initialize(client);
    let write = queue(client, "a", TransactionMode::ReadWrite);
    start(client, "a", TransactionMode::ReadWrite, &write);
    put_blob(client, b"survives database retirement".to_vec());
    commit(client);
    let read = queue(client, "a", TransactionMode::ReadOnly);
    start(client, "a", TransactionMode::ReadOnly, &read);
    let blob = read_blob(client);
    commit(client);
    assert!(blob.as_bytes().is_none());
    blob
}

fn blob_value(bytes: impl Into<BlobData>) -> crate::IndexedDbValue {
    crate::IndexedDbValue::new(
        vec![1],
        vec![crate::IndexedDbExternalObject::Blob {
            bytes: bytes.into(),
            mime_type: "application/octet-stream".into(),
        }],
    )
}

fn put_blob(client: &DatabaseClient, bytes: impl Into<BlobData>) {
    execute(
        client,
        Command::Write {
            transaction: TX,
            store: store_by_name(client, "a"),
            key: Some(1.into()),
            value: blob_value(bytes),
            indexes: Vec::new(),
            add_only: false,
        },
    )
    .unwrap();
}

fn read_blob(client: &DatabaseClient) -> BlobData {
    let CommandResult::Records(records) = execute(
        client,
        Command::Query {
            transaction: TX,
            store: store_by_name(client, "a"),
            query: Query {
                blob_references: true,
                ..Default::default()
            },
        },
    )
    .unwrap() else {
        panic!("Blob query");
    };
    let crate::IndexedDbExternalObject::Blob { bytes, .. } =
        &records[0].value.as_ref().unwrap().external_objects()[0]
    else {
        panic!("Blob attachment");
    };
    bytes.clone()
}

fn commit(client: &DatabaseClient) {
    execute(
        client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

fn replace_chunk_for_test(client: &DatabaseClient, bytes: Vec<u8>) {
    with_database(client, move |database| {
        database
            .connection
            .execute("UPDATE blob_chunks SET bytes=?1 WHERE chunk_no=(SELECT max(chunk_no) FROM blob_chunks)", [bytes])
            .unwrap();
    });
}

fn begin_blob(client: &DatabaseClient, mode: TransactionMode) -> TransactionRequestLease {
    let lease = queue(client, "a", mode);
    start(client, "a", mode, &lease);
    lease
}

pub(super) fn assert_counts(client: &DatabaseClient, links: i64, objects: i64, chunks: i64) {
    with_database(client, move |db| {
        let counts = db
            .connection
            .query_row(
                "SELECT (SELECT count(*) FROM record_objects),
                    (SELECT count(*) FROM external_objects),
                    (SELECT count(*) FROM blob_chunks)",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(counts, (links, objects, chunks));
    });
}

#[test]
fn blob_survives_delete_and_reuse_of_the_same_sqlite_path() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let mut retained = Vec::new();
    for byte in [3, 5] {
        let client = resolve(&service, OWNER, "same");
        initialize(&client);
        let write = queue(&client, "a", TransactionMode::ReadWrite);
        start(&client, "a", TransactionMode::ReadWrite, &write);
        put_blob(&client, vec![byte; 2 * CHUNK_BYTES]);
        commit(&client);
        let read = queue(&client, "a", TransactionMode::ReadOnly);
        start(&client, "a", TransactionMode::ReadOnly, &read);
        retained.push(read_blob(&client));
        commit(&client);
        if byte == 3 {
            execute(&client, Command::DeleteDatabase).unwrap();
        }
    }
    assert_eq!(
        retained[0].read_blocking().unwrap(),
        vec![3; 2 * CHUNK_BYTES]
    );
    assert_eq!(
        retained[1].read_blocking().unwrap(),
        vec![5; 2 * CHUNK_BYTES]
    );
}

#[test]
fn unlink_skips_corrupt_chunks_and_only_affected_reads_fail() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "bad-chunk");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, vec![7; CHUNK_BYTES + 4096]);
    commit(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let blob = read_blob(&client);
    replace_chunk_for_test(&client, vec![0]);
    execute(
        &client,
        Command::Delete {
            transaction: TX,
            store: store_by_name(&client, "a"),
            range: Default::default(),
        },
    )
    .unwrap();
    commit(&client);
    assert_counts(&client, 0, 1, 2);
    assert_eq!(blob.slice(0..5).read_blocking().unwrap(), [7; 5]);
    assert!(blob.read_blocking().is_err());
    replace_chunk_for_test(&client, vec![7; 4096]);
    service.shutdown().unwrap();
    assert_eq!(blob.read_blocking().unwrap(), vec![7; CHUNK_BYTES + 4096]);
}

#[test]
fn lazy_sql_blob_slices_keep_the_connection_after_web_close_and_service_shutdown() {
    let directory = Directory::new();
    let mut service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "lazy-body");
    let connection = client.open_connection_for_test(Arc::new(|| {})).unwrap();
    initialize(&client);
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    let expected: Vec<_> = (0..CHUNK_BYTES * 3 + 17)
        .map(|index| (index % 251) as u8)
        .collect();
    put_blob(&client, expected.clone());
    commit(&client);
    let read = queue(&client, "a", TransactionMode::ReadOnly);
    start(&client, "a", TransactionMode::ReadOnly, &read);
    let blob = read_blob(&client);
    assert_eq!(blob.len(), expected.len());
    assert!(
        blob.as_bytes().is_none(),
        "query returned a source, not its body"
    );
    commit(&client);
    let (send, receive) = mpsc::channel();
    connection
        .close(move |reply| send.send(reply).unwrap())
        .unwrap();
    receive
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert!(physical_connection(&client));
    reap_idle(&service);
    assert!(physical_connection(&client));
    let range = CHUNK_BYTES - 3..CHUNK_BYTES + 5;
    assert_eq!(
        blob.slice(range.clone()).read_blocking().unwrap(),
        expected[range]
    );
    assert!(
        physical_connection(&client),
        "Blob reads reuse the idle grace period"
    );
    reap_idle(&service);
    assert!(
        physical_connection(&client),
        "a live Blob pins the physical connection"
    );
    service.shutdown().unwrap();
    assert_eq!(blob.read_blocking().unwrap(), expected);
}

#[test]
fn lazy_blob_keeps_deleted_and_uncommitted_content_across_abort() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "blob-rollback");
    initialize(&client);
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    put_blob(&client, b"old".to_vec());
    commit(&client);
    let read = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &read);
    let old = read_blob(&client);
    assert!(old.as_bytes().is_none());
    execute(
        &client,
        Command::Delete {
            transaction: TX,
            store: store_by_name(&client, "a"),
            range: Default::default(),
        },
    )
    .unwrap();
    assert_eq!(old.read_blocking().unwrap(), b"old");
    put_blob(&client, b"uncommitted".to_vec());
    let new = read_blob(&client);
    assert!(
        new.as_bytes().is_some(),
        "uncommitted object IDs cannot outlive their transaction"
    );
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert_eq!(old.read_blocking().unwrap(), b"old");
    assert_eq!(new.read_blocking().unwrap(), b"uncommitted");
    let next = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &next);
    put_blob(&client, b"replacement".to_vec());
    commit(&client);
    service.shutdown().unwrap();
    assert_eq!(old.read_blocking().unwrap(), b"old");
    assert_eq!(new.read_blocking().unwrap(), b"uncommitted");
}

#[test]
fn lazy_blob_metadata_does_not_read_corrupt_body_and_read_reports_the_error() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "blob-corruption");
    initialize(&client);
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    put_blob(&client, vec![7; 4096]);
    commit(&client);
    with_database(&client, |database| {
        database
            .connection
            .execute("UPDATE blob_chunks SET bytes=x'00'", [])
            .unwrap();
    });
    let read = queue(&client, "a", TransactionMode::ReadOnly);
    start(&client, "a", TransactionMode::ReadOnly, &read);
    let blob = read_blob(&client);
    assert_eq!(blob.len(), 4096);
    commit(&client);
    assert!(blob.read_blocking().is_err());
    service.shutdown().unwrap();
    assert!(blob.read_blocking().is_err());
}

#[test]
fn releasing_an_unlinked_blob_updates_the_committed_page_estimate() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "blob-charge");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, vec![7; 5 * CHUNK_BYTES]);
    commit(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let old = read_blob(&client);
    put_blob(&client, b"new".to_vec());
    commit(&client);
    let pinned = service.owner_usage_bytes(OWNER).unwrap();
    drop(old);
    // This FIFO turn also drains any outstanding lease releases.
    let actual = pages(&client);
    assert!(actual < pinned);
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), actual);
}

#[test]
fn large_blob_survives_abort_replacement_and_owner_clear() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "large-preservation");
    initialize(&client);
    let bytes: Vec<_> = (0..5 * CHUNK_BYTES + 11).map(|i| (i % 251) as u8).collect();
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    put_blob(&client, bytes.clone());
    commit(&client);
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    let handed_out = read_blob(&client);
    put_blob(&client, b"aborted".to_vec());
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert_eq!(handed_out.read_blocking().unwrap(), bytes);
    let write = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &write);
    let before = read_blob(&client);
    put_blob(&client, b"new".to_vec());
    commit(&client);
    service
        .request_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(client.is_retired());
    drop(service);
    let cross = CHUNK_BYTES - 17..CHUNK_BYTES + 42;
    for blob in [handed_out, before] {
        assert_eq!(
            blob.slice(cross.clone()).read_blocking().unwrap(),
            bytes[cross.clone()]
        );
        assert_eq!(blob.read_blocking().unwrap(), bytes);
    }
}

#[test]
fn writing_a_whole_blob_back_links_both_records_until_the_last_unlink() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "links");
    let blob = committed_blob(&client);
    let store = store_by_name(&client, "a");
    let attachment = |bytes, mime: &str| crate::IndexedDbExternalObject::Blob {
        bytes,
        mime_type: mime.into(),
    };
    let mime = "application/octet-stream";
    let original = attachment(blob.clone(), mime);
    let slice = attachment(blob.slice(0..5), mime);
    let retyped = attachment(blob.clone(), "other/type");
    with_database(&client, move |db| {
        let generation = db.owner.upgrade().unwrap();
        assert!(generation.linked_object(&slice).is_none());
        assert!(generation.linked_object(&retyped).is_none());
    });
    let other = original.clone();
    with_database(&resolve(&service, OWNER, "other"), move |db| {
        assert!(db.owner.upgrade().unwrap().linked_object(&other).is_none());
    });

    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let write = Command::Write {
        transaction: TX,
        store,
        key: Some(2.into()),
        value: crate::IndexedDbValue::new(vec![1], vec![original]),
        indexes: vec![],
        add_only: false,
    };
    execute(&client, write).unwrap();
    assert_counts(&client, 2, 1, 1);
    commit(&client);
    drop(blob);
    assert_counts(&client, 2, 1, 1);

    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let delete = |upper| {
        execute(
            &client,
            Command::Delete {
                transaction: TX,
                store,
                range: crate::KeyRange {
                    upper: Some(upper),
                    ..Default::default()
                },
            },
        )
        .unwrap();
    };
    delete(1.into());
    assert_counts(&client, 1, 1, 1);
    let remaining = read_blob(&client);
    assert_eq!(
        remaining.read_blocking().unwrap(),
        b"survives database retirement"
    );
    drop(remaining);
    delete(2.into());
    commit(&client);
    assert_counts(&client, 0, 0, 0);
}

#[test]
fn staged_blobs_share_input_across_failed_requests_and_only_final_bytes_commit() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "staged-blobs");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let write = |bytes| {
        execute(
            &client,
            Command::Write {
                transaction: TX,
                store: store_by_name(&client, "a"),
                key: Some(1.into()),
                value: crate::IndexedDbValue::new(
                    vec![2],
                    vec![crate::IndexedDbExternalObject::Blob {
                        bytes,
                        mime_type: String::new(),
                    }],
                ),
                indexes: vec![],
                add_only: false,
            },
        )
    };
    let original = BlobData::from(vec![3; CHUNK_BYTES * 3]);
    write(original.clone()).unwrap();
    let delivered = read_blob(&client);
    assert_eq!(delivered.identity_hash(), original.identity_hash());
    assert_counts(&client, 1, 1, 0);
    with_database(&client, |db| {
        db.connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_link BEFORE INSERT ON record_objects
             BEGIN SELECT raise(ABORT, 'link failed'); END;",
            )
            .unwrap();
    });
    assert!(matches!(
        write(vec![4; CHUNK_BYTES].into()),
        Err(IndexedDbError::Constraint(_))
    ));
    with_database(&client, |db| {
        db.connection
            .execute_batch("DROP TRIGGER fail_link")
            .unwrap()
    });
    assert_eq!(read_blob(&client).identity_hash(), original.identity_hash());
    put_blob(&client, b"final".to_vec());
    assert_counts(&client, 1, 1, 0);
    commit(&client);
    assert_counts(&client, 1, 1, 1);
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let final_blob = read_blob(&client);
    commit(&client);
    assert!(final_blob.as_bytes().is_none());
    assert_eq!(final_blob.read_blocking().unwrap(), b"final");
    assert_eq!(delivered.as_bytes().unwrap(), original.as_bytes().unwrap());
}

#[test]
fn late_chunk_write_failure_rolls_back_metadata_and_leaves_delivered_data_readable() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "failed-commit");
    let original = committed_blob(&client);
    let usage = pages(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, vec![5; CHUNK_BYTES + 42]);
    let replacement = read_blob(&client);
    with_database(&client, |db| {
        db.connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_second BEFORE INSERT ON blob_chunks
             WHEN new.chunk_no=1 BEGIN SELECT raise(ABORT, 'chunk write failed'); END;",
            )
            .unwrap();
    });
    assert!(
        execute(
            &client,
            Command::Commit {
                transaction: TX,
                quota: None
            }
        )
        .is_err()
    );
    assert_eq!(pages(&client), usage);
    drop(original);
    assert_counts(&client, 1, 1, 1);
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let restored = read_blob(&client);
    commit(&client);
    assert_eq!(
        restored.read_blocking().unwrap(),
        b"survives database retirement"
    );
    assert_eq!(
        replacement
            .slice(CHUNK_BYTES..CHUNK_BYTES + 42)
            .read_blocking()
            .unwrap(),
        [5; 42]
    );
}

#[test]
fn last_slice_release_during_an_unrelated_aborted_write_reclaims_only_orphans() {
    let directory = Directory::new();
    let service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "release");
    let old = committed_blob(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let slice = read_blob(&client).slice(9..17);
    put_blob(&client, b"replacement".to_vec());
    commit(&client);
    drop(old);
    assert_counts(&client, 1, 2, 2);
    reap_idle(&service);
    assert!(physical_connection(&client));
    assert_eq!(slice.read_blocking().unwrap(), b"database");
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, b"aborted".to_vec());
    drop(slice);
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert_counts(&client, 1, 1, 1);
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let replacement = read_blob(&client);
    commit(&client);
    assert_eq!(replacement.read_blocking().unwrap(), b"replacement");
}

fn assert_no_trash(root: &Path) {
    assert_eq!(fs::read_dir(root.join("flat/trash")).unwrap().count(), 0);
}

fn wait_for_close(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while ConnectionOwner::inspect(path, |_| ()).is_some() {
        assert!(Instant::now() < deadline, "leaked SQLite owner {path:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn expired_lease_replacement_still_reclaims_after_relink_rollback() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "relink");
    initialize(&client);
    let old = orphan_for_crash(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, old.clone());
    assert_counts(&client, 1, 1, 2);
    with_database(&client, |db| db.owner.upgrade().unwrap().expire_source());
    let renewed = read_blob(&client);
    drop(old);
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert_counts(&client, 0, 1, 2);
    drop(renewed);
    assert_counts(&client, 0, 0, 0);
}

#[test]
fn equivalent_catalog_root_recovers_the_same_connection_after_reset() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    fs::create_dir(directory.0.join("sub")).unwrap();
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let live = resolve(&service, OWNER, "live");
    initialize(&live);
    let unlinked = orphan_for_crash(&live);
    let deleted = resolve(&service, OWNER, "gone");
    let held = committed_blob(&deleted);
    execute(&deleted, Command::DeleteDatabase).unwrap();
    assert_no_trash(&root);
    service.shutdown().unwrap();
    let reopened = Service::on_disk(
        directory.0.join("sub").join("..").join("idb-lite"),
        config(),
    )
    .unwrap();
    assert_eq!(held.slice(9..17).read_blocking().unwrap(), b"database");
    assert_eq!(unlinked.slice(0..3).read_blocking().unwrap(), [7; 3]);
    drop(unlinked);
    assert_counts(&resolve(&reopened, OWNER, "live"), 0, 0, 0);
    drop(held);
    wait_for_close(&path(&deleted));
}

#[test]
fn flat_file_survives_reset_relink_and_cold_recovery() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "legacy");
    drop(committed_blob(&first));
    let file = path(&first);
    service.shutdown().unwrap();
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "legacy");
    assert_eq!(client.identity(), first.identity());
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let old = read_blob(&client);
    commit(&client);
    execute(&client, Command::DeleteDatabase).unwrap();
    let new = resolve(&service, OWNER, "legacy");
    assert_eq!(path(&new), file);
    assert_ne!(new.identity(), first.identity());
    initialize(&new);
    let _write = begin_blob(&new, TransactionMode::ReadWrite);
    put_blob(&new, old.clone());
    commit(&new);
    assert_counts(&new, 1, 1, 1);
    execute(&new, Command::DeleteDatabase).unwrap();
    assert_eq!(old.slice(9..17).read_blocking().unwrap(), b"database");
    drop(old);
    wait_for_close(&file);
    service.shutdown().unwrap();

    let service = Service::on_disk(root, config()).unwrap();
    assert_eq!(service.database_version(OWNER, "legacy").unwrap(), None);
    let reopened = resolve(&service, OWNER, "legacy");
    assert_eq!(path(&reopened), file);
    assert_ne!(reopened.identity(), new.identity());
    assert_counts(&reopened, 0, 0, 0);
}

#[test]
fn failed_in_place_delete_preserves_the_original_version_and_record() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "uncertain");
    let blob = committed_blob(&client);
    with_database(&client, |db| {
        db.connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_reset BEFORE UPDATE OF generation ON database_metadata
         BEGIN SELECT RAISE(ABORT, 'fail reset'); END;",
            )
            .unwrap()
    });
    assert!(execute(&client, Command::DeleteDatabase).is_err());
    service.shutdown().unwrap();
    assert_no_trash(&root);
    let recovered = Service::on_disk(root, config()).unwrap();
    assert_eq!(
        recovered.database_version(OWNER, "uncertain").unwrap(),
        Some(1)
    );
    let reopened = resolve(&recovered, OWNER, "uncertain");
    assert_eq!(reopened.identity(), client.identity());
    assert_counts(&reopened, 1, 1, 1);
    assert_eq!(blob.slice(9..17).read_blocking().unwrap(), b"database");
}

#[test]
fn same_file_and_connection_survive_delete_name_reuse_and_service_restart() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let first = resolve(&service, OWNER, "same");
    let old = committed_blob(&first);
    execute(&first, Command::Close).unwrap();
    let second = resolve(&service, OWNER, "same");
    let _write = begin_blob(&second, TransactionMode::ReadWrite);
    put_blob(&second, vec![9; CHUNK_BYTES * 4]);
    commit(&second);
    assert_counts(&second, 1, 2, 5);
    service.shutdown().unwrap();
    assert_eq!(old.slice(9..17).read_blocking().unwrap(), b"database");

    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let third = resolve(&service, OWNER, "same");
    assert_counts(&third, 1, 2, 5);
    let _read = begin_blob(&third, TransactionMode::ReadOnly);
    let recent = read_blob(&third);
    commit(&third);
    assert_eq!(old.slice(9..17).read_blocking().unwrap(), b"database");
    execute(&third, Command::DeleteDatabase).unwrap();
    assert!(path(&third).exists());
    assert!(third.is_closed());
    assert!(matches!(
        third.submit(Command::Abort { transaction: TX }, |_| {}),
        Err(DispatchError::Closed)
    ));
    assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
    assert_no_trash(&root);
    let owner = ConnectionOwner::inspect(&path(&third), |db| db.owner.clone()).unwrap();
    let new = resolve(&service, OWNER, "same");
    assert_ne!(first.identity().generation, new.identity().generation);
    assert_eq!(path(&third), path(&new));
    assert_eq!(new.committed().unwrap().version, 0);
    with_database(&new, move |db| {
        assert!(std::sync::Weak::ptr_eq(&owner, &db.owner))
    });
    assert_counts(&new, 0, 2, 5);
    let new_blob = committed_blob(&new);
    assert_counts(&new, 1, 3, 6);
    service.shutdown().unwrap();

    let service = Service::on_disk(root.clone(), config()).unwrap();
    assert_no_trash(&root);
    assert_eq!(service.databases(OWNER).unwrap().len(), 1);
    assert_eq!(
        recent
            .slice(CHUNK_BYTES - 1..CHUNK_BYTES + 1)
            .read_blocking()
            .unwrap(),
        [9; 2]
    );
    drop(recent);
    assert_eq!(
        old.read_blocking().unwrap(),
        b"survives database retirement"
    );
    drop(old);
    assert_counts(&resolve(&service, OWNER, "same"), 1, 1, 1);
    assert_eq!(
        new_blob.read_blocking().unwrap(),
        b"survives database retirement"
    );
}

pub(super) fn orphan_for_crash(client: &DatabaseClient) -> BlobData {
    let _write = begin_blob(client, TransactionMode::ReadWrite);
    put_blob(client, vec![7; CHUNK_BYTES + 3]);
    commit(client);
    let _write = begin_blob(client, TransactionMode::ReadWrite);
    let old = read_blob(client);
    execute(
        client,
        Command::Write {
            transaction: TX,
            store: store_by_name(client, "a"),
            key: Some(1.into()),
            value: b"keep".to_vec().into(),
            indexes: vec![],
            add_only: false,
        },
    )
    .unwrap();
    commit(client);
    assert_counts(client, 0, 1, 2);
    old
}

#[test]
fn prefix_clear_before_discovery_resets_pinned_files_and_retires_unpinned_siblings() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let mut service = Service::on_disk(root.clone(), config()).unwrap();
    let live = resolve(&service, OWNER, "live");
    let old = committed_blob(&live);
    let sibling = resolve(&service, OWNER, "sibling");
    seed(&sibling);
    seed(&resolve(&service, b"unrelated", "other"));
    service.shutdown().unwrap();

    // No names or clients have been discovered in the new service yet.
    let reopened = Service::on_disk(root, config()).unwrap();
    reopened
        .prepare_clear_owners_with_prefix(b"partition/default/".to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert!(reopened.databases(OWNER).unwrap().is_empty());
    assert_eq!(reopened.database_version(OWNER, "live").unwrap(), None);
    assert_eq!(reopened.owner_usage_bytes(OWNER).unwrap(), 0);
    assert!(!path(&sibling).exists());
    verify_record(&resolve(&reopened, b"unrelated", "other"));

    let replacement = resolve(&reopened, OWNER, "live");
    assert_eq!(path(&replacement), path(&live));
    assert_ne!(replacement.identity(), live.identity());
    assert_eq!(replacement.committed().unwrap().version, 0);
    assert_eq!(
        old.read_blocking().unwrap(),
        b"survives database retirement"
    );
    drop(old);
    assert_counts(&replacement, 0, 0, 0);
}

#[test]
fn small_lease_prunes_and_trims_reset_database_until_last_release() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "prune");
    let old = committed_blob(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    put_blob(&client, vec![1; 16 * CHUNK_BYTES]);
    commit(&client);
    reap_idle(&service);
    with_database(&client, |db| {
        db.connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap()
    });
    let before = fs::metadata(path(&client)).unwrap().len();
    assert!(before > 4 * 1024 * 1024);
    service
        .request_clear_owner(OWNER.to_vec())
        .unwrap()
        .execute()
        .unwrap();
    assert_no_trash(&root);
    let file = path(&client);
    assert!(fs::metadata(&file).unwrap().len() < before / 4);
    assert_eq!(
        old.read_blocking().unwrap(),
        b"survives database retirement"
    );
    drop(old);
    wait_for_close(&file);
    let reopened = resolve(&service, OWNER, "prune");
    assert_eq!(path(&reopened), file);
    assert_counts(&reopened, 0, 0, 0);
}
