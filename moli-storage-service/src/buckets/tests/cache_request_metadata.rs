use super::super::StorageBucketCachedRequestMetadata;
use super::*;

const ORIGIN: &str = "https://cache-request-state.test";
const URL: &str = "https://cache-request-state.test/navigation";

fn request(reload: bool) -> StorageBucketCachedRequest {
    StorageBucketCachedRequest {
        method: "GET".to_owned(),
        headers: vec![("cookie".to_owned(), "session=original".to_owned())],
        metadata: StorageBucketCachedRequestMetadata {
            destination: "document".to_owned(),
            referrer: "https://other.test/source".to_owned(),
            referrer_policy: "strict-origin".to_owned(),
            mode: "navigate".to_owned(),
            credentials: "include".to_owned(),
            cache: "no-store".to_owned(),
            redirect: "manual".to_owned(),
            integrity: "sha256-YWJj".to_owned(),
            keepalive: true,
            priority: "high".to_owned(),
            duplex: "half".to_owned(),
            is_history_navigation: !reload,
            is_reload_navigation: reload,
        },
    }
}

fn response(body: &[u8]) -> StorageBucketCachedResponse {
    StorageBucketCachedResponse {
        head: moli_fetch_types::FetchResponseHead {
            body_is_null: false,

            metadata: moli_fetch_types::FetchResponseMetadata {
                cors_exposed_header_names: None,

                request_include_credentials: false,

                response_type: moli_fetch_types::FetchResponseType::Default,
                url_list: vec![(URL.to_owned()).parse().unwrap()],
                timing_allow_passed: true,
                redirected: false,
            },
            status: 200,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
        },
        body: body.to_vec(),
    }
}

#[test]
fn cache_request_metadata_survives_profile_reopen_with_independent_contents() -> Result<()> {
    let temp = TempStorePath::new("cache-request-metadata");
    let root = temp.cache_root();
    let requests = [request(false), request(true)];
    {
        let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
        let mut store = store.lock();
        let identity = store.open_bucket(ORIGIN, "bucket")?;
        assert!(store.open_cache_for_identity(&identity, "cache")?);
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(
                store.seed_cache_entry_with_request_for_test(
                    &identity,
                    "cache",
                    &format!("{URL}?index={index}"),
                    request.clone(),
                    response(&[index as u8]),
                    request.metadata.estimated_size_bytes() + 1,
                    0,
                )?,
                StorageBucketCachePutOutcome::Stored
            );
        }
    }
    let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let mut store = store.lock();
    let identity = store.open_bucket(ORIGIN, "bucket")?;
    let id = store
        .cache
        .database
        .cache_named(identity.bucket_id(), "cache")?
        .unwrap();
    let entries = store.read_batch_entries(id, None).unwrap();
    assert_eq!(entries.len(), 2);
    for (index, entry) in entries.iter().enumerate() {
        assert_eq!(entry.request_url, format!("{URL}?index={index}"));
        assert_eq!(entry.request, requests[index]);
        assert_eq!(entry.response.body, [index as u8]);
    }
    let mut local = entries[0].request.clone();
    local.metadata.mode = "cors".to_owned();
    local.headers.clear();
    assert_eq!(
        store.read_batch_entries(id, None).unwrap()[0].request,
        requests[0]
    );
    Ok(())
}

#[test]
fn legacy_cache_request_metadata_defaults_without_losing_headers_or_body() -> Result<()> {
    let temp = TempStorePath::new("cache-legacy-request");
    let root = temp.cache_root();
    let id = StorageBucketId::new(1).unwrap();
    let path = super::super::storage_bucket_cache_file_path(&root, ORIGIN, id, "cache");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&temp.path,
        br#"{"version":5,"nextBucketId":2,"cachePathsUseBucketIds":true,"origins":{"https://cache-request-state.test":{"bucket":{"bucketId":1}}}}"#)?;
    fs::write(
        path,
        serde_json::to_vec(&serde_json::json!({
            "version": 2, "entries": [{"requestUrl": URL,
            "requestHeaders": [["cookie", "session=original"]], "usageBytes": 7,
            "status": 200, "statusText": "OK", "headers": [], "bodyBase64": "bGVnYWN5"}]
        }))?,
    )?;
    let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let store = store.lock();
    let identity = store.bucket_identity(ORIGIN, "bucket").unwrap();
    let id = store
        .cache
        .database
        .cache_named(identity.bucket_id(), "cache")?
        .unwrap();
    let entries = store.read_batch_entries(id, None).unwrap();
    let expected = StorageBucketCachedRequest {
        metadata: StorageBucketCachedRequestMetadata::default(),
        ..request(true)
    };
    assert_eq!(entries[0].request, expected);
    assert_eq!(entries[0].response.body, b"legacy");
    Ok(())
}

#[test]
fn cache_request_metadata_and_response_recover_as_one_atomic_entry() -> Result<()> {
    let temp = TempStorePath::new("cache-request-metadata-rollback");
    {
        let store = new_shared_sqlite_storage_bucket_store(&temp.path)?;
        let mut store = store.lock();
        let identity = store.open_bucket(ORIGIN, "bucket")?;
        store.seed_cache_entry_with_request_for_test(
            &identity,
            "cache",
            URL,
            request(false),
            response(b"old"),
            3,
            0,
        )?;
        store.cache.database.execute_cache_fault_sql(
            "CREATE TEMP TRIGGER fail_request_publish BEFORE INSERT ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'injected cache publication failure'); END;",
        )?;
        assert!(
            store
                .seed_cache_entry_with_request_for_test(
                    &identity,
                    "cache",
                    URL,
                    request(true),
                    response(b"new"),
                    4,
                    0
                )
                .is_err()
        );
    }
    let store = new_shared_sqlite_storage_bucket_store(&temp.path)?;
    let store = store.lock();
    let identity = store.bucket_identity(ORIGIN, "bucket").unwrap();
    let id = store
        .cache
        .database
        .cache_named(identity.bucket_id(), "cache")?
        .unwrap();
    let entries = store.read_batch_entries(id, None).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].request, request(false));
    assert_eq!(entries[0].response.body, b"old");
    assert_eq!(store.cache_usage_for_identity(&identity), Some(3));
    Ok(())
}

#[test]
fn cache_null_body_is_distinct_from_an_empty_body_after_profile_reopen() -> Result<()> {
    let temp = TempStorePath::new("cache-null-body");
    let root = temp.cache_root();
    {
        let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
        let mut store = store.lock();
        let identity = store.open_bucket(ORIGIN, "bucket")?;
        store.open_cache_for_identity(&identity, "cache")?;
        for body_is_null in [false, true] {
            let mut response = response(b"");
            response.head.body_is_null = body_is_null;
            store.put_cache_entry_with_request_for_identity(
                &identity,
                "cache",
                &format!("{URL}?null={body_is_null}"),
                request(false),
                response,
                0,
                0,
            )?;
        }
    }
    let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let mut store = store.lock();
    let identity = store.open_bucket(ORIGIN, "bucket")?;
    let entries = store
        .cache_entries_for_identity(&identity, "cache")
        .unwrap();
    assert_eq!(entries.len(), 2);
    for (index, entry) in entries.iter().enumerate() {
        assert!(entry.response.body.is_empty());
        assert_eq!(entry.response.head.body_is_null, index == 1);
        assert_eq!(entry.response.clone().head.body_is_null, index == 1);
    }
    Ok(())
}
