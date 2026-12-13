use super::*;
use crate::{DatabaseHandle, TransactionRequestStatus};
type TransactionRequestLease = crate::TransactionRequestLease<StoreId>;
use std::{sync::mpsc, time::Duration};

mod catalog_tests;
mod clear_tests;
mod connection_tests;
mod metadata_tests;
mod quota_tests;
mod registration_tests;
mod runtime_tests;
mod schema_id_tests;
mod schema_rename_tests;

const TX: TransactionHandle = TransactionHandle::from_raw(11);

fn config() -> ServiceConfig {
    ServiceConfig {
        connection: ConnectionOptions {
            cache_kib: 128,
            ..Default::default()
        },
    }
}

fn identity(name: impl Into<crate::IndexedDbName>) -> DatabaseIdentity {
    DatabaseIdentity {
        owner_key: b"partition/default/storage-key/top-site/bucket-17".to_vec(),
        name: name.into(),
        generation: [42; 16],
    }
}

fn store_by_name(client: &DatabaseClient, name: impl Into<crate::IndexedDbName>) -> StoreId {
    client.committed().unwrap().stores[&name.into()].id
}

fn index_by_name(
    client: &DatabaseClient,
    store: StoreId,
    name: impl Into<crate::IndexedDbName>,
) -> IndexId {
    client
        .committed()
        .unwrap()
        .stores
        .values()
        .find(|candidate| candidate.id == store)
        .unwrap()
        .indexes[&name.into()]
        .id
}

fn receive(receiver: &mpsc::Receiver<Completion>) -> Completion {
    receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("SQL worker must complete without waiting for the JS owner")
}

fn register(
    service: &Service,
    name: impl Into<crate::IndexedDbName>,
    location: Location,
) -> (DatabaseClient, Completion) {
    let (sender, receiver) = mpsc::channel();
    let client = service
        .open(identity(name), location, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    (client, receive(&receiver))
}

fn open(
    service: &Service,
    name: impl Into<crate::IndexedDbName>,
    location: Location,
) -> DatabaseClient {
    let (client, reply) = register(service, name, location);
    assert!(matches!(reply.result.unwrap(), CommandResult::Metadata(_)));
    client
}

#[test]
fn registration_accepts_more_than_1024_databases_and_reuses_each_owner() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let clients = (0..1030)
        .map(|id| open(&service, format!("registration-{id}"), Location::Memory))
        .collect::<Vec<_>>();
    assert_eq!(service.registry.lock().entries.len(), clients.len());
    let first = open(&service, "registration-0", Location::Memory);
    assert_eq!(first.id(), clients[0].id());
    assert_eq!(service.registry.lock().entries.len(), clients.len());
}

#[test]
fn transaction_handles_are_shared_across_clients_preserve_u64_and_do_not_wrap() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "handles", Location::Memory);
    let clone = client.clone();
    client
        .state
        .next_transaction
        .store(1u64 << 53, Ordering::Relaxed);
    assert_eq!(
        client.allocate_transaction_handle().unwrap().into_raw(),
        (1u64 << 53) + 1
    );
    assert_eq!(
        clone.allocate_transaction_handle().unwrap().into_raw(),
        (1u64 << 53) + 2
    );
    client
        .state
        .next_transaction
        .store(u64::MAX - 1, Ordering::Relaxed);
    assert_eq!(
        clone.allocate_transaction_handle().unwrap().into_raw(),
        u64::MAX
    );
    assert!(matches!(
        client.allocate_transaction_handle(),
        Err(IndexedDbError::Resource(_))
    ));
    assert!(matches!(
        clone.allocate_transaction_handle(),
        Err(IndexedDbError::Resource(_))
    ));
}

