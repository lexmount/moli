//! Kill a real owner process without running SQLite/Service destructors. This
//! checks process-crash recovery, not the stronger guarantee of power-loss sync.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command as ProcessCommand, Stdio},
};

const ROOT_ENV: &str = "MOLI_TEST_IDB_CRASH_ROOT";
const CASE_ENV: &str = "MOLI_TEST_IDB_CRASH_CASE";
const READY: &str = "MOLI_IDB_CRASH_READY ";
const PROGRESS: &str = "MOLI_IDB_CRASH_PROGRESS ";
const NAME: &str = "crash-recovery";

fn report_progress(stage: &str) {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{PROGRESS}{stage}").unwrap();
    output.flush().unwrap();
}

fn preparation_boundary(case: &str) -> Option<Boundary> {
    match case {
        "allocated" => Some(Boundary::Allocated),
        _ => None,
    }
}

fn crash_child(root: PathBuf, case: &str) {
    report_progress("child started");
    let service = Service::on_disk(root, config()).unwrap();
    report_progress("catalog opened");
    if let Some(boundary) = preparation_boundary(case) {
        service.catalog_for_test().interrupt_at(boundary);
    }
    let (sender, receiver) = mpsc::channel();
    let client = service
        .resolve(OWNER.to_vec(), NAME.into(), move |reply| {
            let _ = sender.send(reply);
        })
        .unwrap();
    let completion = receive(&receiver);
    assert_eq!(
        completion.result.is_err(),
        preparation_boundary(case).is_some()
    );
    report_progress("database resolved");
    // Keep a real Web connection open for the committed-WAL crash case.
    // An idle disk owner can now checkpoint and close before shutdown.
    let _connection = completion
        .result
        .is_ok()
        .then(|| client.open_connection_for_test(Arc::new(|| {})).unwrap());
    report_progress("connection opened");
    let mut active = None;
    let mut held_blob = None;
    if preparation_boundary(case).is_none() && case != "unpublished" {
        seed(&client);
        report_progress("seed committed");
        match case {
            "committed" => {}
            "orphan" | "leased-reset" => {
                held_blob = Some(lazy_blob_tests::orphan_for_crash(&client));
                if case == "leased-reset" {
                    execute(&client, Command::DeleteDatabase).unwrap();
                }
            }
            "write" | "prepared-write" => {
                active = Some(queue(&client, "a", TransactionMode::ReadWrite));
                start(
                    &client,
                    "a",
                    TransactionMode::ReadWrite,
                    active.as_ref().unwrap(),
                );
                report_progress("transaction started");
                if case == "write" {
                    write(&client, &[9; 8192]);
                } else {
                    assert!(matches!(
                        execute(
                            &client,
                            Command::PrepareWrite {
                                transaction: TX,
                                store: store_by_name(&client, "a"),
                                add_only: false,
                            },
                        )
                        .unwrap(),
                        CommandResult::Prepared(_)
                    ));
                }
            }
            "upgrade" => {
                execute(
                    &client,
                    Command::Begin {
                        transaction: TX,
                        mode: TransactionMode::VersionChange,
                        stores: BTreeSet::new(),
                        version: Some(2),
                        admission: None,
                    },
                )
                .unwrap();
                execute(
                    &client,
                    Command::CreateStore {
                        transaction: TX,
                        store: client.allocate_store_id().unwrap(),
                        name: "uncommitted".into(),
                        options: ObjectStoreOptions::default(),
                    },
                )
                .unwrap();
            }
            "deleted" | "renamed" => {
                let boundary = match case {
                    "renamed" => Some(Boundary::Renamed),
                    _ => None,
                };
                if let Some(boundary) = boundary {
                    service.catalog_for_test().interrupt_at(boundary);
                }
                assert_eq!(
                    execute(&client, Command::DeleteDatabase).is_err(),
                    boundary.is_some()
                );
            }
            _ => panic!("unknown crash case: {case}"),
        }
        if matches!(
            case,
            "committed" | "write" | "prepared-write" | "upgrade" | "orphan"
        ) {
            assert!(
                fs::metadata(path(&client).with_extension("sqlite-wal"))
                    .unwrap()
                    .len()
                    > 0
            );
        }
    }
    let generation = moli_crypto::sha256_hex(client.identity().generation);
    let usage = service.owner_usage_bytes(OWNER).unwrap();
    let mut output = std::io::stdout().lock();
    writeln!(output, "{READY}{generation} {usage}").unwrap();
    output.flush().unwrap();
    // The parent kills us only after the exact SQL/catalog boundary above.
    // Keep every owner, active lease and connection alive while waiting.
    std::io::stdin().read_exact(&mut [0]).unwrap();
    drop(held_blob);
    drop(active);
    drop(client);
    drop(service);
    panic!("crash child must be killed, never resumed");
}

