use super::*;
use moli_indexeddb::sqlite::service::{CommandResult, Service, ServiceConfig};
use moli_indexeddb::{ObjectStoreOptions, TransactionHandle, TransactionMode};
use std::{collections::BTreeSet, sync::mpsc, time::Duration};

const TX: TransactionHandle = TransactionHandle::from_raw(2);

#[test]
fn retired_sql_client_does_not_wait_for_quota_or_touch_other_backends() {
    let fixture = Fixture::new();
    let client = fixture.database("closed-prepare");
    let storage = fixture.owner.storage_service.clone();
    let reservation = storage.reserve_quota_commit(&fixture.owner.locator);
    fixture._manager.lock().shutdown_sqlite().unwrap();
    let (send, receive) = mpsc::channel();
    fixture
        .owner
        .dispatch_indexed_db(
            client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
            move |result| {
                send.send(result).unwrap();
            },
        )
        .unwrap();
    assert!(matches!(
        receive.recv_timeout(Duration::from_secs(1)).unwrap(),
        Err(IndexedDbError::InvalidState(_))
    ));
    fixture.owner.store.wait_for_cleanup().unwrap();
    drop(reservation);
}

struct Fixture {
    owner: StorageBucketQuotaOwner,
    _manager: SharedStorageBucketIndexedDbManager,
}

impl Fixture {
    fn new() -> Self {
        let config = ServiceConfig::default();

        let manager = Arc::new(Mutex::new(IndexedDbManager::with_sqlite_service(
            Service::in_memory_for_test(config).unwrap(),
        )));
        let store = crate::new_test_storage_bucket_store(Some(&manager));
        let identity = store
            .lock()
            .open_bucket("test-storage-key", "shared")
            .unwrap();
        let owner = storage_bucket_quota_owner(&store, &identity.locator()).unwrap();
        Self {
            owner,
            _manager: manager,
        }
    }