fn reply(client: &DatabaseClient, command: Command) -> Completion {
    let (sender, receiver) = mpsc::channel();
    client
        .submit(command, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    receive(&receiver)
}

fn execute(client: &DatabaseClient, command: Command) -> Result<CommandResult, IndexedDbError> {
    reply(client, command).result
}

fn initialize(client: &DatabaseClient) {
    execute(
        client,
        Command::Begin {
            transaction: TX,
            mode: TransactionMode::VersionChange,
            stores: BTreeSet::new(),
            version: Some(1),
            admission: None,
        },
    )
    .unwrap();
    for name in ["a", "b"] {
        execute(
            client,
            Command::CreateStore {
                transaction: TX,
                store: client.allocate_store_id().unwrap(),
                name: name.into(),
                options: ObjectStoreOptions {
                    auto_increment: true,
                    ..Default::default()
                },
            },
        )
        .unwrap();
    }
    execute(
        client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert_eq!(client.committed().unwrap().version, 1);
}

fn queue(client: &DatabaseClient, store: &str, mode: TransactionMode) -> TransactionRequestLease {
    client
        .queue_transaction_start(
            DatabaseHandle::from_raw(7),
            &[store_by_name(client, store)],
            mode,
            Arc::new(|| {}),
        )
        .unwrap()
}

fn start(
    client: &DatabaseClient,
    store: &str,
    mode: TransactionMode,
    lease: &TransactionRequestLease,
) {
    execute(
        client,
        Command::Begin {
            transaction: TX,
            mode,
            stores: BTreeSet::from([store_by_name(client, store)]),
            version: None,
            admission: Some(lease.handle().clone()),
        },
    )
    .unwrap();
}

#[test]
fn rejected_commit_rolls_back_an_open_request_before_releasing_admission() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "failed-commit", Location::Memory);
    initialize(&client);
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    let next = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    assert!(matches!(
        execute(
            &client,
            Command::PrepareWrite {
                transaction: TX,
                store: store_by_name(&client, "a"),
                add_only: false,
            }
        )
        .unwrap(),
        CommandResult::Prepared(_)
    ));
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
    assert_eq!(first.handle().status(), TransactionRequestStatus::Finished);
    assert!(next.handle().is_ready());
    start(&client, "a", TransactionMode::ReadWrite, &next);
    let CommandResult::Prepared(prepared) = execute(
        &client,
        Command::PrepareWrite {
            transaction: TX,
            store: store_by_name(&client, "a"),
            add_only: false,
        },
    )
    .unwrap() else {
        panic!("prepared generated key");
    };
    assert_eq!(prepared.key, 1.into());
    execute(&client, Command::Abort { transaction: TX }).unwrap();
}

fn write(client: &DatabaseClient, bytes: &[u8]) {
    assert!(matches!(
        execute(
            client,
            Command::Write {
                transaction: TX,
                store: store_by_name(client, "a"),
                key: None,
                value: bytes.to_vec().into(),
                indexes: vec![],
                add_only: false,
            }
        )
        .unwrap(),
        CommandResult::Key(_)
    ));
}

fn query(client: &DatabaseClient) -> Vec<RecordSnapshot> {
    let CommandResult::Records(records) = execute(
        client,
        Command::Query {
            transaction: TX,
            store: store_by_name(client, "a"),
            query: Query::default(),
        },
    )
    .unwrap() else {
        panic!("expected SQL records")
    };
    records
}

fn large_value() -> crate::IndexedDbValue {
    crate::IndexedDbValue::new(
        vec![9; 4097],
        vec![crate::IndexedDbExternalObject::Blob {
            bytes: vec![7; 64 * 1024].into(),
            mime_type: "application/octet-stream".into(),
        }],
    )
}

