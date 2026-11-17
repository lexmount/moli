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
fn bucket_operations_retry_failed_open_and_never_reopen_after_close() -> Result<()> {
    use moli_indexeddb::sqlite::service::Service;

    let root = Root::new("deferred");
    let runtime = moli_sqlite::Runtime::new()?;
    let manager = Arc::new(Mutex::new(IndexedDbManager::with_sqlite_service(
        Service::in_memory_for_test(Default::default())?,
    )));
    let store = || {
        new_partition_storage_bucket_store(
            &root.path(),
            &manager,
            StorageService::in_memory_for_test(),
            runtime.handle(),
            DatabaseLifetime::Persistent,
        )
    };
    let path = root.path().with_extension("sqlite");
    let cold = store();
    let pending = prepare_sql_bucket_maintenance(
        &cold,
        SqlBucketOperation::Keys {
            storage_key: "owner".into(),
        },
    )?;
    cold.close()?;
    assert!(pending.execute().result.is_err());
    assert!(!path.exists());

    let store = store();
    let owner =
        storage_bucket_quota_owner(&store, &StorageBucketLocator::default_bucket("owner")).unwrap();
    assert!(!path.exists());
    fs::create_dir_all(&path)?;
    assert!(store.runtime.wait(owner.clone().usage_snapshot())?.is_err());
    fs::remove_dir(&path)?;
    // A CacheStorage request must be able to retry the same failed open.
    let cache = CacheStorageClient::new(store.clone());
    let keys = || {
        let (send, receive) = std::sync::mpsc::channel();
        cache
            .dispatch(
                CacheStorageOperation::CacheNames(CacheStorageBucket::default_for("owner".into())),
                move |result| send.send(result).unwrap(),
            )
            .unwrap();
        receive
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
    };
    assert!(matches!(keys(), Ok(CacheStorageResult::CacheNames(names)) if names.is_empty()));
    assert_eq!(
        store.runtime.wait(owner.clone().usage_snapshot())??.total(),
        0
    );
    assert!(path.is_file());
    store.close()?;
    assert!(keys().is_err());
    assert!(store.runtime.wait(owner.clone().usage_snapshot())?.is_err());
    assert!(store.clear_origin("owner").is_err());
    Ok(())
}

#[test]
fn active_bucket_access_and_job_preparation_do_not_wait_for_sql() -> Result<()> {
    let store = new_test_storage_bucket_store(None);
    let identity = store.execute(|registry| registry.open_bucket("owner", "active"))?;
    let (entered, waiting) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    store.database.submit(
        None,
        move |_| {
            entered.send(()).unwrap();
            resume.recv()?;
            Ok(())
        },
        |result| result.unwrap(),
    )?;
    waiting.recv_timeout(std::time::Duration::from_secs(10))?;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let store = &store;
        scope.spawn(move || {
            let service = store.storage_service();
            assert!(service.bucket_identity_is_live(&identity));
            assert_eq!(service.bucket_expires_for_identity(&identity), Some(None));
            assert!(storage_bucket_quota_owner(store, &identity.locator()).is_some());
            prepare_sql_bucket_maintenance(store, SqlBucketOperation::Expire { identity }).unwrap();
            send.send(()).unwrap();
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(10));
        release.send(()).unwrap();
        result.expect("metadata reads and admission must not wait for the SQL queue");
    });
    Ok(())
}

