//! Acquire and maintain the PartitionAlloc thread cache in a desktop executable.

use std::time::Duration;

use anyhow::Result;
pub use v8::partition_alloc::Allocator;
use v8::partition_alloc::{EnableError, ThreadCache, enable_thread_cache};

pub struct Maintenance(ThreadCache);

impl Maintenance {
    /// Run once on the application's existing runtime until it shuts down.
    pub async fn run(self) {
        let mut cache = self.0;
        // Chromium's kFirstPAPurgeOrReclaimDelay.
        let mut delay = cache.next_purge_delay().max(Duration::from_secs(60));
        loop {
            tokio::time::sleep(delay).await;
            cache.run_periodic_purge();
            delay = cache.next_purge_delay().max(Duration::from_secs(1));
        }
    }
}

/// Acquire the purge schedule for a standalone executable.
///
/// # Safety
///
/// Call once on the startup thread before any worker, V8 platform or other
/// allocator configurator. The process must own its linked PA instance.
pub unsafe fn acquire_at_startup() -> Result<Option<Maintenance>> {
    use std::ffi::OsStr;

    let policy = std::env::var_os("MOLI_PA_THREAD_CACHE");
    if policy.as_deref() == Some(OsStr::new("0")) {
        return Ok(None);
    }
    // SAFETY: the executable guarantees single-threaded ownership at startup.
    match unsafe { enable_thread_cache() } {
        Ok(cache) => Ok(Some(Maintenance(cache))),
        Err(EnableError::Unavailable) if policy.as_deref() != Some(OsStr::new("1")) => Ok(None),
        Err(why) => anyhow::bail!("Cannot acquire the PA thread cache ({why:?})"),
    }
}