#[test]
fn delivered_query_value_survives_commit_and_shutdown() {
    let config = config();
    let service = Service::in_memory_for_test(config).unwrap();
    let client = open(&service, "growing-result", Location::Memory);
    initialize(&client);
    let writer = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &writer);
    execute(
        &client,
        Command::Write {
            transaction: TX,
            store: store_by_name(&client, "a"),
            key: None,
            value: large_value(),
            indexes: vec![],
            add_only: false,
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
    let reader = queue(&client, "a", TransactionMode::ReadOnly);
    start(&client, "a", TransactionMode::ReadOnly, &reader);
    let command = Command::Query {
        transaction: TX,
        store: store_by_name(&client, "a"),
        query: Query::default(),
    };
    let (sender, receiver) = mpsc::channel();
    client
        .submit(command, move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    let reply = receive(&receiver);
    let CommandResult::Records(records) = reply.result.as_ref().unwrap() else {
        panic!("expected query result")
    };
    assert_eq!(records[0].value, Some(large_value()));
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    drop(service);
    let CommandResult::Records(records) = reply.result.unwrap() else {
        panic!("expected retained query result")
    };
    assert_eq!(records[0].value, Some(large_value()));
}

#[test]
fn two_databases_progress_with_one_async_worker_while_the_first_waits_for_js() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let first = open(&service, "first", Location::Memory);
    let second = open(&service, "second", Location::Memory);
    initialize(&first);
    initialize(&second);
    let first_lease = queue(&first, "a", TransactionMode::ReadWrite);
    start(&first, "a", TransactionMode::ReadWrite, &first_lease);
    write(&first, b"uncommitted");
    let second_lease = queue(&second, "a", TransactionMode::ReadWrite);
    start(&second, "a", TransactionMode::ReadWrite, &second_lease);
    write(&second, b"committed");
    execute(
        &second,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert_eq!(
        first_lease.handle().status(),
        TransactionRequestStatus::Started
    );
    execute(&first, Command::Abort { transaction: TX }).unwrap();
    let reader = queue(&second, "a", TransactionMode::ReadOnly);
    start(&second, "a", TransactionMode::ReadOnly, &reader);
    assert_eq!(query(&second)[0].value, Some(b"committed".to_vec().into()));
    execute(
        &second,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    let reader = queue(&first, "a", TransactionMode::ReadOnly);
    start(&first, "a", TransactionMode::ReadOnly, &reader);
    assert!(query(&first).is_empty());
    execute(
        &first,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn readers_overlap_without_committing_or_aborting_a_disjoint_writer() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "scoped-readers", Location::Memory);
    initialize(&client);
    let writer = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &writer);
    write(&client, b"uncommitted");
    assert!(matches!(
        execute(
            &client,
            Command::PrepareWrite {
                transaction: TX,
                store: store_by_name(&client, "a"),
                add_only: false,
            }
        ),
        Ok(CommandResult::Prepared(_))
    ));
    let blocked = queue(&client, "a", TransactionMode::ReadOnly);
    let first = queue(&client, "b", TransactionMode::ReadOnly);
    let second = queue(&client, "b", TransactionMode::ReadOnly);
    let next_writer = queue(&client, "b", TransactionMode::ReadWrite);
    assert_eq!(blocked.handle().status(), TransactionRequestStatus::Pending);
    assert!(first.handle().is_ready());
    assert!(second.handle().is_ready());
    assert_eq!(
        next_writer.handle().status(),
        TransactionRequestStatus::Pending
    );
    let readers = [
        TransactionHandle::from_raw(12),
        TransactionHandle::from_raw(13),
    ];
    for (transaction, lease) in readers.into_iter().zip([&first, &second]) {
        let started = reply(
            &client,
            Command::Begin {
                transaction,
                mode: TransactionMode::ReadOnly,
                stores: (BTreeSet::from(["b".into()]))
                    .into_iter()
                    .map(|name: crate::IndexedDbName| store_by_name(&client, name))
                    .collect(),
                version: None,
                admission: Some(lease.handle().clone()),
            },
        );
        assert!(started.result.is_ok());
        assert_eq!(started.active_transaction, Some(transaction));
        assert!(matches!(
            execute(
                &client,
                Command::Count {
                    transaction,
                    store: store_by_name(&client, "b"),
                    source: Default::default(),
                    range: Default::default(),
                }
            ),
            Ok(CommandResult::Count(0))
        ));
    }
    execute(
        &client,
        Command::Commit {
            transaction: readers[0],
            quota: None,
        },
    )
    .unwrap();
    execute(
        &client,
        Command::Abort {
            transaction: readers[1],
        },
    )
    .unwrap();
    assert_eq!(writer.handle().status(), TransactionRequestStatus::Started);
    assert!(!blocked.handle().is_ready());
    assert!(!next_writer.handle().is_ready());
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert!(blocked.handle().is_ready());
    assert!(next_writer.handle().is_ready());
    start(&client, "a", TransactionMode::ReadOnly, &blocked);
    assert!(
        query(&client).is_empty(),
        "reader completion must not commit the writer"
    );
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn commit_publishes_usage_before_waking_successor_even_without_a_result_receiver() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "publication", Location::Memory);
    initialize(&client);
    let initial = service
        .owner_usage_bytes(&client.identity().owner_key)
        .unwrap();
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    let first_handle = first.handle().clone();
    drop(first);
    let (sender, receiver) = mpsc::channel();
    let observer = service.client.clone();
    let key = client.identity().owner_key.clone();
    let second = client
        .queue_transaction_start(
            DatabaseHandle::from_raw(8),
            &[store_by_name(&client, "a")],
            TransactionMode::ReadOnly,
            Arc::new(move || {
                let _ = sender.send(observer.owner_usage_bytes(&key).unwrap());
            }),
        )
        .unwrap();
    write(&client, &[7; 16384]);
    assert_eq!(
        service
            .owner_usage_bytes(&client.identity().owner_key)
            .unwrap(),
        initial
    );
    assert_eq!(first_handle.status(), TransactionRequestStatus::Started);
    client
        .submit(
            Command::Commit {
                transaction: TX,
                quota: None,
            },
            drop,
        )
        .unwrap();
    let published = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(published > initial);
    assert_eq!(
        service
            .owner_usage_bytes(&client.identity().owner_key)
            .unwrap(),
        published
    );
    assert!(second.handle().is_ready());
    start(&client, "a", TransactionMode::ReadOnly, &second);
    assert_eq!(query(&client)[0].value, Some(vec![7; 16384].into()));
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn private_memory_databases_survive_more_than_eight_connections_on_one_worker() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let mut clients = Vec::new();
    for index in 0..16 {
        let name = format!("memory-{index}");
        let client = open(&service, &name, Location::Memory);
        initialize(&client);
        let lease = queue(&client, "a", TransactionMode::ReadWrite);
        start(&client, "a", TransactionMode::ReadWrite, &lease);
        write(&client, name.as_bytes());
        execute(
            &client,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
        clients.push(client);
    }
    for client in clients {
        let reopened = open(&service, &client.identity().name, Location::Memory);
        assert_eq!(reopened.id(), client.id());
        let reader = queue(&reopened, "a", TransactionMode::ReadOnly);
        start(&reopened, "a", TransactionMode::ReadOnly, &reader);
        let records = query(&reopened);
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].value,
            Some(
                String::from_utf16(client.identity().name.as_utf16())
                    .unwrap()
                    .into_bytes()
                    .into()
            )
        );
        execute(
            &reopened,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
    }
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let mut token = [0; 16];
        moli_crypto::fill_secure_random(&mut token).unwrap();
        let directory = Self(std::env::temp_dir().join(format!(
            "moli-idb-service-{}",
            moli_crypto::sha256_hex(token)
        )));
        std::fs::create_dir(&directory.0).unwrap();
        directory
    }
    fn location(&self, name: &str) -> Location {
        Location::Disk {
            path: self.0.join(name),
            mode: OpenMode::Create,
        }
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn active_disk_transactions_allow_more_than_eight_databases() {
    let directory = Directory::new();
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let mut clients = Vec::new();
    for index in 0..16 {
        let name = format!("disk-{index}");
        let client = open(
            &service,
            &name,
            directory.location(&format!("{name}.sqlite")),
        );
        initialize(&client);
        let lease = queue(&client, "a", TransactionMode::ReadWrite);
        start(&client, "a", TransactionMode::ReadWrite, &lease);
        write(&client, name.as_bytes());
        clients.push((client, lease));
    }
    // Every database above still owns an active transaction on the same worker.
    for (index, (client, _lease)) in clients.iter().enumerate() {
        let (reopened, reply) =
            register(&service, &client.identity().name, client.location.clone());
        assert_eq!(reopened.id(), client.id());
        reply.result.unwrap();
        assert_eq!(reply.active_transaction, Some(TX));
        assert_eq!(query(client).len(), 1);
        let command = if index % 2 == 0 {
            Command::Commit {
                transaction: TX,
                quota: None,
            }
        } else {
            Command::Abort { transaction: TX }
        };
        execute(client, command).unwrap();
    }
    service.shutdown().unwrap();
    let service = Service::in_memory_for_test(config()).unwrap();
    for (index, (client, _lease)) in clients.iter().enumerate() {
        let Location::Disk { path, .. } = &client.location else {
            panic!("disk database");
        };
        let reopened = open(
            &service,
            &client.identity().name,
            Location::Disk {
                path: path.clone(),
                mode: OpenMode::Existing,
            },
        );
        let reader = queue(&reopened, "a", TransactionMode::ReadOnly);
        start(&reopened, "a", TransactionMode::ReadOnly, &reader);
        let records = query(&reopened);
        assert_eq!(records.len(), usize::from(index % 2 == 0));
        if let Some(record) = records.first() {
            assert_eq!(
                record.value,
                Some(
                    String::from_utf16(client.identity().name.as_utf16())
                        .unwrap()
                        .into_bytes()
                        .into()
                )
            );
        }
        execute(
            &reopened,
            Command::Commit {
                transaction: TX,
                quota: None,
            },
        )
        .unwrap();
    }
}

#[test]
fn closed_disk_connection_does_not_recreate_a_missing_database() {
    let directory = Directory::new();
    let service = Service::in_memory_for_test(config()).unwrap();
    let first = open(&service, "first", directory.location("first.sqlite"));
    initialize(&first);
    execute(&first, Command::Close).unwrap();
    let path = directory.0.join("first.sqlite");
    std::fs::remove_file(&path).unwrap();
    let (_, reply) = register(
        &service,
        "first",
        Location::Disk {
            path: path.clone(),
            mode: OpenMode::Existing,
        },
    );
    assert!(reply.result.is_err());
    assert!(
        !path.exists(),
        "a previously identified database must never be recreated"
    );
}

#[test]
fn abort_and_shutdown_cancel_waiting_admission() {
    let settings = config();
    let mut service = Service::in_memory_for_test(settings).unwrap();
    let client = open(&service, "control", Location::Memory);
    initialize(&client);
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    write(&client, b"rollback");
    let second = queue(&client, "a", TransactionMode::ReadOnly);

    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert!(second.handle().is_ready());
    service.shutdown().unwrap();
    assert!(client.is_closed());
    assert_eq!(second.handle().status(), TransactionRequestStatus::Canceled);
}

#[test]
fn inline_key_round_trip_publishes_usage_only_after_commit() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "inline", Location::Memory);
    initialize(&client);
    let initial = service
        .owner_usage_bytes(&client.identity().owner_key)
        .unwrap();
    let lease = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &lease);

    let (sender, receiver) = mpsc::channel();
    client
        .submit(
            Command::PrepareWrite {
                transaction: TX,
                store: store_by_name(&client, "a"),
                add_only: false,
            },
            move |reply| {
                let _ = sender.send(reply);
            },
        )
        .unwrap();
    let prepared = receive(&receiver);
    let CommandResult::Prepared(write) = prepared.result.unwrap() else {
        panic!("expected prepared write")
    };
    assert_eq!(write.key, 1.into());

    let (sender, receiver) = mpsc::channel();
    client
        .submit(
            Command::FinishWrite {
                transaction: TX,
                request: write.id,
                value: vec![7; 16384].into(),
                indexes: vec![],
            },
            move |reply| {
                let _ = sender.send(reply);
            },
        )
        .unwrap();
    let result = receive(&receiver);
    assert!(matches!(result.result, Ok(CommandResult::Key(_))));

    assert_eq!(
        service
            .owner_usage_bytes(&client.identity().owner_key)
            .unwrap(),
        initial
    );
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert!(
        service
            .owner_usage_bytes(&client.identity().owner_key)
            .unwrap()
            > initial
    );
    drop(result);
}