fn kill_at_boundary(root: &std::path::Path, case: &str) -> (String, u64) {
    let module = module_path!().split_once("::").unwrap().1;
    let test = format!("{module}::catalog_recovers_after_forced_process_exit");
    let mut child = ProcessCommand::new(std::env::current_exe().unwrap())
        .args(["--exact", &test, "--nocapture"])
        .env(ROOT_ENV, root)
        .env(CASE_ENV, case)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let output = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if (line.contains(PROGRESS) || line.contains(READY)) && sender.send(line).is_err() {
                break;
            }
        }
    });
    // Each stage can include durable filesystem work. Keep the same bounded
    // inactivity watchdog rather than charging process startup and every SQL
    // operation against one shared ten-second preparation budget. Only real
    // completed stages extend it; a stuck child still times out and is reaped.
    let mut stage = "process startup".to_owned();
    let ready = loop {
        match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(line) => {
                if let Some((_, ready)) = line.split_once(READY) {
                    break Ok(ready.to_owned());
                }
                if let Some((_, progress)) = line.split_once(PROGRESS) {
                    stage = progress.to_owned();
                }
            }
            Err(error) => break Err(format!("{case}: waiting after {stage}: {error}")),
        }
    };
    // Reap the child even when it failed before reaching the handshake.
    let killed = child.kill();
    let status = child.wait().unwrap();
    reader.join().unwrap();
    assert!(killed.is_ok(), "{case}: child exited before kill: {status}");
    assert!(!status.success(), "{case}: expected forced termination");
    let ready = ready.expect("bounded crash boundary");
    let (generation, usage) = ready.split_once(' ').unwrap();
    (generation.into(), usage.parse().unwrap())
}

#[test]
fn catalog_recovers_after_forced_process_exit() {
    if let Some(root) = std::env::var_os(ROOT_ENV) {
        crash_child(root.into(), &std::env::var(CASE_ENV).unwrap());
        return;
    }
    for case in [
        "committed",
        "orphan",
        "leased-reset",
        "write",
        "prepared-write",
        "upgrade",
        "unpublished",
        "allocated",
        "deleted",
        "renamed",
    ] {
        let directory = Directory::new();
        let root = directory.0.join("idb-lite");
        let (generation, usage) = kill_at_boundary(&root, case);
        let service = Service::on_disk(root.clone(), config()).unwrap();
        if matches!(
            case,
            "committed" | "write" | "prepared-write" | "upgrade" | "orphan"
        ) {
            assert_eq!(service.database_version(OWNER, NAME).unwrap(), Some(1));
            assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), usage);
            let client = resolve(&service, OWNER, NAME);
            assert_eq!(
                moli_crypto::sha256_hex(client.identity().generation),
                generation
            );
            let metadata = client.committed().unwrap();
            assert_eq!(
                metadata
                    .stores
                    .keys()
                    .map(|name| String::from_utf16(name.as_utf16())
                        .expect("fixture names are Unicode"))
                    .collect::<Vec<_>>(),
                ["a", "b"]
            );
            verify_record(&client);
            if case == "orphan" {
                lazy_blob_tests::assert_counts(&client, 0, 0, 0);
            }
            let lease = queue(&client, "a", TransactionMode::ReadWrite);
            start(&client, "a", TransactionMode::ReadWrite, &lease);
            let key = execute(
                &client,
                Command::Write {
                    transaction: TX,
                    store: store_by_name(&client, "a"),
                    key: None,
                    value: b"next".to_vec().into(),
                    indexes: vec![],
                    add_only: true,
                },
            )
            .unwrap();
            assert!(matches!(key, CommandResult::Key(key) if key == Key::from(2)));
            execute(&client, Command::Abort { transaction: TX }).unwrap();
        } else {
            assert!(service.databases(OWNER).unwrap().is_empty());
            assert_eq!(service.owner_usage_bytes(OWNER).unwrap(), 0);
            let client = resolve(&service, OWNER, NAME);
            assert_eq!(client.committed().unwrap().version, 0);
            let recovered = moli_crypto::sha256_hex(client.identity().generation);
            assert_ne!(recovered, generation);
            if case == "leased-reset" {
                lazy_blob_tests::assert_counts(&client, 0, 0, 0);
            }
            seed(&client);
            verify_record(&client);
        }
        assert_eq!(
            fs::read_dir(root.join("flat").join("trash"))
                .unwrap()
                .count(),
            0
        );
    }
}