    fn database(&self, name: &str) -> DatabaseClient {
        let locator = &self.owner.locator;
        let key = storage_bucket_indexed_db_storage_key(
            locator.storage_key(),
            locator.bucket_id().unwrap(),
        );
        let service = self._manager.lock().sqlite_service();
        let (sender, receiver) = mpsc::channel();
        let client = service
            .resolve(key.into_bytes(), name.into(), move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        receive(&receiver).result.unwrap();
        execute(
            &client,
            Command::Begin {
                transaction: TX,
                mode: TransactionMode::VersionChange,
                durability: moli_indexeddb::TransactionDurability::Strict,
                stores: BTreeSet::new(),
                version: Some(1),
                admission: None,
            },
        );
        let sql_store_id = client.allocate_store_id().unwrap();
        execute(
            &client,
            Command::CreateStore {
                store: sql_store_id,
                transaction: TX,
                name: "records".into(),
                options: ObjectStoreOptions::default(),
            },
        );
        execute(
            &client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        );
        execute(
            &client,
            Command::Begin {
                transaction: TX,
                mode: TransactionMode::VersionChange,
                durability: moli_indexeddb::TransactionDurability::Strict,
                stores: BTreeSet::new(),
                version: Some(2),
                admission: None,
            },
        );
        execute(
            &client,
            Command::Write {
                transaction: TX,
                store: sql_store_id,
                key: Some(1.into()),
                value: b"kept".to_vec().into(),
                indexes: vec![],
                add_only: false,
            },
        );
        client
    }

    fn commit(
        &self,
        client: &DatabaseClient,
    ) -> mpsc::Receiver<Result<Completion, IndexedDbError>> {
        let command = Command::Commit {
            transaction: TX,
            quota: None,
        };
        let (sender, receiver) = mpsc::channel();
        self.owner
            .dispatch_indexed_db(client.clone(), command, move |reply| {
                let _ = sender.send(reply);
            })
            .unwrap();
        receiver
    }
}

fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("storage operation must progress after its explicit gate opens")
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

#[test]
fn later_quota_submission_cannot_hold_the_token_needed_by_an_earlier_queued_commit() {
    let fixture = Fixture::new();
    let first = fixture.database("first");
    let second = fixture.database("second");
    let token = fixture.owner.reserve_commit();
    let first_reply = fixture.commit(&first);
    drop(token);
    let second_reply = fixture.commit(&second);
    for receiver in [first_reply, second_reply] {
        let reply = receive(&receiver).unwrap();
        assert!(matches!(reply.result, Ok(CommandResult::Metadata(_))));
        assert_eq!(reply.active_transaction, None);
    }
    assert_eq!(first.committed().unwrap().version, 2);
    assert_eq!(second.committed().unwrap().version, 2);
    // The reservation is released before publishing either completion.
    assert!(
        fixture
            .owner
            .storage_service
            .quota_coordinator
            .try_reserve(&fixture.owner.locator)
            .is_some()
    );
}

#[test]
fn waiting_for_bucket_quota_leaves_the_database_worker_free() {
    let fixture = Fixture::new();
    let waiting = fixture.database("waiting");
    let other = fixture.database("unrelated");
    let token = fixture.owner.reserve_commit();
    let completion = fixture.commit(&waiting);
    assert!(matches!(
        execute(
            &other,
            Command::Count {
                transaction: TX,
                store: other.committed().unwrap().stores
                    [&moli_indexeddb::IndexedDbName::from("records")]
                    .id,
                source: Default::default(),
                range: Default::default(),
            }
        ),
        CommandResult::Count(1)
    ));
    assert!(matches!(
        completion.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    execute(&other, Command::Abort { transaction: TX });
    drop(token);
    receive(&completion).unwrap().result.unwrap();
}

#[test]
fn closing_a_database_during_quota_wait_reports_dispatch_failure_without_a_sql_receipt() {
    let fixture = Fixture::new();
    let client = fixture.database("closing");
    let gate = fixture.owner.reserve_commit();
    let completion = fixture.commit(&client);
    execute(&client, Command::Close);
    drop(gate);
    assert!(matches!(
        receive(&completion),
        Err(IndexedDbError::Resource(_))
    ));
    assert!(
        fixture
            .owner
            .storage_service
            .quota_coordinator
            .try_reserve(&fixture.owner.locator)
            .is_some()
    );
}

#[test]
fn aborting_during_quota_wait_prevents_a_delayed_commit_from_publishing_data() {
    let fixture = Fixture::new();
    let client = fixture.database("aborted-owner");
    let original = client.committed().unwrap();
    let token = fixture.owner.reserve_commit();
    let completion = fixture.commit(&client);
    execute(&client, Command::Abort { transaction: TX });
    drop(token);
    let reply = receive(&completion).unwrap();
    assert!(matches!(
        reply.result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    assert_eq!(reply.active_transaction, None);
    assert_eq!(*client.committed().unwrap(), *original);
    // A later upgrade can reuse the version rolled back by owner retirement.
    execute(
        &client,
        Command::Begin {
            transaction: TX,
            mode: TransactionMode::VersionChange,
            durability: moli_indexeddb::TransactionDurability::Strict,
            stores: BTreeSet::new(),
            version: Some(2),
            admission: None,
        },
    );
    assert!(matches!(
        execute(
            &client,
            Command::Count {
                transaction: TX,
                store: client.committed().unwrap().stores
                    [&moli_indexeddb::IndexedDbName::from("records")]
                    .id,
                source: Default::default(),
                range: Default::default(),
            }
        ),
        CommandResult::Count(0)
    ));
    receive(&fixture.commit(&client)).unwrap().result.unwrap();
}

#[test]
fn a_waiting_bucket_does_not_block_another_buckets_sql_commit() {
    let first = Fixture::new();
    let store = &first.owner.store;
    let identity = store
        .lock()
        .open_bucket("test-storage-key", "independent")
        .unwrap();
    let second = Fixture {
        owner: storage_bucket_quota_owner(store, &identity.locator()).unwrap(),
        _manager: first._manager.clone(),
    };
    assert!(Arc::ptr_eq(
        &first.owner.storage_service,
        &second.owner.storage_service
    ));
    let blocked = first.database("waiting-for-quota");
    let independent = second.database("independent");
    let token = first.owner.reserve_commit();
    let waiting = first.commit(&blocked);
    let progressing = second.commit(&independent);
    receive(&progressing).unwrap().result.unwrap();
    assert_eq!(independent.committed().unwrap().version, 2);
    assert_eq!(blocked.committed().unwrap().version, 1);
    assert!(matches!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(token);
    receive(&waiting).unwrap().result.unwrap();
    assert_eq!(blocked.committed().unwrap().version, 2);
}

#[test]
fn blocked_bucket_maintenance_cannot_block_ready_sql_quota_work() {
    let first = Fixture::new();
    let store = &first.owner.store;
    let identity = store
        .lock()
        .open_bucket("test-storage-key", "independent")
        .unwrap();
    let second = Fixture {
        owner: storage_bucket_quota_owner(store, &identity.locator()).unwrap(),
        _manager: first._manager.clone(),
    };
    let blocked = first.database("waiting-behind-maintenance");
    let independent = second.database("independent");
    let token = first.owner.reserve_commit();
    // A separate coordinator is awaiting this same identity.
    let pending = first
        .owner
        .storage_service
        .reserve_quota_commit_async(first.owner.locator.clone());
    let first_reply = first.commit(&blocked);
    let second_reply = second.commit(&independent);
    receive(&second_reply).unwrap().result.unwrap();
    assert_eq!(independent.committed().unwrap().version, 2);
    assert!(matches!(
        first_reply.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(token);
    drop(first.owner.store.runtime.wait(pending).unwrap().unwrap());
    receive(&first_reply).unwrap().result.unwrap();
}

#[test]
fn shutdown_dispatches_a_waiting_quota_commit_before_closing_sql() {
    let fixture = Fixture::new();
    let client = fixture.database("shutdown-with-quota-waiter");
    let token = fixture.owner.reserve_commit();
    let reply = fixture.commit(&client);
    let service = fixture.owner.storage_service.clone();
    let store = fixture.owner.store.clone();
    let manager = fixture._manager.clone();
    let (started, starting) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let shutdown = std::thread::spawn(move || {
        started.send(()).unwrap();
        store.drain_before_indexed_db_shutdown().unwrap();
        manager.lock().shutdown_sqlite().unwrap();
        service.drain_after_indexed_db_shutdown().unwrap();
        done.send(()).unwrap();
    });
    receive(&starting);
    // The accepted commit cannot be dispatched while this exact bucket's
    // reservation is held. Shutdown must keep SQL alive until it can be sent.
    assert!(finished.recv_timeout(Duration::from_millis(50)).is_err());
    drop(token);
    receive(&finished);
    receive(&reply).unwrap().result.unwrap();
    shutdown.join().unwrap();
    assert!(client.is_retired());
    assert_eq!(client.committed().unwrap().version, 2);
}

#[test]
fn shutdown_rejects_runtime_reentry_before_sealing_new_work() {
    let fixture = Fixture::new();
    let store = fixture.owner.store.clone();
    let result = fixture
        .owner
        .store
        .runtime
        .wait(async move { store.drain_before_indexed_db_shutdown() })
        .unwrap();
    assert!(matches!(
        result
            .unwrap_err()
            .downcast::<crate::StorageServiceDispatchError>()
            .unwrap(),
        crate::StorageServiceDispatchError::ReentrantDrain
    ));
    assert!(
        !fixture
            .owner
            .storage_service
            .indexed_db_submissions_closed_for_test()
    );
}