#[test]
fn pending_writers_above_the_old_admission_limit_keep_their_order() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "pending-writers", Location::Memory);
    initialize(&client);
    let pending = (0..1050)
        .map(|_| queue(&client, "a", TransactionMode::ReadWrite))
        .collect::<std::collections::VecDeque<_>>();
    assert!(pending.front().unwrap().handle().is_ready());
    assert!(
        pending
            .iter()
            .skip(1)
            .all(|lease| { lease.handle().status() == TransactionRequestStatus::Pending })
    );

    for lease in pending {
        assert!(lease.handle().is_ready());
        drop(lease);
    }
    assert!(
        queue(&client, "a", TransactionMode::ReadWrite)
            .handle()
            .is_ready()
    );
}

#[test]
fn closing_and_registering_admission_cannot_leave_a_live_lease() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "close-race", Location::Memory);
    initialize(&client);
    let guard = client.state.admission_gate.lock();
    let barrier = std::sync::Barrier::new(2);
    let (sender, receiver) = mpsc::channel();
    let admission = std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            barrier.wait();
            client.queue_transaction_start(
                DatabaseHandle::from_raw(7),
                &[store_by_name(&client, "a")],
                TransactionMode::ReadOnly,
                Arc::new(|| {}),
            )
        });
        barrier.wait();
        let sent = client.submit(Command::Close, move |reply| {
            let _ = sender.send(reply);
        });
        drop(guard);
        sent.unwrap();
        receive(&receiver).result.unwrap();
        thread.join().unwrap()
    });
    if let Ok(lease) = admission {
        assert_eq!(lease.handle().status(), TransactionRequestStatus::Canceled);
    }
    assert!(client.is_closed());
    assert!(
        client
            .queue_transaction_start(
                DatabaseHandle::from_raw(7),
                &[store_by_name(&client, "a")],
                TransactionMode::ReadOnly,
                Arc::new(|| {})
            )
            .is_err()
    );
}