#[test]
fn cache_sql_uses_the_database_fifo_without_a_coordination_token() -> Result<()> {
    use std::{sync::mpsc, time::Duration};
    let store = new_test_storage_bucket_store(None);
    let client = CacheStorageClient::new(store.clone());
    let service = store.storage_service();
    let bucket = CacheStorageBucket::default_for("owner".into());
    let (send, received) = mpsc::channel();
    let sql = store.lock();
    client.dispatch(
        CacheStorageOperation::Open(bucket.clone(), "assets".into()),
        move |r| {
            send.send(r).unwrap();
        },
    )?;
    let (list, names) = mpsc::channel();
    client.dispatch(CacheStorageOperation::CacheNames(bucket), move |r| {
        list.send(r).unwrap();
    })?;
    assert!(service.coordination.is_empty());
    assert!(matches!(
        received.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(sql);
    assert!(matches!(
        received.recv_timeout(Duration::from_secs(5))?,
        Ok(CacheStorageResult::Opened(_))
    ));
    assert!(matches!(
        names.recv_timeout(Duration::from_secs(5))?,
        Ok(CacheStorageResult::CacheNames(names)) if names == [StorageBucketCacheName::from("assets")]
    ));
    Ok(())
}

#[test]
fn bucket_revocation_orders_cache_access_before_physical_cleanup() -> Result<()> {
    use std::{sync::mpsc, time::Duration};
    let store = new_test_storage_bucket_store(None);
    let bucket = store.lock().open_bucket("owner", "old")?;
    let other = store.lock().open_bucket("owner", "other")?;
    let gate = store.service.reserve_quota_commit(&bucket.locator());
    let sql = store.database.borrow_for_test()?;
    let (deleted, result) = mpsc::channel();
    prepare_sql_bucket_maintenance(
        &store,
        SqlBucketOperation::Delete {
            storage_key: "owner".into(),
            name: "old".into(),
        },
    )?
    .dispatch(move |r| deleted.send(r.result).unwrap())?;
    let client = CacheStorageClient::new(store.clone());
    let names = |identity| -> Result<_> {
        let (send, receive) = mpsc::channel();
        client.dispatch(
            CacheStorageOperation::CacheNames(CacheStorageBucket::named(identity)),
            move |r| send.send(r).unwrap(),
        )?;
        Ok(receive)
    };
    let old = names(bucket.clone())?;
    let other = names(other)?;
    // With both quota and metadata paused this also fences earlier
    // cache turns. Only requests for the changing name should still wait.
    assert!(other.recv_timeout(Duration::from_secs(5))?.is_ok());
    assert!(store.service.bucket_identity_is_live(&bucket));
    assert!(matches!(old.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(sql);
    // The old handle is stale and unrelated work can finish while the
    // physical deletion is still waiting for quota.
    assert!(old.recv_timeout(Duration::from_secs(5))?.is_err());
    assert_eq!(store.lock().pending_deletions(), [bucket]);
    result
        .recv_timeout(Duration::from_secs(5))?
        .map_err(anyhow::Error::msg)?;
    drop(gate);
    store.wait_for_cleanup()?;
    assert!(store.lock().pending_deletions().is_empty());
    Ok(())
}

#[test]
fn cache_access_after_failed_revocation_keeps_the_original_identity() -> Result<()> {
    use std::{sync::mpsc, time::Duration};
    let store = new_test_storage_bucket_store(None);
    let mut registry = store.lock();
    let identity = registry.open_bucket("owner", "kept")?;
    registry.database.execute_batch_for_test(
        "CREATE TEMP TRIGGER fail_delete BEFORE UPDATE OF deleted ON buckets
         BEGIN SELECT RAISE(ABORT, 'revocation failed'); END",
    )?;
    let (deleted, result) = mpsc::channel();
    prepare_sql_bucket_maintenance(
        &store,
        SqlBucketOperation::Delete {
            storage_key: "owner".into(),
            name: "kept".into(),
        },
    )?
    .dispatch(move |r| deleted.send(r.result).unwrap())?;
    let (send, receive) = mpsc::channel();
    CacheStorageClient::new(store.clone()).dispatch(
        CacheStorageOperation::CacheNames(CacheStorageBucket::named(identity.clone())),
        move |r| send.send(r).unwrap(),
    )?;
    drop(registry);
    assert!(
        result
            .recv_timeout(Duration::from_secs(5))?
            .unwrap_err()
            .contains("revocation failed")
    );
    assert!(receive.recv_timeout(Duration::from_secs(5))?.is_ok());
    assert!(store.service.bucket_identity_is_live(&identity));
    assert!(store.lock().pending_deletions().is_empty());
    Ok(())
}

#[test]
fn failed_bucket_creation_rolls_back_identity() -> Result<()> {
    let root = Root::new("creation");
    let store = root.open();
    let mut registry = store.lock();
    registry.database.execute_batch_for_test(
        "CREATE TEMP TRIGGER fail_bucket_write BEFORE INSERT ON buckets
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
    assert!(i64::try_from(first.bucket_id().get()).is_ok());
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
    assert_eq!(
        reopened.lock().bucket_identity("owner", "new"),
        Some(first.clone())
    );
    assert_ne!(
        reopened.lock().open_bucket("owner", "next")?.bucket_id(),
        first.bucket_id()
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
    assert!(registry.storage_service.bucket_identity_is_live(&identity));
    assert_eq!(
        registry
            .storage_service
            .bucket_expires_for_identity(&identity),
        Some(None)
    );
    assert!(registry.pending_deletions().is_empty());

    registry
        .database
        .execute_batch_for_test("DROP TRIGGER fail_update")?;
    assert_eq!(
        registry.delete_bucket("owner", "kept")?,
        Some(identity.clone())
    );
    assert!(!registry.storage_service.bucket_identity_is_live(&identity));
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
    assert!(replacement.bucket_id() != identity.bucket_id());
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
            body_is_null: false,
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
        .cache
        .database
        .cache_named(identity.bucket_id(), "assets")?
        .unwrap();
    let read_identity = |registry: &StorageBucketRegistry| -> Result<_> {
        let entries = cache::select_entries(&registry.cache, cache_id, None, 1)?;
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
            .cache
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

#[test]
fn active_bucket_and_cache_advance_on_independent_fifos() -> Result<()> {
    use std::{sync::mpsc, time::Duration};
    let root = Root::new("separate-fifos");
    let store = root.open();
    let identity = store.execute(|catalog| catalog.open_bucket("site", "files"))?;
    let cache_path = root.path().with_extension("cache.sqlite");
    assert!(!cache_path.exists());
    let client = CacheStorageClient::new(store.clone());
    let names = || -> Result<_> {
        let (send, receive) = mpsc::channel();
        client.dispatch(
            CacheStorageOperation::CacheNames(CacheStorageBucket::named(identity.clone())),
            move |result| {
                let _ = send.send(result);
            },
        )?;
        Ok(receive.recv_timeout(Duration::from_secs(10))?)
    };
    fs::create_dir(&cache_path)?;
    assert!(names()?.is_err());
    store.execute(|catalog| catalog.open_bucket("site", "unaffected"))?;
    fs::remove_dir(&cache_path)?;
    let catalog = store.database.borrow_for_test()?;
    assert!(matches!(names()?, Ok(CacheStorageResult::CacheNames(names)) if names.is_empty()));
    drop(catalog);
    let cache = store.cache.borrow_for_test()?;
    let (send, receive) = mpsc::channel();
    store.submit_sql(
        |catalog| catalog.open_bucket("site", "other"),
        move |result| {
            let _ = send.send(result);
        },
    );
    receive.recv_timeout(Duration::from_secs(10))??;
    drop(cache);
    store.close()?;

    for (path, table) in [
        (root.path().with_extension("sqlite"), "buckets"),
        (cache_path, "cache_instances"),
    ] {
        let db = rusqlite::Connection::open(path)?;
        let actual: String = db.query_row("SELECT group_concat(name) FROM sqlite_schema WHERE name IN ('buckets','cache_instances')",[], |row| row.get(0))?;
        assert_eq!(actual, table);
    }
    Ok(())
}

#[test]
fn strict_default_policy_follows_the_bucket_without_pinning_active_records() -> Result<()> {
    use StorageBucketDurability::{Relaxed, Strict};
    let root = Root::new("default-policy");
    let store = root.open();
    let service = store.storage_service();
    let mut registry = store.lock();
    let name = IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME;
    let identity =
        registry.open_bucket_with_options("owner", name, None, Some(Strict), None, None)?;
    drop(identity);
    assert!(service.active_buckets.lock().is_empty());
    assert_eq!(service.implicit_bucket_durability("owner"), Strict);
    assert_eq!(service.implicit_bucket_durability("other"), Relaxed);
    let id = registry.open_bucket("owner", name)?;
    registry.set_bucket_expires_for_identity(&id, Some(1.0))?;
    assert_eq!(service.implicit_bucket_durability("owner"), Relaxed);
    registry.set_bucket_expires_for_identity(&id, None)?;
    assert_eq!(service.implicit_bucket_durability("owner"), Strict);
    registry.clear_origin("owner")?;
    assert_eq!(service.implicit_bucket_durability("owner"), Relaxed);
    Ok(())
}

#[test]
fn active_records_follow_live_handles_and_can_be_reauthorized_by_id() -> Result<()> {
    let root = Root::new("resident");
    let store = root.open();
    let service = store.storage_service();
    let mut registry = store.lock();
    let held = registry.open_bucket("owner", "held")?;
    let reopened = registry.open_bucket("owner", "held")?;
    let locator = held.locator();
    drop(held);
    for index in 0..64 {
        let other = registry.open_bucket("owner", &format!("other-{index}"))?;
        assert!(service.bucket_identity_is_live(&other));
    }
    assert_eq!(service.active_buckets.lock().len(), 1);
    assert!(service.bucket_identity_is_live(&reopened));
    let cache = CacheStorageBucket::named(reopened);
    assert!(service.opfs_bucket_is_active(&locator));
    drop(cache);
    assert!(service.active_buckets.lock().is_empty());
    let restored = service.retain_opfs_bucket(&locator).unwrap();
    // A wrapper alone cannot authorize an unknown locator. Once the first
    // read completes, the wrapper must outlive the operation's own lease.
    assert!(!service.opfs_bucket_is_active(&locator));
    drop(registry.activate_opfs_bucket(&locator)?.unwrap());
    assert!(service.opfs_bucket_is_active(&locator));
    let deleted = registry.delete_bucket("owner", "held")?.unwrap();
    assert!(registry.finish_bucket_deletion(&deleted)?);
    assert!(!service.opfs_bucket_is_active(&locator));
    let replacement = registry.open_bucket("owner", "held")?;
    drop(restored);
    assert!(service.bucket_identity_is_live(&replacement));
    assert_ne!(replacement.locator(), locator);
    Ok(())
}
