use super::*;
use moli_indexeddb::{
    ObjectStoreOptions, TransactionHandle, TransactionMode,
    sqlite::service::{Command, DatabaseClient, Service, ServiceConfig},
};
use std::collections::BTreeSet;
use std::{
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const OWNER: &str = "maintenance-owner";
const TX: TransactionHandle = TransactionHandle::from_raw(1);

struct Fixture {
    root: PathBuf,
    manager: SharedStorageBucketIndexedDbManager,
    store: SharedStorageBucketStore,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "moli-bucket-maintenance-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let manager = Self::manager(&root);
        let store = Self::open_store(&root, &manager);
        Self {
            root,
            manager,
            store,
        }
    }

    fn manager(root: &Path) -> SharedStorageBucketIndexedDbManager {
        let config = ServiceConfig::default();

        Arc::new(Mutex::new(IndexedDbManager::with_sqlite_service(
            Service::on_disk(root.join("idb-lite"), config).unwrap(),
        )))
    }

    fn open_store(
        root: &Path,
        manager: &SharedStorageBucketIndexedDbManager,
    ) -> SharedStorageBucketStore {
        new_test_sqlite_storage_bucket_store(
            root.join("buckets.json"),
            Some(&root.join("cache")),
            Some(manager),
            StorageService::on_disk(root.join("opfs")).unwrap(),
        )
        .unwrap()
    }

    fn sql(&self) -> ServiceClient {
        self.manager.lock().sqlite_service()
    }

    fn dispatch(&self, operation: SqlBucketOperation) -> mpsc::Receiver<SqlBucketOperationResult> {
        let (sender, receiver) = mpsc::channel();
        prepare_sql_bucket_maintenance(&self.store, operation)
            .unwrap()
            .dispatch(move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        receiver
    }

    fn run(&self, operation: SqlBucketOperation) -> SqlBucketOperationValue {
        receive(&self.dispatch(operation)).result.unwrap()
    }

    fn open(&self, name: &str) -> StorageBucketIdentity {
        let SqlBucketOperationValue::Opened(identity) = self.run(SqlBucketOperation::Open {
            storage_key: OWNER.into(),
            name: name.into(),
            expires: None,
            durability: None,
            quota: None,
            persisted: None,
        }) else {
            panic!("expected an opened bucket")
        };
        identity
    }

    fn seed(&self, owner: &[u8]) -> DatabaseClient {
        let (sender, receiver) = mpsc::channel();
        let client = self
            .sql()
            .resolve(owner.to_vec(), "records".into(), move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        receive(&receiver).result.unwrap();
        let sql_store_id = client.allocate_store_id().unwrap();
        for command in [
            Command::Begin {
                transaction: TX,
                mode: TransactionMode::VersionChange,
                stores: BTreeSet::new(),
                version: Some(1),
                admission: None,
            },
            Command::CreateStore {
                store: sql_store_id,
                transaction: TX,
                name: "kept".into(),
                options: ObjectStoreOptions::default(),
            },
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        ] {
            let (sender, receiver) = mpsc::channel();
            client
                .submit(command, move |reply| {
                    let _ = sender.send(reply);
                })
                .unwrap();
            receive(&receiver).result.unwrap();
        }
        client
    }

    fn expire(&self, identity: &StorageBucketIdentity) {
        assert!(matches!(
            self.run(SqlBucketOperation::SetExpires {
                identity: identity.clone(),
                expires: Some(1.0)
            }),
            SqlBucketOperationValue::Complete
        ));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.store.wait_for_cleanup().unwrap();
        self.manager.lock().shutdown_sqlite().unwrap();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("maintenance must finish after its gate opens")
}

#[test]
fn a_blocked_deletion_does_not_delay_another_buckets_creation_or_deletion() {
    let fixture = Fixture::new();
    let old = fixture.open("held");
    let gate = fixture.store.service.reserve_quota_commit(&old.locator());
    let blocked = fixture.dispatch(SqlBucketOperation::Delete {
        storage_key: OWNER.into(),
        name: "held".into(),
    });
    let reply = fixture.dispatch(SqlBucketOperation::Open {
        storage_key: OWNER.into(),
        name: "new".into(),
        expires: None,
        durability: None,
        quota: None,
        persisted: None,
    });
    assert!(!fixture.root.join("buckets.json").exists());
    let reply = receive(&reply);
    let SqlBucketOperationValue::Opened(identity) = reply.result.as_ref().unwrap() else {
        panic!("expected opened bucket")
    };
    assert_eq!(
        fixture.store.lock().bucket_identity(OWNER, "new").as_ref(),
        Some(identity)
    );
    assert!(fixture.root.join("buckets.sqlite").exists());
    fixture.run(SqlBucketOperation::Delete {
        storage_key: OWNER.into(),
        name: "new".into(),
    });
    assert_eq!(fixture.store.lock().pending_deletions(), [old]);
    assert!(matches!(blocked.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(gate);
    receive(&blocked).result.unwrap();
}

#[test]
fn delete_after_a_blocked_reopen_targets_the_replacement() {
    let fixture = Fixture::new();
    let old = fixture.open("images");
    fixture.expire(&old);
    let slow = fixture.open("slow");
    let other = fixture.open("other");
    fixture.expire(&slow);
    let first = fixture.store.service.reserve_quota_commit(&old.locator());
    let second = fixture.store.service.reserve_quota_commit(&slow.locator());
    let reopened = fixture.dispatch(SqlBucketOperation::Open {
        storage_key: OWNER.into(),
        name: "images".into(),
        expires: None,
        durability: None,
        quota: None,
        persisted: None,
    });
    // Keys waits for the replacement and then cleans up the expired slow
    // bucket. This keeps the following delete pending for "images" without
    // depending on a global maintenance queue.
    let keys = fixture.dispatch(SqlBucketOperation::Keys {
        storage_key: OWNER.into(),
    });
    let deleted = fixture.dispatch(SqlBucketOperation::Delete {
        storage_key: OWNER.into(),
        name: "images".into(),
    });
    fixture.store.database.drain().unwrap();
    drop(first);
    let SqlBucketOperationValue::Opened(new) = receive(&reopened).result.unwrap() else {
        panic!("expected replacement")
    };
    assert_ne!(new.bucket_id(), old.bucket_id());
    assert!(matches!(deleted.try_recv(), Err(mpsc::TryRecvError::Empty)));

    let client = CacheStorageClient::new(fixture.store.clone());
    let names = |identity| {
        let (send, reply) = mpsc::channel();
        client
            .dispatch(
                CacheStorageOperation::CacheNames(CacheStorageBucket::named(identity)),
                move |result| {
                    let _ = send.send(result);
                },
            )
            .unwrap();
        reply
    };
    let replacement = names(new.clone());
    let expires = fixture.dispatch(SqlBucketOperation::SetExpires {
        identity: new.clone(),
        expires: None,
    });
    fixture.store.database.drain().unwrap();
    assert!(matches!(
        receive(&names(other)),
        Ok(CacheStorageResult::CacheNames(_))
    ));
    assert!(matches!(
        replacement.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(matches!(expires.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(second);
    let SqlBucketOperationValue::Keys { names } = receive(&keys).result.unwrap() else {
        panic!("expected bucket names")
    };
    assert_eq!(names, ["images", "other"]);
    receive(&deleted).result.unwrap();
    assert!(
        receive(&replacement)
            .unwrap_err()
            .contains("no longer exists")
    );
    assert!(matches!(
        receive(&expires).result.unwrap(),
        SqlBucketOperationValue::Stale
    ));
    assert!(!fixture.store.service.bucket_identity_is_live(&new));
    assert_eq!(fixture.store.lock().keys(OWNER), ["other"]);
    assert!(fixture.store.changes.0.lock().is_empty());
}

#[test]
fn cache_handoffs_follow_only_earlier_changes_for_the_same_storage_key_and_name() {
    let changes = PendingBucketChanges::default();
    let id = StorageBucketId::new(1).unwrap();
    let bucket = StorageBucketIdentity::new(OWNER, "images", id);
    let change = || {
        changes
            .begin(&SqlBucketOperation::Delete {
                storage_key: OWNER.into(),
                name: "images".into(),
            })
            .unwrap()
    };
    let (send, receive) = mpsc::channel();
    let queue = |value| {
        let send = send.clone();
        changes
            .pending(&bucket)
            .unwrap()
            .defer(move || send.send(value).unwrap());
    };

    let first = change();
    assert!(
        changes
            .pending(&StorageBucketIdentity::new("other", "images", id))
            .is_none()
    );
    queue(1);
    let rejected = change();
    queue(2);
    let last = change();
    queue(3);
    // Rejection drops the second guard before the first SQL turn runs.
    drop(rejected);
    assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(first);
    assert_eq!(receive.try_iter().collect::<Vec<_>>(), [1, 2]);
    drop(last);
    assert_eq!(receive.try_iter().collect::<Vec<_>>(), [3]);
    assert!(changes.0.lock().is_empty());
}

#[test]
fn shutdown_drains_bucket_sql_and_its_cleanup_before_indexed_db_retires() {
    let fixture = Fixture::new();
    let identity = fixture.open("shutdown");
    let client = fixture.seed(identity.indexed_db_storage_key().as_bytes());
    let sql = fixture.store.database.borrow_for_test().unwrap();
    let reply = fixture.dispatch(SqlBucketOperation::Delete {
        storage_key: OWNER.into(),
        name: "shutdown".into(),
    });
    let store = fixture.store.clone();
    let (done, drained) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        done.send(store.drain_before_indexed_db_shutdown()).unwrap();
    });
    assert!(matches!(
        drained.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    drop(sql);
    receive(&drained).unwrap();
    worker.join().unwrap();
    receive(&reply).result.unwrap();
    assert!(client.is_retired());
    assert!(fixture.store.lock().pending_deletions().is_empty());
}

#[test]
fn long_sql_paths_survive_restart_and_expired_bucket_cleanup() {
    let mut fixture = Fixture::new();
    // Cross Windows MAX_PATH while leaving room for the catalog and journal
    // suffixes under SQLite's Unix VFS limit, even with macOS's longer TMPDIR.
    let padding = 260_usize.saturating_sub(fixture.root.as_os_str().len());
    let root = fixture.root.join("p".repeat(padding.max(1)));
    fs::create_dir_all(&root).unwrap();
    assert!(root.as_os_str().len() > 260);
    fixture.manager.lock().shutdown_sqlite().unwrap();
    fixture.manager = Fixture::manager(&root);
    fixture.store.close().unwrap();
    fixture.store = Fixture::open_store(&fixture.root, &fixture.manager);

    let old = fixture.open("long-path");
    fixture.seed(old.indexed_db_storage_key().as_bytes());
    fixture.seed(b"unrelated");
    fixture.manager.lock().shutdown_sqlite().unwrap();
    fixture.manager = Fixture::manager(&root);
    fixture.store.close().unwrap();
    fixture.store = Fixture::open_store(&fixture.root, &fixture.manager);

    assert_eq!(fixture.open("long-path"), old);
    let databases = fixture
        .sql()
        .databases(old.indexed_db_storage_key().as_bytes())
        .unwrap();
    assert_eq!(databases.len(), 1);
    assert_eq!(databases[0].version, 1);
    assert!(
        databases[0]
            .stores
            .contains_key(&moli_indexeddb::IndexedDbName::from("kept"))
    );
    fixture.expire(&old);
    let replacement = fixture.open("long-path");
    assert_ne!(replacement.bucket_id(), old.bucket_id());
    assert_eq!(
        fixture
            .sql()
            .owner_usage_bytes(old.indexed_db_storage_key().as_bytes())
            .unwrap(),
        0
    );
    assert!(fixture.sql().owner_usage_bytes(b"unrelated").unwrap() > 0);
    assert!(fixture.store.lock().pending_deletions().is_empty());
}

#[test]
fn reopening_an_expired_bucket_clears_its_sql_generation_without_touching_other_owners() {
    let fixture = Fixture::new();
    let old = fixture.open("expired");
    let client = fixture.seed(old.indexed_db_storage_key().as_bytes());
    let other = fixture.seed(b"unrelated");
    fixture.expire(&old);
    let (reply, result) = mpsc::channel();
    fixture
        .store
        .dispatch_opfs(
            old.locator(),
            |_| Ok(()),
            move |outcome| reply.send(outcome).unwrap(),
        )
        .unwrap();
    assert!(matches!(
        result.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(Err(crate::OpfsError::NotFound(_)))
    ));
    let replacement = fixture.open("expired");
    assert_ne!(replacement.bucket_id(), old.bucket_id());
    assert!(client.is_retired());
    assert!(!other.is_retired());
    assert_eq!(other.committed().unwrap().version, 1);
    assert!(fixture.store.lock().pending_deletions().is_empty());
    assert_eq!(
        fixture
            .sql()
            .owner_usage_bytes(old.indexed_db_storage_key().as_bytes())
            .unwrap(),
        0
    );
}

#[test]
fn keys_finishes_expired_cleanup_and_an_old_expiry_job_cannot_delete_a_replacement() {
    let fixture = Fixture::new();
    let old = fixture.open("expired");
    let client = fixture.seed(old.indexed_db_storage_key().as_bytes());
    fixture.open("kept");
    fixture.expire(&old);
    let result = fixture.run(SqlBucketOperation::Keys {
        storage_key: OWNER.into(),
    });
    let SqlBucketOperationValue::Keys { names, .. } = result else {
        panic!("expected keys")
    };
    assert_eq!(names, ["kept"]);
    assert!(client.is_retired());
    let replacement = fixture.open("expired");
    let kept = fixture.seed(replacement.indexed_db_storage_key().as_bytes());
    fixture.expire(&replacement);
    fixture.run(SqlBucketOperation::Expire { identity: old });
    assert_eq!(
        fixture.store.lock().bucket_identity(OWNER, "expired"),
        Some(replacement)
    );
    assert!(!kept.is_retired());
}

#[test]
fn sql_bucket_startup_replays_durable_tombstones_before_reusing_a_name() {
    let mut fixture = Fixture::new();
    let old = fixture.open("deleted");
    let client = fixture.seed(old.indexed_db_storage_key().as_bytes());
    fixture.seed(b"unrelated");
    fixture
        .store
        .lock()
        .delete_bucket(OWNER, "deleted")
        .unwrap();
    fixture.manager.lock().shutdown_sqlite().unwrap();
    assert!(client.is_retired());
    fixture.manager = Fixture::manager(&fixture.root);
    fixture.store.close().unwrap();
    fixture.store = Fixture::open_store(&fixture.root, &fixture.manager);
    assert!(fixture.store.lock().pending_deletions().is_empty());
    assert_eq!(
        fixture
            .sql()
            .owner_usage_bytes(old.indexed_db_storage_key().as_bytes())
            .unwrap(),
        0
    );
    assert!(fixture.sql().owner_usage_bytes(b"unrelated").unwrap() > 0);
    assert!(fixture.open("deleted").bucket_id() > old.bucket_id());
}

#[test]
fn old_bucket_metadata_can_open_sql_without_importing_old_indexeddb_json() {
    let fixture = Fixture::new();
    fixture.store.close().unwrap();
    fs::remove_file(fixture.root.join("buckets.sqlite")).unwrap();
    fs::write(
        fixture.root.join("indexeddb"),
        b"unreadable legacy IndexedDB format",
    )
    .unwrap();
    fs::write(
        fixture.root.join("buckets.json"),
        br#"{
        "version":4,"nextBucketId":18,"origins":{"maintenance-owner":{"old":{"bucketId":17}}}
    }"#,
    )
    .unwrap();
    let store = Fixture::open_store(&fixture.root, &fixture.manager);
    let identity = store.lock().bucket_identity(OWNER, "old").unwrap();
    assert_eq!(identity.bucket_id().get(), 17);
    assert_eq!(
        fs::read(fixture.root.join("indexeddb")).unwrap(),
        b"unreadable legacy IndexedDB format"
    );
    assert_eq!(
        fixture
            .sql()
            .owner_usage_bytes(identity.indexed_db_storage_key().as_bytes())
            .unwrap(),
        0
    );
}