#[test]
fn stale_or_foreign_admission_cannot_start_another_database() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let first = open(&service, "first", Location::Memory);
    let second = open(&service, "second", Location::Memory);
    initialize(&first);
    initialize(&second);
    let first_lease = queue(&first, "a", TransactionMode::ReadWrite);
    let wrong = || Command::Begin {
        transaction: TX,
        mode: TransactionMode::ReadWrite,
        stores: (BTreeSet::from(["a".into()]))
            .into_iter()
            .map(|name: crate::IndexedDbName| store_by_name(&first, name))
            .collect(),
        version: None,
        admission: Some(first_lease.handle().clone()),
    };
    assert!(matches!(
        execute(&second, wrong()),
        Err(IndexedDbError::InvalidState(_))
    ));
    assert!(first_lease.handle().is_ready());
    start(&first, "a", TransactionMode::ReadWrite, &first_lease);
    write(&first, b"rollback on close");
    let pending = queue(&first, "a", TransactionMode::ReadOnly);
    execute(&first, Command::Close).unwrap();
    assert_eq!(
        first_lease.handle().status(),
        TransactionRequestStatus::Canceled
    );
    assert_eq!(
        pending.handle().status(),
        TransactionRequestStatus::Canceled
    );
    assert!(matches!(
        first.submit(Command::Abort { transaction: TX }, drop),
        Err(DispatchError::Closed)
    ));
    let reopened = open(&service, "first", Location::Memory);
    assert_ne!(first.id(), reopened.id());
    initialize(&reopened);
    assert!(matches!(
        execute(&reopened, wrong()),
        Err(IndexedDbError::InvalidState(_))
    ));
    let reader = queue(&reopened, "a", TransactionMode::ReadOnly);
    start(&reopened, "a", TransactionMode::ReadOnly, &reader);
    assert!(query(&reopened).is_empty());
    execute(
        &reopened,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn duplicate_identity_reuses_client_but_generation_and_path_conflicts_are_rejected() {
    let directory = Directory::new();
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "same", directory.location("same.sqlite"));
    initialize(&client);
    let same = open(&service, "same", directory.location("same.sqlite"));
    assert_eq!(same.id(), client.id());
    let mut changed = identity("same");
    changed.generation[0] ^= 1;
    assert!(matches!(
        service.open(changed, directory.location("same.sqlite"), drop),
        Err(DispatchError::IdentityConflict)
    ));
    assert!(matches!(
        service.open(identity("another"), directory.location("same.sqlite"), drop),
        Err(DispatchError::IdentityConflict)
    ));
    assert!(matches!(
        service.open(identity("same"), directory.location("another.sqlite"), drop),
        Err(DispatchError::IdentityConflict)
    ));
    let reader = queue(&client, "a", TransactionMode::ReadOnly);
    start(&client, "a", TransactionMode::ReadOnly, &reader);
    assert!(query(&client).is_empty());
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn recoverable_write_failure_and_inline_cancellation_keep_transaction_admission() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "request-rollback", Location::Memory);
    initialize(&client);
    let initial = service
        .owner_usage_bytes(&client.identity().owner_key)
        .unwrap();
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    let successor = queue(&client, "a", TransactionMode::ReadOnly);
    let failed = execute(
        &client,
        Command::Write {
            transaction: TX,
            store: store_by_name(&client, "a"),
            key: Some(
                (0..=crate::MAX_KEY_DEPTH)
                    .fold(crate::Key::from(1), |key, _| crate::Key::Array(vec![key])),
            ),
            value: b"invalid key".to_vec().into(),
            indexes: vec![],
            add_only: false,
        },
    );
    assert!(matches!(failed, Err(IndexedDbError::Data(_))));
    assert!(query(&client).is_empty());
    assert_eq!(first.handle().status(), TransactionRequestStatus::Started);
    assert_eq!(
        successor.handle().status(),
        TransactionRequestStatus::Pending
    );
    let CommandResult::Prepared(prepared) = execute(
        &client,
        Command::PrepareWrite {
            transaction: TX,
            store: store_by_name(&client, "a"),
            add_only: false,
        },
    )
    .unwrap() else {
        panic!("expected inline key")
    };
    assert_eq!(prepared.key, 1.into());
    execute(
        &client,
        Command::CancelWrite {
            transaction: TX,
            request: prepared.id,
        },
    )
    .unwrap();
    assert_eq!(
        successor.handle().status(),
        TransactionRequestStatus::Pending
    );
    write(&client, b"survives");
    assert_eq!(
        service
            .owner_usage_bytes(&client.identity().owner_key)
            .unwrap(),
        initial
    );
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
    assert!(successor.handle().is_ready());
    start(&client, "a", TransactionMode::ReadOnly, &successor);
    let records = query(&client);
    assert_eq!(records[0].primary_key, 1.into());
    assert_eq!(records[0].value, Some(b"survives".to_vec().into()));
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

