use super::*;
use moli_file_api::{BlobReadCompletion, BlobSource};
use std::ops::Range;

type Pull = (Range<usize>, BlobReadCompletion);

#[derive(Debug)]
struct ControlledSource(mpsc::Sender<Pull>);

impl BlobSource for ControlledSource {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        self.0.send((range, complete)).unwrap();
    }
}

fn controlled(len: usize) -> (BlobData, mpsc::Receiver<Pull>) {
    let (send, receive) = mpsc::channel();
    (
        BlobData::from_source(Arc::new(ControlledSource(send)), len),
        receive,
    )
}

fn pull(requests: &mpsc::Receiver<Pull>, expected: Range<usize>) -> BlobReadCompletion {
    let (range, complete) = requests.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(range, expected);
    assert!(matches!(
        requests.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    complete
}

fn submit(client: &DatabaseClient, command: Command) -> mpsc::Receiver<Completion> {
    let (send, receive) = mpsc::channel();
    client
        .submit(command, move |reply| {
            let _ = send.send(reply);
        })
        .unwrap();
    receive
}

const COMMIT: Command = Command::Commit {
    transaction: TX,
    quota: None,
};

#[test]
fn superseded_and_rejected_sources_are_never_pulled_but_delivered_slices_survive() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "deferred");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let (first, reads) = controlled(CHUNK_BYTES * 8);
    let identity = first.identity_hash();
    put_blob(&client, first);
    let delivered = read_blob(&client);
    assert_eq!(delivered.identity_hash(), identity);
    put_blob(&client, vec![1]);
    commit(&client);
    assert!(reads.try_recv().is_err());

    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let (second, rejected) = controlled(CHUNK_BYTES * 8);
    put_blob(&client, second);
    let after_abort = read_blob(&client);
    let result = execute(
        &client,
        Command::Commit {
            transaction: TX,
            quota: Some(QuotaCheck {
                quota: 1,
                committed_usage: 0,
            }),
        },
    );
    assert!(matches!(result, Err(IndexedDbError::QuotaExceeded { .. })));
    assert!(rejected.try_recv().is_err());
    assert_counts(&client, 1, 1, 1);
    for (blob, requests) in [(delivered, reads), (after_abort, rejected)] {
        let result = read_async(&blob.slice(5..8));
        pull(&requests, 5..8)(Ok(vec![3; 3]));
        assert_eq!(read_result(&result).unwrap(), [3; 3]);
    }
}

#[test]
fn streaming_commit_yields_to_blob_reads_but_keeps_command_order() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "stream");
    let old = committed_blob(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let (input, reads) = controlled(CHUNK_BYTES * 2 + 7);
    put_blob(&client, input);
    let committing = submit(&client, COMMIT);
    let first = pull(&reads, 0..CHUNK_BYTES);
    let queued = submit(&client, Command::Abort { transaction: TX });
    // Immutable reads can proceed while web commands wait behind the commit.
    assert_eq!(
        read_result(&read_async(&old.slice(9..17))).unwrap(),
        b"database"
    );
    assert!(matches!(queued.try_recv(), Err(mpsc::TryRecvError::Empty)));
    first(Ok(vec![3; CHUNK_BYTES]));
    pull(&reads, CHUNK_BYTES..2 * CHUNK_BYTES)(Ok(vec![5; CHUNK_BYTES]));
    pull(&reads, 2 * CHUNK_BYTES..2 * CHUNK_BYTES + 7)(Ok(vec![9; 7]));
    receive(&committing).result.unwrap();
    assert!(matches!(
        receive(&queued).result,
        Err(IndexedDbError::TransactionInactive(_))
    ));
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let stored = read_blob(&client);
    commit(&client);
    assert_eq!(
        stored
            .slice(CHUNK_BYTES - 1..CHUNK_BYTES + 1)
            .read_blocking()
            .unwrap(),
        [3, 5]
    );
    assert_eq!(
        stored
            .slice(2 * CHUNK_BYTES - 1..stored.len())
            .read_blocking()
            .unwrap(),
        [5, 9, 9, 9, 9, 9, 9, 9]
    );
}

