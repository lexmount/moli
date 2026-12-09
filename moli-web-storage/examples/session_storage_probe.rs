//! Measures one top-level namespace with many previously accessed origins.
//! Run on Linux with `cargo run -p moli-web-storage --example session_storage_probe
//! -- sqlite 128 path/on/disk`. Both modes use SQLite. `memory` opens an in-memory
//! database, and `sqlite` opens a temporary database on disk.
use std::{path::Path, time::Instant};

use anyhow::{Context, Result, ensure};
use moli_sqlite::Runtime;
use moli_web_storage::{SqliteWebStorageNamespaces, WebStorageStore};

fn linux_metric(file: &str, name: &str) -> Result<u64> {
    let report = std::fs::read_to_string(file)?;
    Ok(report
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|value| value.split_ascii_whitespace().next())
        .context("missing process metric")?
        .parse()?)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    const USAGE: &str = "session_storage_probe <memory|sqlite> <area-count> [directory]
\
        memory  SQLite in-memory database
\
        sqlite  temporary SQLite database on disk";
    let backend = args.next().context(USAGE)?;
    if matches!(backend.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    ensure!(matches!(backend.as_str(), "memory" | "sqlite"), "{USAGE}");
    let area_count: usize = args.next().context("expected an area count")?.parse()?;
    ensure!(
        area_count > 0,
        "an opener must have at least one storage area"
    );
    let directory = args.next().unwrap_or_else(|| ".".into());
    let dir = tempfile::tempdir_in(Path::new(&directory))?;
    let runtime = Runtime::new()?;
    let database = (backend == "sqlite")
        .then(|| {
            SqliteWebStorageNamespaces::new(dir.path().join("session.sqlite"), runtime.handle())
        })
        .transpose()?;
    let storage = database.as_ref().map_or_else(
        WebStorageStore::in_memory,
        SqliteWebStorageNamespaces::create_store,
    );

    let start = Instant::now();
    let value = "ச".repeat(8192);
    for area in 0..area_count {
        let origin = format!("https://storage-{area}.example");
        for key in 0..64 {
            assert!(storage.try_set_item(&origin, &format!("item-{key}"), &value)?);
        }
    }
    if let Some(database) = &database {
        database.flush()?;
    } else {
        // Reading a snapshot waits for the admitted writes to reach SQLite.
        storage
            .snapshot_session_namespace(None)
            .preload_area("https://storage-0.example")?;
    }
    let populate_us = start.elapsed().as_micros();
    let cold_kib = linux_metric("/proc/self/status", "VmRSS:")?;
    let origin = "https://storage-0.example";
    let start = Instant::now();
    let clone = storage.snapshot_session_namespace(None);
    let clone_admission_us = start.elapsed().as_micros();
    assert!(clone.try_set_item(origin, "item-0", "clone")?);
    assert_eq!(storage.get_item(origin, "item-0").as_deref(), Some(&*value));
    assert_eq!(clone.get_item(origin, "item-0").as_deref(), Some("clone"));
    let first_use_us = start.elapsed().as_micros();

    println!(
        "backend={backend} areas={area_count} cold_kib={cold_kib} peak_kib={} populate_us={populate_us} clone_admission_us={clone_admission_us} first_use_us={first_use_us} write_bytes={}",
        linux_metric("/proc/self/status", "VmHWM:")?,
        linux_metric("/proc/self/io", "write_bytes:")?,
    );
    drop(clone);
    drop(storage);
    if let Some(database) = database {
        database.close()?;
    }
    Ok(())
}
