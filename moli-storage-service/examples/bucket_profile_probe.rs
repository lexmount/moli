//! Samples a cold profile open and a single bucket metadata insert on Linux.
//! Import a fixture with `cargo run -p moli-storage-service --features test-support
//! --example bucket_profile_probe -- <legacy-path> --open-only`.
//! Run the probe again in a fresh process against the imported SQLite path.

use std::{env, fs, path::PathBuf, time::Instant};

use anyhow::{Context, Result};
use moli_storage_service::{StorageService, new_test_sqlite_storage_bucket_store};

fn proc_value(path: &str, key: &str) -> Result<u64> {
    let contents = fs::read_to_string(path)?;
    contents
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|value| value.split_ascii_whitespace().next())
        .context("missing process counter")?
        .parse()
        .context("invalid process counter")
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let path = PathBuf::from(args.next().context("pass the bucket database path")?);
    let open_only = args.next().is_some_and(|arg| arg == "--open-only");
    let initial_rss = proc_value("/proc/self/status", "VmRSS:")?;
    let started = Instant::now();
    let store = new_test_sqlite_storage_bucket_store(
        path,
        None,
        None,
        StorageService::in_memory_for_test(),
    )?;
    let open_time = started.elapsed();
    let rss = proc_value("/proc/self/status", "VmRSS:")?;
    let peak = proc_value("/proc/self/status", "VmHWM:")?;
    if open_only {
        println!(
            "open_us={} rss_kib={} initial_rss_kib={} peak_kib={}",
            open_time.as_micros(),
            rss,
            initial_rss,
            peak,
        );
        return Ok(());
    }

    let written_before = proc_value("/proc/self/io", "wchar:")?;
    let started = Instant::now();
    let identity = store.lock().open_bucket("probe-key", "updated")?;
    let update_time = started.elapsed();
    let bytes_written = proc_value("/proc/self/io", "wchar:")?.saturating_sub(written_before);
    anyhow::ensure!(identity.storage_key() == "probe-key");
    println!(
        "open_us={} rss_kib={} initial_rss_kib={} peak_kib={} update_us={} update_write_bytes={}",
        open_time.as_micros(),
        rss,
        initial_rss,
        peak,
        update_time.as_micros(),
        bytes_written,
    );
    Ok(())
}
