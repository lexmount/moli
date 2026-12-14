use super::*;

fn wait_for_stop(client: &DatabaseClient) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.owner.is_stopping() {
        assert!(Instant::now() < deadline, "database queue was not sealed");
        std::thread::yield_now();
    }
}

fn assert_pending(receiver: &mpsc::Receiver<std::io::Result<Vec<u8>>>) {
    assert!(
        matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "a read must wait for the current connection operation"
    );
}

#[test]
fn lazy_blob_reads_wait_for_owner_clear() {
    let directory = Directory::new();
    let mut service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "blob-clear-race");
    let blob = committed_blob(&client);
    std::thread::scope(|scope| {
        let held = hold_database(&client);
        let clear = service.prepare_clear_owner(OWNER.to_vec()).unwrap();
        let clearing = scope.spawn(move || clear.execute());
        wait_for_stop(&client);
        let whole = read_async(&blob);
        let slice = read_async(&blob.slice(9..17));
        assert_pending(&whole);
        assert_pending(&slice);
        drop(held);
        assert_eq!(
            read_result(&whole).unwrap(),
            b"survives database retirement"
        );
        assert_eq!(read_result(&slice).unwrap(), b"database");
        clearing.join().unwrap().unwrap();
    });
    assert!(service.databases(OWNER).unwrap().is_empty());
    service.shutdown().unwrap();
    assert_eq!(
        blob.read_blocking().unwrap(),
        b"survives database retirement"
    );
}

#[test]
fn lazy_blob_reads_wait_for_service_shutdown() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "blob-shutdown-race");
    let blob = committed_blob(&client);
    std::thread::scope(|scope| {
        let held = hold_database(&client);
        let shutdown = scope.spawn(|| service.shutdown());
        wait_for_stop(&client);
        let first = read_async(&blob);
        let second = read_async(&blob);
        assert_pending(&first);
        assert_pending(&second);
        drop(held);
        shutdown.join().unwrap().unwrap();
        assert_eq!(
            read_result(&first).unwrap(),
            b"survives database retirement"
        );
        assert_eq!(
            read_result(&second).unwrap(),
            b"survives database retirement"
        );
    });
    assert_eq!(
        blob.read_blocking().unwrap(),
        b"survives database retirement"
    );
}

#[test]
fn lazy_blob_reads_concurrent_with_delete_use_the_original_connection() {
    let directory = Directory::new();
    let mut service = Service::on_disk(directory.0.join("idb-lite"), config()).unwrap();
    let client = resolve(&service, OWNER, "blob-delete-race");
    let blob = committed_blob(&client);
    let held = hold_database(&client);
    let (deleted, deletion) = mpsc::channel();
    client
        .submit(Command::DeleteDatabase, move |reply| {
            let _ = deleted.send(reply);
        })
        .unwrap();
    let reading = read_async(&blob);
    assert!(!client.owner.is_stopping());
    assert_pending(&reading);
    drop(held);
    receive(&deletion).result.unwrap();
    assert_eq!(
        read_result(&reading).unwrap(),
        b"survives database retirement"
    );
    service.shutdown().unwrap();
    assert_eq!(
        blob.read_blocking().unwrap(),
        b"survives database retirement"
    );
}

#[test]
fn blob_reads_complete_in_order_after_the_service_stops() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "ordered");
    let blob = committed_blob(&client);
    service.shutdown().unwrap();
    let (sender, receiver) = mpsc::channel();
    for i in 0..32 {
        let sender = sender.clone();
        blob.read_all(Box::new(move |bytes| {
            sender.send((i, bytes.unwrap())).unwrap();
        }));
    }
    drop(blob);
    for i in 0..32 {
        let (index, bytes) = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(index, i);
        assert_eq!(bytes, b"survives database retirement");
    }
}

#[test]
fn lazy_blob_reads_report_corrupt_chunks_after_shutdown() {
    let mut service = Service::in_memory_for_test(config()).unwrap();
    let client = resolve(&service, OWNER, "blob-corrupt-shutdown-race");
    let blob = committed_blob(&client);
    replace_chunk_for_test(&client, vec![0]);
    std::thread::scope(|scope| {
        let held = hold_database(&client);
        let shutdown = scope.spawn(|| service.shutdown());
        wait_for_stop(&client);
        let reading = read_async(&blob);
        assert_pending(&reading);
        drop(held);
        shutdown.join().unwrap().unwrap();
        let error = read_result(&reading).unwrap_err();
        assert_eq!(
            blob.read_blocking().unwrap_err().to_string(),
            error.to_string()
        );
    });
}

#[test]
fn queued_read_is_the_last_lease_during_delete_and_until_delivery() {
    let directory = Directory::new();
    let root = directory.0.join("idb-lite");
    let service = Service::on_disk(root.clone(), config()).unwrap();
    let client = resolve(&service, OWNER, "in-flight");
    let blob = committed_blob(&client);
    let held = hold_database(&client);
    let (deleted, deletion) = mpsc::channel();
    client
        .submit(Command::DeleteDatabase, move |reply| {
            let _ = deleted.send(reply);
        })
        .unwrap();
    let (result, delivery) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    blob.read_all(Box::new(move |bytes| {
        result.send(bytes).unwrap();
        wait.recv_timeout(Duration::from_secs(10)).unwrap();
    }));
    drop(blob);
    drop(held);
    receive(&deletion).result.unwrap();
    assert_eq!(
        read_result(&delivery).unwrap(),
        b"survives database retirement"
    );
    assert_no_trash(&root);
    assert!(ConnectionOwner::inspect(&path(&client), |_| ()).is_some());
    release.send(()).unwrap();
    wait_for_close(&path(&client));
}
