use super::*;
use moli_browser_profile::BrowserProfile;
use moli_file_api::BlobData;
use moli_indexeddb::{
    DatabaseHandle, IndexedDbExternalObject, IndexedDbName, IndexedDbValue, ObjectStoreOptions,
    TransactionHandle, TransactionMode, TransactionRequestLease,
    sqlite::service::{Command, CommandResult, DatabaseClient, ServiceClient},
    sqlite::{Query, StoreId},
};
use std::{
    collections::BTreeSet,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TX: TransactionHandle = TransactionHandle::from_raw(7);
const SHUTDOWN_WATCHDOG: Duration = Duration::from_secs(60);

fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(SHUTDOWN_WATCHDOG)
        .expect("partition shutdown must progress after its explicit gate opens")
}

fn wait_for_submission_seal(
    storage: &moli_storage_service::StorageService,
    finished: &mpsc::Receiver<anyhow::Result<()>>,
) {
    let deadline = Instant::now() + SHUTDOWN_WATCHDOG;
    while !storage.indexed_db_submissions_closed_for_test() {
        assert!(matches!(
            finished.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(
            Instant::now() < deadline,
            "shutdown must seal IndexedDB submissions"
        );
        thread::yield_now();
    }
}

fn partition(root: &std::path::Path) -> StoragePartitionState {
    StoragePartitionState::open(Some(root)).unwrap()
}

fn execute(client: &DatabaseClient, command: Command) -> CommandResult {
    let (sender, receiver) = mpsc::channel();
    client
        .submit(command, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    receive(&receiver).result.unwrap()
}

fn database(service: &ServiceClient, owner: &[u8]) -> DatabaseClient {
    let (sender, receiver) = mpsc::channel();
    let client = service
        .resolve(owner.to_vec(), "records".into(), move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    receive(&receiver).result.unwrap();
    client
}

fn upgrade(client: &DatabaseClient, version: u64, store: &str) {
    execute(
        client,
        Command::Begin {
            transaction: TX,
            mode: TransactionMode::VersionChange,
            stores: BTreeSet::new(),
            version: Some(version),
            admission: None,
        },
    );
    execute(
        client,
        Command::CreateStore {
            store: client.allocate_store_id().unwrap(),
            transaction: TX,
            name: store.into(),
            options: ObjectStoreOptions::default(),
        },
    );
}

struct Gate(Option<mpsc::Sender<()>>);
impl Drop for Gate {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            let _ = release.send(());
        }
    }
}

#[test]
fn partition_shutdown_retires_retained_sql_handles_before_releasing_the_profile_lock() {
    let root = TempProfileDir::new("sqlite-shutdown");
    let partition = partition(&root.path);
    let manager = partition.indexed_db_manager.clone();
    let service = manager.lock().sqlite_service();
    let client = database(&service, b"shutdown-owner");
    upgrade(&client, 1, "kept");
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    );
    upgrade(&client, 2, "discarded");
    let (entered, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let gate = Gate(Some(release));
    client
        .submit(
            Command::Count {
                transaction: TX,
                store: client.committed().unwrap().stores
                    [&moli_indexeddb::IndexedDbName::from("kept")]
                    .id,
                source: Default::default(),
                range: Default::default(),
            },
            move |_| {
                entered.send(()).unwrap();
                receive(&resume);
            },
        )
        .unwrap();
    receive(&waiting);
    let (done, finished) = mpsc::channel();
    let owner = thread::spawn(move || {
        drop(partition);
        let _ = done.send(());
    });
    let deadline = Instant::now() + SHUTDOWN_WATCHDOG;
    while !service.is_closed() {
        assert!(
            matches!(finished.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "profile was released while its retained SQL owner remained open"
        );
        assert!(
            Instant::now() < deadline,
            "partition must request SQL shutdown"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        BrowserProfile::open(&root.path).is_err(),
        "profile lock must cover pending SQL finalizers"
    );
    assert!(matches!(
        finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(gate);
    receive(&finished);
    owner.join().unwrap();
    assert!(client.is_retired());
    assert!(
        manager.lock().sqlite_service().is_closed(),
        "closed SQL owners must not revert to the legacy backend"
    );
    assert!(
        client
            .submit(Command::Abort { transaction: TX }, |_| {})
            .is_err()
    );
    // Retaining the old manager/client no longer pins SQLite files or the lock.
    let _profile = BrowserProfile::open(&root.path).unwrap();
    let reopened_manager = moli_renderer_v8::new_sqlite_indexed_db_manager(
        root.path.join("partitions/default/idb-lite"),
        Default::default(),
    )
    .unwrap();
    let reopened = reopened_manager.lock().sqlite_service();
    let kept = database(&reopened, b"shutdown-owner");
    let metadata = kept.committed().unwrap();
    assert_eq!(metadata.version, 1);
    assert!(
        metadata
            .stores
            .contains_key(&moli_indexeddb::IndexedDbName::from("kept"))
    );
    assert!(
        !metadata
            .stores
            .contains_key(&moli_indexeddb::IndexedDbName::from("discarded"))
    );
}

#[test]
fn partition_shutdown_finishes_accepted_bucket_cleanup_before_closing_sql() {
    let root = TempProfileDir::new("sqlite-cleanup-shutdown");
    let partition = partition(&root.path);
    let store = partition.storage_bucket_store.clone();
    let identity = store
        .lock()
        .open_bucket("shutdown-owner", "remove")
        .unwrap();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    let client = database(&service, identity.indexed_db_storage_key().as_bytes());
    upgrade(&client, 1, "kept");
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    );
    let quota = partition
        .storage_service
        .reserve_quota_commit(&identity.locator());
    store
        .lock()
        .delete_bucket(identity.storage_key(), identity.name())
        .unwrap();
    let (sender, receiver) = mpsc::channel();
    let cleanup_store = store.clone();
    let closing_service = service.clone();
    moli_storage_service::prepare_sql_bucket_deletion(&store, &identity)
        .unwrap()
        .unwrap()
        .dispatch(move |result| {
            let _ = sender.send(result);
        })
        .unwrap();
    let (done, finished) = mpsc::channel();
    let owner = thread::spawn(move || {
        partition
            .shutdown_with_indexed_db_check(|| {
                assert!(cleanup_store.lock().pending_deletions().is_empty());
                assert!(!closing_service.is_closed());
            })
            .unwrap();
        drop(partition);
        let _ = done.send(());
    });
    assert!(BrowserProfile::open(&root.path).is_err());
    assert!(matches!(
        finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(quota);
    let result = receive(&receiver);
    assert!(
        result.result.is_ok(),
        "accepted cleanup must run while SQL is still available"
    );
    receive(&finished);
    owner.join().unwrap();
    assert!(store.usage_for_origin("shutdown-owner").is_err());
    assert!(client.is_retired() && service.is_closed());
    let _profile = BrowserProfile::open(&root.path).unwrap();
}

#[test]
fn shutdown_drains_bucket_recovery_admitted_by_a_cold_opfs_read() {
    use moli_storage_service::{OpfsPath, StorageService};

    let root = TempProfileDir::new("cold-opfs-shutdown");
    let (locator, file, removed_owner) = {
        let partition = partition(&root.path);
        let store = &partition.storage_bucket_store;
        let read_bucket = store.lock().open_bucket("owner", "read").unwrap();
        let remove_bucket = store.lock().open_bucket("owner", "remove").unwrap();
        let locator = read_bucket.locator();
        let key = StorageService::opfs_bucket_key(&locator).unwrap();
        let file = partition
            .storage_service
            .with_opfs(|opfs| opfs.get_file(&key, &OpfsPath::root(), "kept", true))
            .unwrap();
        let service = partition.indexed_db_manager.lock().sqlite_service();
        let removed_owner = remove_bucket.indexed_db_storage_key();
        let client = database(&service, removed_owner.as_bytes());
        upgrade(&client, 1, "remove");
        execute(
            &client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        );
        assert_eq!(
            store.lock().delete_bucket("owner", "remove").unwrap(),
            Some(remove_bucket)
        );
        assert_eq!(
            service.databases(removed_owner.as_bytes()).unwrap().len(),
            1
        );
        (locator, file, removed_owner)
    };

    let partition = partition(&root.path);
    let store = partition.storage_bucket_store.clone();
    let storage = partition.storage_service.clone();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    assert!(!storage.opfs_bucket_is_active(&locator));
    assert!(!service.catalog_recovered());

    let opfs_gate = storage.hold_opfs_admission_for_test(&locator);
    let (result, completed) = mpsc::channel();
    let key = StorageService::opfs_bucket_key(&locator).unwrap();
    store
        .dispatch_opfs(
            locator,
            move |opfs| opfs.read_file(&key, &file).map(|_| ()),
            move |reply| {
                let _ = result.send(reply);
            },
        )
        .unwrap();

    let (done, finished) = mpsc::channel();
    let profile = root.path.clone();
    let closing_service = service.clone();
    let owner = thread::spawn(move || {
        let result = partition.shutdown_with_indexed_db_check(|| {
            assert!(!closing_service.is_closed());
            assert!(closing_service.catalog_recovered());
            assert!(
                closing_service
                    .databases(removed_owner.as_bytes())
                    .unwrap()
                    .is_empty()
            );
            assert!(store.lock().pending_deletions().is_empty());
            assert!(BrowserProfile::open(&profile).is_err());
        });
        drop(partition);
        let _ = done.send(result);
    });
    // Only the accepted OPFS read may trigger recovery of either store.
    wait_for_submission_seal(&storage, &finished);
    assert!(!service.catalog_recovered());
    assert!(BrowserProfile::open(&root.path).is_err());
    drop(opfs_gate);
    receive(&completed).unwrap().unwrap();
    receive(&finished).unwrap();
    owner.join().unwrap();
    assert!(service.is_closed());
    assert!(BrowserProfile::open(&root.path).is_ok());
}

fn begin_blob(
    client: &DatabaseClient,
    mode: TransactionMode,
) -> (StoreId, TransactionRequestLease<StoreId>) {
    let store = client.committed().unwrap().stores[&IndexedDbName::from("blobs")].id;
    let lease = client
        .queue_transaction_start(DatabaseHandle::from_raw(7), &[store], mode, Arc::new(|| {}))
        .unwrap();
    execute(
        client,
        Command::Begin {
            transaction: TX,
            mode,
            stores: BTreeSet::from([store]),
            version: None,
            admission: Some(lease.handle().clone()),
        },
    );
    (store, lease)
}

fn write_blob(store: StoreId, key: i64, bytes: BlobData) -> Command {
    Command::Write {
        transaction: TX,
        store,
        key: Some(key.into()),
        value: IndexedDbValue::new(
            vec![1],
            vec![IndexedDbExternalObject::Blob {
                bytes,
                mime_type: "application/octet-stream".into(),
            }],
        ),
        indexes: Vec::new(),
        add_only: false,
    }
}

fn commit(client: &DatabaseClient) {
    execute(
        client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    );
}

fn read_blob(client: &DatabaseClient, store_id: StoreId) -> BlobData {
    let CommandResult::Records(records) = execute(
        client,
        Command::Query {
            transaction: TX,
            store: store_id,
            query: Query {
                blob_references: true,
                ..Default::default()
            },
        },
    ) else {
        panic!("expected a persisted Blob record");
    };
    let [IndexedDbExternalObject::Blob { bytes, .. }] =
        records[0].value.as_ref().unwrap().external_objects()
    else {
        panic!("expected a lazy SQL Blob");
    };
    assert!(bytes.as_bytes().is_none());
    bytes.clone()
}

#[test]
fn shutdown_drains_bucket_recovery_and_an_in_flight_blob_commit() {
    use moli_file_api::{BlobReadCompletion, BlobSource};
    use moli_storage_service::{OpfsError, OpfsPath, StorageService, storage_bucket_quota_owner};

    const OWNER: &str = "https://shutdown.test";

    #[derive(Debug)]
    struct HeldBlobRead {
        source: BlobData,
        ready: mpsc::Sender<Box<dyn FnOnce() + Send>>,
    }

    impl BlobSource for HeldBlobRead {
        fn read(&self, range: std::ops::Range<usize>, complete: BlobReadCompletion) {
            let ready = self.ready.clone();
            self.source.read(
                range,
                Box::new(move |bytes| {
                    assert!(ready.send(Box::new(|| complete(bytes))).is_ok());
                }),
            );
        }
    }

    let root = TempProfileDir::new("cold-blob-shutdown");
    let (removed_owner, opfs_key, removed_file) = {
        let partition = partition(&root.path);
        let store = &partition.storage_bucket_store;
        let removed = store.lock().open_bucket(OWNER, "remove").unwrap();
        let opfs_key = StorageService::opfs_bucket_key(&removed.locator()).unwrap();
        let file = partition
            .storage_service
            .with_opfs(|opfs| opfs.get_file(&opfs_key, &OpfsPath::root(), "old", true))
            .unwrap();
        let service = partition.indexed_db_manager.lock().sqlite_service();
        let removed_owner = removed.indexed_db_storage_key();
        let old = database(&service, removed_owner.as_bytes());
        upgrade(&old, 1, "old");
        commit(&old);
        let client = database(&service, OWNER.as_bytes());
        upgrade(&client, 1, "blobs");
        commit(&client);
        let (store_id, _lease) = begin_blob(&client, TransactionMode::ReadWrite);
        execute(&client, write_blob(store_id, 1, vec![7; 4096].into()));
        commit(&client);
        assert_eq!(
            store.lock().delete_bucket(OWNER, "remove").unwrap(),
            Some(removed)
        );
        (removed_owner, opfs_key, file)
    };

    let partition = partition(&root.path);
    let store = partition.storage_bucket_store.clone();
    let storage = partition.storage_service.clone();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    assert_eq!(
        service.databases(removed_owner.as_bytes()).unwrap().len(),
        1
    );
    storage
        .with_opfs(|opfs| opfs.read_file(&opfs_key, &removed_file))
        .unwrap();
    let client = database(&service, OWNER.as_bytes());
    let (store_id, read_lease) = begin_blob(&client, TransactionMode::ReadOnly);
    let bytes = read_blob(&client, store_id);
    commit(&client);
    drop(read_lease);

    let (ready, waiting) = mpsc::channel();
    let held = BlobData::from_source(
        Arc::new(HeldBlobRead {
            source: bytes.clone(),
            ready,
        }),
        bytes.len(),
    );
    let quota = storage_bucket_quota_owner(
        &store,
        &moli_storage_service::StorageBucketLocator::default_bucket(OWNER),
    )
    .unwrap();
    let (_, _write_lease) = begin_blob(&client, TransactionMode::ReadWrite);
    execute(&client, write_blob(store_id, 2, held));
    assert!(matches!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty)));
    // Commit now covers both cold quota sampling and the deferred Blob
    // read. Allow neither to start until shutdown has sealed admission.
    let held_quota = quota.reserve_commit();
    let (written, completed) = mpsc::channel();
    quota
        .dispatch_indexed_db(
            client.clone(),
            Command::Commit {
                transaction: TX,
                quota: None,
            },
            move |reply| {
                let _ = written.send(reply);
            },
        )
        .unwrap();
    let (done, finished) = mpsc::channel();
    let closing_service = service.clone();
    let closing_storage = storage.clone();
    let profile = root.path.clone();
    let owner = thread::spawn(move || {
        let result = partition.shutdown_with_indexed_db_check(|| {
            assert!(!closing_service.is_closed());
            assert!(
                closing_service
                    .databases(removed_owner.as_bytes())
                    .unwrap()
                    .is_empty()
            );
            assert!(matches!(
                closing_storage.with_opfs(|opfs| opfs.read_file(&opfs_key, &removed_file)),
                Err(OpfsError::NotFound(_))
            ));
            assert!(store.lock().pending_deletions().is_empty());
            assert!(BrowserProfile::open(&profile).is_err());
        });
        drop(partition);
        let _ = done.send(result);
    });
    wait_for_submission_seal(&storage, &finished);
    assert!(!service.is_closed());
    assert!(BrowserProfile::open(&root.path).is_err());
    assert!(matches!(
        completed.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(held_quota);
    let complete_blob_read = receive(&waiting);
    assert!(!service.is_closed());
    assert!(matches!(
        finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    complete_blob_read();
    assert!(matches!(
        receive(&completed).unwrap().result.unwrap(),
        CommandResult::Metadata(_)
    ));
    receive(&finished).unwrap();
    owner.join().unwrap();
    assert!(service.is_closed());
    assert!(BrowserProfile::open(&root.path).is_ok());
}

#[test]
fn temporary_partition_stores_sql_on_disk_and_retires_retained_clients_before_cleanup() {
    let partition = StoragePartitionState::open(None).unwrap();
    let root = partition.temporary_directory.path().to_path_buf();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    let client = database(&service, b"default-memory");
    upgrade(&client, 1, "kept");
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    );
    let idb = partition
        .temporary_indexed_db
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    let mut directories = vec![idb.join("idb-lite")];
    let mut databases = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "sqlite")
            {
                databases.push(path);
            }
        }
    }
    assert_eq!(databases.len(), 1);
    assert!(
        fs::read(&databases[0])
            .unwrap()
            .starts_with(b"SQLite format 3\0")
    );
    drop(partition);
    assert!(service.is_closed());
    assert!(client.is_retired());
    assert!(!idb.exists());
    assert!(
        !root.exists(),
        "retained SQL clients must not pin temporary files"
    );
    let partition = StoragePartitionState::open(None).unwrap();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    assert_eq!(
        database(&service, b"default-memory")
            .committed()
            .unwrap()
            .version,
        0
    );
}

#[test]
fn temporary_partition_cleanup_keeps_active_and_retired_blob_leases_readable() {
    let partition = StoragePartitionState::open(None).unwrap();
    let root = partition.temporary_directory.path().to_owned();
    let service = partition.indexed_db_manager.lock().sqlite_service();
    let idb = partition
        .temporary_indexed_db
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    let mut blobs = Vec::new();
    for owner in [b"active".as_slice(), b"retired"] {
        let client = database(&service, owner);
        upgrade(&client, 1, "blobs");
        commit(&client);
        let (store, _write) = begin_blob(&client, TransactionMode::ReadWrite);
        execute(&client, write_blob(store, 1, owner.to_vec().into()));
        commit(&client);
        let (_, _read) = begin_blob(&client, TransactionMode::ReadOnly);
        blobs.push((owner, read_blob(&client, store)));
        commit(&client);
        if owner == b"retired" {
            execute(&client, Command::DeleteDatabase);
        }
    }
    drop(partition);
    assert!(!root.exists());
    assert!(idb.exists());
    for (expected, blob) in blobs {
        assert_eq!(blob.read_blocking().unwrap(), expected);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while idb.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "last Blob must release its temporary directory"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn temporary_cookie_and_local_storage_clients_do_not_retain_or_recreate_files() {
    let first = StoragePartitionState::open(None).unwrap();
    let second = StoragePartitionState::open(None).unwrap();
    let root = first.temporary_directory.path().to_owned();
    let local = first.web_storage_store();
    let cookies = first.cookie_store();
    first
        .import_cookies([stored_cookie("sid", "temporary")])
        .unwrap();
    local
        .try_set_item("https://temporary-storage.test", "key", "value")
        .unwrap();
    first.flush().unwrap();
    assert!(second.cookies().unwrap().is_empty());
    assert_eq!(
        second
            .web_storage_store()
            .get_item("https://temporary-storage.test", "key"),
        None
    );
    for name in [
        moli_browser_profile::COOKIE_DATABASE_RELATIVE_PATH,
        moli_browser_profile::LOCAL_STORAGE_DATABASE_RELATIVE_PATH,
    ] {
        assert!(
            fs::read(root.join(name))
                .unwrap()
                .starts_with(b"SQLite format 3\0")
        );
    }
    drop(first);
    assert!(!root.exists());
    assert!(
        local
            .try_set_item("https://temporary-storage.test", "key", "late")
            .is_err()
    );
    // A retained canonical jar is only a data client after its owner closes.
    cookies.lock().unwrap().clear();
    assert!(
        !root.exists(),
        "retained clients cannot reopen a retired partition"
    );
}

#[test]
fn first_indexed_db_use_rejects_corrupt_sql_without_replacing_legacy_data() {
    let root = TempProfileDir::new("sql-corruption");
    let partition = StoragePartitionState::open(Some(&root.path)).unwrap();
    let paths = moli_browser_profile::BrowserProfilePaths::new(&root.path);
    let legacy = paths.partition_root.join("indexeddb");
    fs::write(&legacy, b"legacy IDB must remain untouched").unwrap();
    drop(partition);
    fs::create_dir_all(paths.indexeddb_root.join("flat")).unwrap();
    fs::write(
        paths.indexeddb_root.join("flat/format.json"),
        b"corrupt SQL marker",
    )
    .unwrap();
    let partition = StoragePartitionState::open(Some(&root.path)).unwrap();
    assert!(
        partition
            .indexed_db_manager
            .lock()
            .origin_usage_bytes("owner")
            .is_err()
    );
    drop(partition);
    assert_eq!(
        fs::read(&legacy).unwrap(),
        b"legacy IDB must remain untouched"
    );
    assert_eq!(
        fs::read(paths.indexeddb_root.join("flat/format.json")).unwrap(),
        b"corrupt SQL marker"
    );
    let _profile = BrowserProfile::open(&root.path).unwrap();
}

#[test]
fn retained_storage_handles_cannot_reopen_the_opfs_worker_after_shutdown() {
    let partition = StoragePartitionState::open(None).unwrap();
    let service = partition.storage_service.clone();
    let store = partition.storage_bucket_store.clone();
    let (done, completed) = mpsc::channel();
    service
        .dispatch_opfs(|_| (), move |r| done.send(r).unwrap())
        .unwrap();
    partition.shutdown().unwrap();
    completed.try_recv().unwrap().unwrap();
    drop(partition);
    for retained in [service, store.storage_service()] {
        assert!(matches!(
            retained.dispatch_opfs(|_| (), |_| panic!("late OPFS callback")),
            Err(moli_storage_service::StorageServiceDispatchError::QueueClosed)
        ));
    }
}
