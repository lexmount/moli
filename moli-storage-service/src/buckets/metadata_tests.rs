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
        new_shared_sqlite_storage_bucket_store_with_cache_root(self.path(), self.0.join("cache"))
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
    assert!(registry.active.is_empty());

    registry
        .database
        .execute_batch_for_test("DROP TRIGGER fail_bucket_write")?;
    let first = registry.open_bucket("owner", "new")?;
    assert_eq!(first.bucket_id().get(), 1);
    drop(registry);
    drop(store);
    let reopened = root.open();
    assert!(
        reopened.lock().active.is_empty(),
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
fn metadata_updates_preserve_cache_payloads_and_handle_identity() {
    let root = Root::new("cache");
    let store = root.open();
    let identity = store.lock().open_bucket("owner", "kept").unwrap();
    let cache_name = StorageBucketCacheName::from("assets");
    let cache_id = store
        .lock()
        .open_cache_handle_for_identity(&identity, &cache_name)
        .unwrap()
        .unwrap();
    let mut registry = store.lock();
    let metadata = registry.metadata_for_identity_mut(&identity).unwrap();
    metadata
        .cache_storage
        .get_mut(&cache_name)
        .unwrap()
        .push(StorageBucketCacheEntry {
            request_url: "https://a.test/resource".into(),
            usage_bytes: 1_048_576,
            request: StorageBucketCachedRequest::default(),
            response: StorageBucketCachedResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,
                    metadata: moli_fetch_types::FetchResponseMetadata {
                        request_include_credentials: false,
                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: vec![
                            "https://a.test/resource"
                                .parse()
                                .expect("valid response URL"),
                        ],
                        redirected: false,
                        cors_exposed_header_names: None,
                    },
                    status: 200,
                    status_text: "OK".into(),
                    headers: vec![],
                },
                body: vec![17; 1_048_576],
            },
            insertion_order: 0,
        });
    let pointer = metadata.cache_storage[&cache_name][0]
        .response
        .body
        .as_ptr();
    registry
        .set_bucket_expires_for_identity(&identity, Some(123.0))
        .unwrap();
    let metadata = registry.metadata_for_identity(&identity).unwrap();
    assert_eq!(metadata.cache_instance_ids[&cache_name], cache_id);
    assert_eq!(
        metadata.cache_storage[&cache_name][0]
            .response
            .body
            .as_ptr(),
        pointer
    );
    assert_eq!(
        registry.cache_usage_for_identity(&identity),
        Some(1_048_576)
    );
}