fn with_database(client: &DatabaseClient, operation: impl FnOnce(&mut Database) + Send + 'static) {
    let (sender, receiver) = mpsc::channel();
    client
        .owner
        .submit(
            move |owner| {
                let config = owner.config;
                let entry = owner.entry()?;
                entry.connect(config)?;
                let mut database = entry.database.as_ref().unwrap().lock();
                if database.connection.is_autocommit() {
                    database.sync_blob_refs()?;
                }
                operation(&mut database);
                Ok(())
            },
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
}

#[test]
fn completion_reports_a_recoverable_request_error_with_its_live_sql_owner() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "live-receipt", Location::Memory);
    initialize(&client);
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    write(&client, b"original");
    let next = queue(&client, "a", TransactionMode::ReadOnly);
    let duplicate = reply(
        &client,
        Command::Write {
            transaction: TX,
            store: store_by_name(&client, "a"),
            key: Some(1.into()),
            value: b"duplicate".to_vec().into(),
            indexes: vec![],
            add_only: true,
        },
    );
    assert!(matches!(
        duplicate.result,
        Err(IndexedDbError::Constraint(_))
    ));
    assert_eq!(duplicate.active_transaction, Some(TX));
    assert_eq!(first.handle().status(), TransactionRequestStatus::Started);
    assert!(!next.handle().is_ready());
    let committed = reply(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    );
    assert!(committed.result.is_ok());
    assert_eq!(committed.active_transaction, None);
    assert_eq!(first.handle().status(), TransactionRequestStatus::Finished);
    assert!(next.handle().is_ready());
}

