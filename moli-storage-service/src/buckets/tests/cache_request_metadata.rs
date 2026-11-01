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
            metadata: moli_fetch_types::FetchResponseMetadata {
                request_include_credentials: false,
                response_type: moli_fetch_types::FetchResponseType::Default,
                url_list: vec![(URL.to_owned()).parse().unwrap()],
                timing_allow_passed: true,
                redirected: false,
                cors_exposed_header_names: None,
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
    let requests = [request(false), request(true)];
    {
        let store = temp.open()?;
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
    let store = temp.open()?;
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
fn cache_request_metadata_and_response_recover_as_one_atomic_entry() -> Result<()> {
    let temp = TempStorePath::new("cache-request-metadata-rollback");
    {
        let store = temp.open()?;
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
    let store = temp.open()?;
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