#[test]
fn same_generation_slice_and_foreign_source_can_feed_one_commit() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "writer");
    let source = resolve(&service, OWNER, "source");
    let local = committed_blob(&client);
    let remote = committed_blob(&source);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let data = BlobData::concat(vec![
        local.slice(0..8),
        vec![b' '].into(),
        remote.slice(9..17),
    ])
    .unwrap();
    put_blob(&client, data);
    commit(&client);
    let _read = begin_blob(&client, TransactionMode::ReadOnly);
    let copied = read_blob(&client);
    commit(&client);
    assert_eq!(copied.read_blocking().unwrap(), b"survives database");
}

#[test]
fn failed_short_or_cancelled_reads_roll_back_written_chunks_and_release_admission() {
    let service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "failure");
    let original = committed_blob(&client);
    let usage = pages(&client);
    for response in [
        Some(Err(std::io::Error::other("read failure"))),
        Some(Ok(vec![])),
        None,
    ] {
        let _write = begin_blob(&client, TransactionMode::ReadWrite);
        let (input, requests) = controlled(CHUNK_BYTES + 1);
        put_blob(&client, input);
        let committing = submit(&client, COMMIT);
        pull(&requests, 0..CHUNK_BYTES)(Ok(vec![7; CHUNK_BYTES]));
        let complete = pull(&requests, CHUNK_BYTES..CHUNK_BYTES + 1);
        match response {
            Some(data) => complete(data),
            None => drop(complete),
        }
        let reply = receive(&committing);
        assert!(matches!(reply.result, Err(IndexedDbError::Io(_))));
        assert_eq!(reply.active_transaction, None);
        assert_eq!(pages(&client), usage);
        assert_counts(&client, 1, 1, 1);
    }
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    assert_eq!(read_blob(&client), original);
    put_blob(&client, vec![0]);
    commit(&client);
}

#[test]
fn shutdown_settles_parked_commands_and_ignores_late_chunk_completion() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "cancel");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let (input, requests) = controlled(1);
    put_blob(&client, input);
    let committing = submit(&client, COMMIT);
    let complete = pull(&requests, 0..1);
    let queued = submit(&client, Command::Abort { transaction: TX });
    service.shutdown().unwrap();
    assert!(receive(&committing).result.is_err());
    assert!(receive(&queued).result.is_err());
    complete(Ok(vec![1]));
}

#[test]
fn multi_key_writer_spills_excess_memory_and_delivered_data_survives_abort() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "multi-key");
    initialize(&client);
    let _write = begin_blob(&client, TransactionMode::ReadWrite);
    let store = store_by_name(&client, "a");
    let size = 8 * 1024 * 1024;
    for key in 1..=4 {
        execute(
            &client,
            Command::Write {
                transaction: TX,
                store,
                key: Some(key.into()),
                value: blob_value(vec![key as u8; size]),
                indexes: vec![],
                add_only: false,
            },
        )
        .unwrap();
    }
    assert_counts(&client, 4, 4, 0);
    let CommandResult::Records(records) = execute(
        &client,
        Command::Query {
            transaction: TX,
            store,
            query: Query {
                limit: 4,
                blob_references: true,
                ..Default::default()
            },
        },
    )
    .unwrap() else {
        panic!("Blob records")
    };
    assert_eq!(records.len(), 4);
    let inputs: Vec<_> = records
        .iter()
        .map(|record| {
            let crate::IndexedDbExternalObject::Blob { bytes, .. } =
                &record.value.as_ref().unwrap().external_objects()[0]
            else {
                panic!("Blob input")
            };
            bytes
        })
        .collect();
    assert!(
        inputs
            .iter()
            .filter(|blob| blob.as_bytes().is_some())
            .count()
            <= 2
    );
    execute(&client, Command::Abort { transaction: TX }).unwrap();
    assert_counts(&client, 0, 0, 0);
    service.shutdown().unwrap();
    for (index, input) in inputs.iter().enumerate() {
        assert_eq!(
            input.slice(size - 2..size).read_blocking().unwrap(),
            [(index + 1) as u8; 2]
        );
    }
}