#[test]
fn lost_read_transaction_clears_the_rust_owner_before_releasing_admission() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "lost-read-owner", Location::Memory);
    initialize(&client);
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    write(&client, b"must roll back");
    let next = queue(&client, "a", TransactionMode::ReadWrite);
    // Simulate an automatic SQLite rollback outside our write SAVEPOINT path:
    // the native connection is autocommit, while Rust still has ActiveTransaction.
    with_database(&client, |database| {
        database.connection.execute_batch("ROLLBACK").unwrap();
    });
    let failure = reply(
        &client,
        Command::Count {
            transaction: TX,
            store: store_by_name(&client, "a"),
            source: Default::default(),
            range: Default::default(),
        },
    );
    assert!(matches!(
        failure.result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    assert_eq!(failure.active_transaction, None);
    assert_eq!(first.handle().status(), TransactionRequestStatus::Finished);
    assert!(next.handle().is_ready());
    start(&client, "a", TransactionMode::ReadWrite, &next);
    let value = reply(
        &client,
        Command::Write {
            transaction: TX,
            store: store_by_name(&client, "a"),
            key: None,
            value: b"new".to_vec().into(),
            indexes: vec![],
            add_only: false,
        },
    );
    assert!(matches!(value.result, Ok(CommandResult::Key(key)) if key == 1.into()));
    assert_eq!(value.active_transaction, Some(TX));
    execute(&client, Command::Abort { transaction: TX }).unwrap();
}

#[test]
fn automatic_whole_transaction_rollback_has_a_terminal_receipt() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "rollback-receipt", Location::Memory);
    initialize(&client);
    with_database(&client, |database| {
        database.connection.execute_batch("CREATE TEMP TRIGGER forced_rollback BEFORE DELETE ON main.records BEGIN SELECT RAISE(ROLLBACK, 'injected rollback'); END").unwrap();
    });
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    write(&client, b"first request");
    let next = queue(&client, "a", TransactionMode::ReadOnly);
    let failure = reply(
        &client,
        Command::Delete {
            transaction: TX,
            store: store_by_name(&client, "a"),
            range: Default::default(),
        },
    );
    assert!(matches!(
        failure.result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    assert_eq!(failure.active_transaction, None);
    assert!(next.handle().is_ready());
    start(&client, "a", TransactionMode::ReadOnly, &next);
    assert!(matches!(
        execute(
            &client,
            Command::Count {
                transaction: TX,
                store: store_by_name(&client, "a"),
                source: Default::default(),
                range: Default::default(),
            }
        )
        .unwrap(),
        CommandResult::Count(0)
    ));
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

#[test]
fn orphan_sql_begin_is_rolled_back_before_a_new_owner_can_start() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "orphan-owner", Location::Memory);
    initialize(&client);
    with_database(&client, |database| {
        database
            .connection
            .execute_batch("BEGIN IMMEDIATE")
            .unwrap();
    });
    let failure = reply(
        &client,
        Command::Count {
            transaction: TX,
            store: store_by_name(&client, "a"),
            source: Default::default(),
            range: Default::default(),
        },
    );
    assert!(matches!(
        failure.result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    assert_eq!(failure.active_transaction, None);
    let next = queue(&client, "a", TransactionMode::ReadOnly);
    start(&client, "a", TransactionMode::ReadOnly, &next);
    execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: None,
        },
    )
    .unwrap();
}

unsafe extern "C" fn deny_rollback(
    _user: *mut std::ffi::c_void,
    action: std::ffi::c_int,
    first: *const std::ffi::c_char,
    _second: *const std::ffi::c_char,
    _database: *const std::ffi::c_char,
    _trigger: *const std::ffi::c_char,
) -> std::ffi::c_int {
    if action == rusqlite::ffi::SQLITE_TRANSACTION
        && !first.is_null()
        && unsafe { std::ffi::CStr::from_ptr(first) }.to_bytes() == b"ROLLBACK"
    {
        rusqlite::ffi::SQLITE_DENY
    } else {
        rusqlite::ffi::SQLITE_OK
    }
}

