//! Measures one top-level namespace with many previously accessed origins.
//! Run on Linux with `cargo run -p moli-web-storage --example session_storage_probe
//! -- 128 path/on/disk` to place the temporary database on the filesystem being measured.
use std::{path::Path, time::Instant};

use anyhow::{Context, Result, ensure};
use moli_sqlite::Runtime;
use moli_web_storage::SqliteWebStorageNamespaces;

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
    const USAGE: &str = "session_storage_probe <area-count> [directory]";
    let area_count = args.next().context(USAGE)?;
    if matches!(area_count.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    let area_count: usize = area_count.parse().context("expected an area count")?;
    ensure!(
        area_count > 0,
        "an opener must have at least one storage area"
    );
    let directory = args.next().unwrap_or_else(|| ".".into());
    let dir = tempfile::tempdir_in(Path::new(&directory))?;
    let runtime = Runtime::new()?;
    let database =
        SqliteWebStorageNamespaces::new(dir.path().join("session.sqlite"), runtime.handle())?;
    let storage = database.create_store();

    let start = Instant::now();
    let value = "ச".repeat(8192);
    for area in 0..area_count {
        let origin = format!("https://storage-{area}.example");
        for key in 0..64 {
            assert!(storage.try_set_item(&origin, &format!("item-{key}"), &value)?);
        }
    }
    database.flush()?;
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
        "backend=sqlite areas={area_count} cold_kib={cold_kib} peak_kib={} populate_us={populate_us} clone_admission_us={clone_admission_us} first_use_us={first_use_us} write_bytes={}",
        linux_metric("/proc/self/status", "VmHWM:")?,
        linux_metric("/proc/self/io", "write_bytes:")?,
    );
    drop(clone);
    drop(storage);
    database.close()?;
    Ok(())
}
