use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "moli-bucket-publication-{name}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        )))
    }

    fn path(&self) -> PathBuf {
        self.0.join("buckets.json")
    }

    fn open(&self) -> SharedStorageBucketStore {
        new_test_sqlite_storage_bucket_store(
            self.path(),
            Some(&self.0.join("cache")),
            None,
            StorageService::in_memory_for_test(),
        )
        .unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn failed_bucket_creation_rolls_back_identity_and_allocator() -> Result<()> {
    let root = Root::new("creation");
    let store = root.open();
    let mut registry = store.lock();
    registry.database.execute_batch_for_test(
        "CREATE TEMP TRIGGER fail_bucket_write BEFORE UPDATE OF next_id ON registry
         BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END",
    )?;
    assert!(registry.open_bucket("owner", "new").is_err());
    assert!(registry.bucket_id("owner", "new").is_none());
    assert!(registry.keys("owner").is_empty());
    assert!(registry.storage_service.active_buckets.lock().is_empty());

    registry
        .database
        .execute_batch_for_test("DROP TRIGGER fail_bucket_write")?;
    let first = registry.open_bucket("owner", "new")?;
    assert_eq!(first.bucket_id().get(), 1);
    drop(registry);
    drop(store);
    let reopened = root.open();
    assert!(
        reopened
            .lock()
            .storage_service
            .active_buckets
            .lock()
            .is_empty(),
        "cold metadata must stay in SQLite"
    );
    assert_eq!(reopened.lock().bucket_identity("owner", "new"), Some(first));
    assert_eq!(
        reopened
            .lock()
            .open_bucket("owner", "next")?
            .bucket_id()
            .get(),
        2
    );
    Ok(())
}

#[test]
fn failed_updates_and_cleanup_keep_the_committed_bucket_state() -> Result<()> {
    let root = Root::new("delete");
    let store = root.open();
    let mut registry = store.lock();
    let identity = registry.open_bucket("owner", "kept")?;
    registry.database.execute_batch_for_test(
        "CREATE TEMP TRIGGER fail_update BEFORE UPDATE ON buckets
         BEGIN SELECT RAISE(ABORT, 'injected update failure'); END",
    )?;
    assert!(registry.delete_bucket("owner", "kept").is_err());
    assert!(
        registry
            .set_bucket_expires_for_identity(&identity, Some(1.0))
            .is_err()
    );
    assert!(registry.bucket_identity_is_live(&identity));
    assert_eq!(registry.bucket_expires_for_identity(&identity), Some(None));
    assert!(registry.pending_deletions().is_empty());

    registry
        .database
        .execute_batch_for_test("DROP TRIGGER fail_update")?;
    assert_eq!(
        registry.delete_bucket("owner", "kept")?,
        Some(identity.clone())
    );
    assert!(!registry.bucket_identity_is_live(&identity));
    registry.database.execute_batch_for_test(
        "CREATE TEMP TRIGGER fail_cleanup BEFORE DELETE ON buckets
         BEGIN SELECT RAISE(ABORT, 'injected cleanup failure'); END",
    )?;
    assert!(registry.finish_bucket_deletion(&identity).is_err());
    assert_eq!(
        registry.pending_deletions(),
        std::slice::from_ref(&identity)
    );
    drop(registry);
    drop(store);

    let reopened = root.open();
    let mut registry = reopened.lock();
    assert_eq!(
        registry.pending_deletions(),
        std::slice::from_ref(&identity)
    );
    assert!(registry.finish_bucket_deletion(&identity)?);
    let replacement = registry.open_bucket("owner", "kept")?;
    assert!(replacement.bucket_id() > identity.bucket_id());
    assert!(!registry.finish_bucket_deletion(&identity)?);
    Ok(())
}

#[test]
fn metadata_updates_preserve_cache_payloads_and_handle_identity() -> Result<()> {
    let root = Root::new("cache");
    let store = root.open();
    let mut registry = store.lock();
    let identity = registry.open_bucket("owner", "kept")?;
    let request_url = "https://a.test/resource";
    let response = StorageBucketCachedResponse {
        head: moli_fetch_types::FetchResponseHead {
            metadata: moli_fetch_types::FetchResponseMetadata::default(),
            status: 200,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
        },
        body: vec![17; 1_048_576],
    };
    registry.seed_cache_entry_for_test(
        &identity,
        "assets",
        request_url,
        response.clone(),
        1_048_576,
        0,
    )?;
    let cache_id = registry
        .database
        .cache_named(identity.bucket_id(), "assets")?
        .unwrap();
    let read_identity = |registry: &StorageBucketRegistry| -> Result<_> {
        let entries = cache::select_entries(registry, cache_id, None, 1)?;
        Ok(entries.first().map(|entry| entry.body))
    };
    let body_before = read_identity(&registry)?;
    assert!(body_before.is_some());
    registry.set_bucket_expires_for_identity(
        &identity,
        Some(storage_bucket_current_unix_ms() + 60_000.0),
    )?;
    assert_eq!(
        registry
            .database
            .cache_named(identity.bucket_id(), "assets")?,
        Some(cache_id)
    );
    assert_eq!(read_identity(&registry)?, body_before);
    assert_eq!(
        registry.match_cache_entry_for_identity(&identity, "assets", request_url),
        Some(Some(response))
    );
    assert_eq!(
        registry.cache_usage_for_identity(&identity),
        Some(1_048_576)
    );
    Ok(())
}