#[test]
fn unowned_connection_that_cannot_roll_back_is_closed_before_its_receipt() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "unrecoverable-owner", Location::Memory);
    initialize(&client);
    with_database(&client, |database| {
        database
            .connection
            .execute_batch("BEGIN IMMEDIATE")
            .unwrap();
        assert_eq!(
            unsafe {
                rusqlite::ffi::sqlite3_set_authorizer(
                    database.connection.handle(),
                    Some(deny_rollback),
                    std::ptr::null_mut(),
                )
            },
            rusqlite::ffi::SQLITE_OK
        );
    });
    let failure = reply(
        &client,
        Command::Count {
            transaction: TX,
            store: store_by_name(&client, "a"),
            source: Default::default(),
            range: Default::default(),
        },
    );
    assert!(failure.result.is_err());
    assert_eq!(failure.active_transaction, None);
    assert!(client.is_closed());
    assert!(matches!(
        client.submit(Command::Abort { transaction: TX }, |_| {}),
        Err(DispatchError::Closed)
    ));
}

#[test]
fn stale_request_receipt_identifies_but_does_not_end_the_successor_sql_owner() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = open(&service, "successor-owner", Location::Memory);
    initialize(&client);
    let first = queue(&client, "a", TransactionMode::ReadWrite);
    start(&client, "a", TransactionMode::ReadWrite, &first);
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    let second = queue(&client, "a", TransactionMode::ReadWrite);
    let current = TransactionHandle::from_raw(22);
    execute(
        &client,
        Command::Begin {
            transaction: current,
            mode: TransactionMode::ReadWrite,
            stores: (BTreeSet::from(["a".into()]))
                .into_iter()
                .map(|name: crate::IndexedDbName| store_by_name(&client, name))
                .collect(),
            version: None,
            admission: Some(second.handle().clone()),
        },
    )
    .unwrap();
    execute(
        &client,
        Command::Write {
            transaction: current,
            store: store_by_name(&client, "a"),
            key: None,
            value: b"successor".to_vec().into(),
            indexes: vec![],
            add_only: false,
        },
    )
    .unwrap();
    let third = queue(&client, "a", TransactionMode::ReadOnly);
    let stale = reply(
        &client,
        Command::Count {
            transaction: TX,
            store: store_by_name(&client, "a"),
            source: Default::default(),
            range: Default::default(),
        },
    );
    assert!(matches!(
        stale.result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    assert_eq!(stale.active_transaction, None);
    assert_eq!(second.handle().status(), TransactionRequestStatus::Started);
    assert!(!third.handle().is_ready());
    assert!(matches!(
        execute(
            &client,
            Command::Count {
                transaction: current,
                store: store_by_name(&client, "a"),
                source: Default::default(),
                range: Default::default(),
            }
        )
        .unwrap(),
        CommandResult::Count(1)
    ));
    execute(
        &client,
        Command::Commit {
            transaction: current,
            quota: None,
        },
    )
    .unwrap();
    assert!(third.handle().is_ready());
}

// Synchronous bridges belong to native test boundaries, never the renderer API.
impl DatabaseClient {
    fn open_connection_for_test(
        &self,
        wake: crate::VersionChangeWake,
    ) -> Result<DatabaseConnection, IndexedDbError> {
        let (sender, receiver) = mpsc::channel();
        self.open_connection(wake, move |reply| {
            let _ = sender.send(reply);
        })
        .map_err(catalog::dispatch_error)?;
        match receive(&receiver).result? {
            CommandResult::Connection(connection) => Ok(connection),
            _ => panic!("expected a logical connection receipt"),
        }
    }
}

fn physical_connection(client: &DatabaseClient) -> bool {
    let (sender, receiver) = mpsc::channel();
    client
        .owner
        .submit(
            |owner| {
                Ok(owner
                    .entry
                    .as_ref()
                    .is_some_and(|entry| entry.database.is_some()))
            },
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
}

struct HeldDatabase(mpsc::Sender<()>);
impl Drop for HeldDatabase {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}
fn hold_database(client: &DatabaseClient) -> HeldDatabase {
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    client
        .owner
        .submit(
            move |owner| {
                let _connection = owner
                    .entry
                    .as_ref()
                    .and_then(|entry| entry.database.as_ref())
                    .map(|db| db.lock());
                entered.send(()).unwrap();
                // The guard owns this barrier. A watchdog here could release
                // the owner while a slow test still relies on it being held.
                // Callers bound their observations and release on unwind.
                blocked.recv().unwrap();
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    HeldDatabase(release)
}

fn maintain_all(service: &Service, now: Instant) {
    let mut pending = maintenance::PendingChecks::new();
    maintenance::submit_round(&service.registry, now, &mut pending);
    service
        .client
        .runtime
        .wait(async move {
            for receipt in pending.into_values() {
                receipt.await.unwrap().unwrap();
            }
        })
        .unwrap();
}
fn reap_idle(service: &Service) {
    maintain_all(
        service,
        Instant::now() + maintenance::IDLE_GRACE + Duration::from_secs(1),
    );
}
