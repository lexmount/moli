use super::super::{
    StorageBucketCacheId, StorageBucketCacheMatch, StorageBucketCachePut, cache::select_entries,
};
use super::*;

impl StorageBucketRegistry {
    fn open_cache_handle_for_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        name: &str,
    ) -> Result<Option<StorageBucketCacheId>> {
        self.cache
            .database
            .cache_open(identity.bucket_id(), name)
            .map(Some)
    }

    fn put_cache_batch_for_handle_and_identity(
        &mut self,
        identity: &StorageBucketIdentity,
        _name: &str,
        id: StorageBucketCacheId,
        entries: Vec<StorageBucketCachePut>,
        non_cache_usage: u64,
    ) -> Result<StorageBucketCachePutOutcome> {
        let record = self.check_cache_bucket(identity)?;
        let quota = record
            .quota
            .unwrap_or(super::super::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES);
        self.cache
            .put_cache_batch(identity.bucket_id(), id, quota, non_cache_usage, entries)
    }

    pub(super) fn read_batch_entries(
        &self,
        cache: StorageBucketCacheId,
        query: Option<&StorageBucketCacheQuery>,
    ) -> Option<Vec<StorageBucketCacheMatch>> {
        select_entries(&self.cache, cache, query, usize::MAX)
            .ok()?
            .into_iter()
            .map(|entry| {
                let body = self
                    .cache
                    .database
                    .read_cache_body(entry.body, 0..entry.body_length)
                    .ok()?;
                Some(StorageBucketCacheMatch {
                    request_url: entry.request_url,
                    request: entry.request,
                    response: entry.head.with_body(body),
                })
            })
            .collect()
    }

    fn cache_entries_for_handle_and_identity(
        &self,
        _identity: &StorageBucketIdentity,
        _name: &str,
        cache: StorageBucketCacheId,
    ) -> Option<Vec<StorageBucketCacheMatch>> {
        self.read_batch_entries(cache, None)
    }

    fn match_cache_entries_for_handle_and_identity(
        &self,
        _identity: &StorageBucketIdentity,
        _name: &str,
        cache: StorageBucketCacheId,
        query: &StorageBucketCacheQuery,
    ) -> Option<Vec<StorageBucketCacheMatch>> {
        self.read_batch_entries(cache, Some(query))
    }

    fn delete_cache_entries_for_handle_and_identity(
        &mut self,
        _identity: &StorageBucketIdentity,
        _name: &str,
        cache: StorageBucketCacheId,
        query: &StorageBucketCacheQuery,
    ) -> Result<Option<bool>> {
        let entries = select_entries(&self.cache, cache, Some(query), usize::MAX)?;
        let retired = self
            .cache
            .database
            .delete_cache_entries(entries.into_iter().map(|entry| entry.id))?;
        let deleted = !retired.is_empty();
        self.cache.reclaim_cache_bodies_after_commit(retired);
        Ok(Some(deleted))
    }
}

fn operation(
    url: &str,
    shape: &str,
    vary: Option<&str>,
    body: &str,
    usage_bytes: u64,
) -> StorageBucketCachePut {
    StorageBucketCachePut {
        request_url: url.to_owned(),
        request: StorageBucketCachedRequest {
            method: "GET".to_owned(),
            headers: vec![
                ("x-shape".to_owned(), shape.to_owned()),
                ("x-size".to_owned(), "big".to_owned()),
            ],
            ..StorageBucketCachedRequest::default()
        },
        response: StorageBucketCachedResponse {
            head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    url_list: vec![(url.to_owned()).parse().unwrap()],
                    timing_allow_passed: true,
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vary
                    .map(|value| vec![("vary".to_owned(), value.as_bytes().to_vec())])
                    .unwrap_or_default(),
            },
            body: body.as_bytes().to_vec(),
        },
        usage_bytes,
    }
}

#[test]
fn cache_batch_preserves_vary_variants_replacement_order_and_selective_delete() -> Result<()> {
    let mut store = StorageBucketRegistry::default();
    let identity = store.open_bucket("https://batch.test", "bucket")?;
    let id = store
        .open_cache_handle_for_identity(&identity, "cache")?
        .unwrap();
    assert_eq!(
        store.put_cache_batch_for_handle_and_identity(
            &identity,
            "cache",
            id,
            vec![
                operation(
                    "https://batch.test/item#circle",
                    "circle",
                    Some("x-shape"),
                    "circle",
                    20
                ),
                operation(
                    "https://batch.test/item#square",
                    "square",
                    Some("x-shape"),
                    "square",
                    30
                ),
            ],
            0
        )?,
        StorageBucketCachePutOutcome::Stored
    );
    let query = |shape: &str| StorageBucketCacheQuery {
        request_url: "https://batch.test/item#query".to_owned(),
        method: "GET".to_owned(),
        headers: vec![("x-shape".to_owned(), shape.to_owned())],
        ignore_search: false,
        ignore_method: false,
        ignore_vary: false,
    };
    for shape in ["circle", "square"] {
        let matches = store
            .match_cache_entries_for_handle_and_identity(&identity, "cache", id, &query(shape))
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].response.body, shape.as_bytes());
    }
    let replacement = operation(
        "https://batch.test/item#new",
        "circle",
        Some("x-shape"),
        "updated",
        10,
    );
    assert_eq!(
        store.seed_cache_entry_with_request_for_test(
            &identity,
            "cache",
            &replacement.request_url,
            replacement.request,
            replacement.response,
            replacement.usage_bytes,
            0
        )?,
        StorageBucketCachePutOutcome::Stored
    );
    let entries = store
        .cache_entries_for_handle_and_identity(&identity, "cache", id)
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.response.body.clone())
            .collect::<Vec<_>>(),
        vec![b"square".to_vec(), b"updated".to_vec()]
    );
    assert_eq!(store.cache_usage_for_identity(&identity), Some(40));
    assert_eq!(
        store.delete_cache_entries_for_handle_and_identity(
            &identity,
            "cache",
            id,
            &query("circle")
        )?,
        Some(true)
    );
    assert_eq!(
        store
            .cache_entries_for_handle_and_identity(&identity, "cache", id)
            .unwrap()[0]
            .response
            .body,
        b"square"
    );
    assert_eq!(store.cache_usage_for_identity(&identity), Some(30));
    Ok(())
}

#[test]
fn cache_batch_distinguishes_absent_and_empty_vary_request_headers() -> Result<()> {
    let mut store = StorageBucketRegistry::default();
    let identity = store.open_bucket("https://batch.test", "bucket")?;
    let id = store
        .open_cache_handle_for_identity(&identity, "cache")?
        .unwrap();
    let url = "https://batch.test/item";
    let mut absent = operation(url, "", Some("x-shape"), "absent", 10);
    absent.request.headers.clear();
    let mut empty = operation(url, "", Some("x-shape"), "empty", 20);
    empty.request.headers = vec![("X-Shape".to_owned(), String::new())];
    assert_eq!(
        store.put_cache_batch_for_handle_and_identity(
            &identity,
            "cache",
            id,
            vec![absent, empty],
            0
        )?,
        StorageBucketCachePutOutcome::Stored
    );
    for (headers, body) in [
        (Vec::new(), b"absent".as_slice()),
        (
            vec![("x-shape".to_owned(), String::new())],
            b"empty".as_slice(),
        ),
    ] {
        let query = StorageBucketCacheQuery {
            request_url: url.to_owned(),
            method: "GET".to_owned(),
            headers,
            ignore_search: false,
            ignore_method: false,
            ignore_vary: false,
        };
        let matches = store
            .match_cache_entries_for_handle_and_identity(&identity, "cache", id, &query)
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].response.body, body);
    }
    assert_eq!(store.cache_usage_for_identity(&identity), Some(30));
    Ok(())
}

#[test]
fn cache_batch_rejects_asymmetric_duplicates_without_touching_existing_entries() -> Result<()> {
    let mut store = StorageBucketRegistry::default();
    let identity = store.open_bucket("https://batch.test", "bucket")?;
    let id = store
        .open_cache_handle_for_identity(&identity, "cache")?
        .unwrap();
    store.put_cache_batch_for_handle_and_identity(
        &identity,
        "cache",
        id,
        vec![operation("https://batch.test/item", "old", None, "old", 7)],
        0,
    )?;
    let before = store.cache_entries_for_handle_and_identity(&identity, "cache", id);
    let asymmetric = vec![
        operation(
            "https://batch.test/item",
            "circle",
            Some("x-shape"),
            "a",
            10,
        ),
        operation("https://batch.test/item", "square", Some("x-size"), "b", 10),
    ];
    for reverse in [false, true] {
        let mut operations = asymmetric.clone();
        if reverse {
            operations.reverse();
        }
        assert_eq!(
            store.put_cache_batch_for_handle_and_identity(&identity, "cache", id, operations, 0)?,
            StorageBucketCachePutOutcome::Duplicate
        );
        assert_eq!(
            store.cache_entries_for_handle_and_identity(&identity, "cache", id),
            before
        );
        assert_eq!(store.cache_usage_for_identity(&identity), Some(7));
    }
    Ok(())
}

#[test]
fn cache_batch_checks_combined_quota_and_rolls_back_replacements() -> Result<()> {
    let mut store = StorageBucketRegistry::default();
    let identity = store.open_bucket_with_options(
        "https://batch.test",
        "bucket",
        None,
        None,
        Some(100),
        None,
    )?;
    let id = store
        .open_cache_handle_for_identity(&identity, "cache")?
        .unwrap();
    store.put_cache_batch_for_handle_and_identity(
        &identity,
        "cache",
        id,
        vec![operation("https://batch.test/item", "old", None, "old", 40)],
        50,
    )?;
    let before = store.cache_entries_for_handle_and_identity(&identity, "cache", id);
    assert_eq!(
        store.put_cache_batch_for_handle_and_identity(
            &identity,
            "cache",
            id,
            vec![
                operation("https://batch.test/item", "new", None, "new", 30),
                operation("https://batch.test/another", "new", None, "new", 30),
            ],
            50
        )?,
        StorageBucketCachePutOutcome::QuotaExceeded {
            quota: 100,
            requested: 110
        }
    );
    assert_eq!(
        store.cache_entries_for_handle_and_identity(&identity, "cache", id),
        before
    );
    assert_eq!(store.cache_usage_for_identity(&identity), Some(40));
    assert_eq!(
        store.put_cache_batch_for_handle_and_identity(
            &identity,
            "cache",
            id,
            vec![
                operation("https://batch.test/item", "new", None, "new", 20),
                operation("https://batch.test/another", "new", None, "new", 30),
            ],
            50
        )?,
        StorageBucketCachePutOutcome::Stored
    );
    assert_eq!(store.cache_usage_for_identity(&identity), Some(50));
    Ok(())
}

#[test]
fn cache_batch_reopens_same_url_variants() -> Result<()> {
    let temp = TempStorePath::new("cache-batch-persistence");
    let root = temp.cache_root();
    let expected = {
        let shared = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
        let mut store = shared.lock();
        let identity = store.open_bucket("https://batch.test", "bucket")?;
        let id = store
            .open_cache_handle_for_identity(&identity, "cache")?
            .unwrap();
        store.put_cache_batch_for_handle_and_identity(
            &identity,
            "cache",
            id,
            vec![
                operation(
                    "https://batch.test/item",
                    "circle",
                    Some("x-shape"),
                    "a\0b",
                    20,
                ),
                operation(
                    "https://batch.test/item",
                    "square",
                    Some("x-shape"),
                    "square",
                    30,
                ),
            ],
            0,
        )?;
        store
            .cache_entries_for_handle_and_identity(&identity, "cache", id)
            .unwrap()
    };
    let shared = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let mut store = shared.lock();
    let identity = store.open_bucket("https://batch.test", "bucket")?;
    let id = store
        .cache
        .database
        .cache_named(identity.bucket_id(), "cache")?
        .unwrap();
    assert_eq!(store.read_batch_entries(id, None), Some(expected));
    assert_eq!(store.cache_usage_for_identity(&identity), Some(50));
    Ok(())
}

#[test]
fn cache_import_retains_ordered_legacy_variants() -> Result<()> {
    let temp = TempStorePath::new("cache-import-variants");
    let root = temp.cache_root();
    let id = StorageBucketId::new(1).unwrap();
    let path =
        super::super::storage_bucket_cache_file_path(&root, "https://batch.test", id, "cache");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&temp.path,
        br#"{"version":5,"nextBucketId":2,"cachePathsUseBucketIds":true,"origins":{"https://batch.test":{"bucket":{"bucketId":1}}}}"#)?;
    fs::write(path, br#"{"version":2,"entries":[
        {"requestUrl":"https://batch.test/item","requestHeaders":[["x-shape","circle"]],"usageBytes":20,"status":200,"statusText":"OK","headers":[["vary","x-shape"]],"bodyBase64":"Y2lyY2xl"},
        {"requestUrl":"https://batch.test/item","requestHeaders":[["x-shape","square"]],"usageBytes":30,"status":200,"statusText":"OK","headers":[["vary","x-shape"]],"bodyBase64":"c3F1YXJl"}
    ]}"#)?;
    let shared = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let store = shared.lock();
    let identity = store
        .bucket_identity("https://batch.test", "bucket")
        .unwrap();
    let id = store
        .cache
        .database
        .cache_named(identity.bucket_id(), "cache")?
        .unwrap();
    let bodies: Vec<_> = store
        .read_batch_entries(id, None)
        .unwrap()
        .into_iter()
        .map(|entry| entry.response.body)
        .collect();
    assert_eq!(bodies, [b"circle".to_vec(), b"square".to_vec()]);
    assert_eq!(store.cache_usage_for_identity(&identity), Some(50));
    Ok(())
}

#[test]
fn cache_batch_persistent_write_failure_keeps_previous_memory_and_disk() -> Result<()> {
    let temp = TempStorePath::new("cache-batch-io-rollback");
    let root = temp.cache_root();
    let shared = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let mut store = shared.lock();
    let identity = store.open_bucket("https://batch.test", "bucket")?;
    let id = store
        .open_cache_handle_for_identity(&identity, "cache")?
        .unwrap();
    store.put_cache_batch_for_handle_and_identity(
        &identity,
        "cache",
        id,
        vec![operation("https://batch.test/item", "old", None, "old", 7)],
        0,
    )?;
    let before = store.cache_entries_for_handle_and_identity(&identity, "cache", id);
    store.cache.database.execute_cache_fault_sql(
        "CREATE TEMP TRIGGER fail_second_cache_entry BEFORE INSERT ON cache_entries
         WHEN NEW.request_url = 'https://batch.test/other'
         BEGIN SELECT RAISE(ABORT, 'injected second cache publication error'); END;",
    )?;
    assert!(
        store
            .put_cache_batch_for_handle_and_identity(
                &identity,
                "cache",
                id,
                vec![
                    operation("https://batch.test/item", "new", None, "new", 10),
                    operation("https://batch.test/other", "new", None, "other", 10)
                ],
                0
            )
            .is_err()
    );
    assert_eq!(
        store.cache_entries_for_handle_and_identity(&identity, "cache", id),
        before
    );
    drop(store);
    drop(shared);
    let reopened = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    assert_eq!(reopened.lock().read_batch_entries(id, None), before);
    Ok(())
}

#[test]
fn cache_sqlite_names_preserve_unpaired_utf16() -> Result<()> {
    use super::super::StorageBucketCacheName;
    let temp = TempStorePath::new("cache-utf16-names");
    let exact = StorageBucketCacheName::from_utf16(vec![0xd800]);
    let replacement = StorageBucketCacheName::from("�");
    let ids = {
        let store = new_shared_sqlite_storage_bucket_store(&temp.path)?;
        let mut store = store.lock();
        let identity = store.open_bucket("https://batch.test", "bucket")?;
        [
            store
                .cache
                .database
                .cache_open(identity.bucket_id(), &exact)?,
            store
                .cache
                .database
                .cache_open(identity.bucket_id(), &replacement)?,
        ]
    };
    assert_ne!(ids[0], ids[1]);
    let store = new_shared_sqlite_storage_bucket_store(&temp.path)?;
    let store = store.lock();
    let identity = store
        .bucket_identity("https://batch.test", "bucket")
        .unwrap();
    assert_eq!(
        store.cache.database.cache_names(identity.bucket_id())?,
        [exact.clone(), replacement.clone()]
    );
    assert_eq!(
        store
            .cache
            .database
            .cache_named(identity.bucket_id(), &exact)?,
        Some(ids[0])
    );
    assert_eq!(
        store
            .cache
            .database
            .cache_named(identity.bucket_id(), &replacement)?,
        Some(ids[1])
    );
    Ok(())
}

#[test]
fn cache_query_vary_uses_the_filtered_response_header_list() -> Result<()> {
    use moli_fetch_types::FetchResponseType::{Basic, Cors, Default, Opaque, OpaqueRedirect};
    for (kind, credentials, expose, matches) in [
        (Cors, false, "x-cache", true),
        (Cors, true, "x-cache", true),
        (Cors, false, "VaRy", false),
        (Cors, true, "VaRy", false),
        (Cors, false, "*", false),
        (Cors, true, "*", true),
        (Basic, false, "x-cache", false),
        (Default, false, "x-cache", false),
        (Opaque, true, "vary", true),
        (OpaqueRedirect, true, "vary", true),
    ] {
        for vary in ["*", "x-shape"] {
            let mut store = StorageBucketRegistry::default();
            let identity = store.open_bucket("https://batch.test", "bucket")?;
            let id = store
                .open_cache_handle_for_identity(&identity, "cache")?
                .unwrap();
            let mut put = operation("https://batch.test/item", "stored", Some(vary), "body", 4);
            put.response.head.metadata.response_type = kind;
            put.response.head.metadata.request_include_credentials = credentials;
            put.response.head.headers.push((
                "access-control-expose-headers".to_owned(),
                expose.as_bytes().to_vec(),
            ));
            assert_eq!(
                store.put_cache_batch_for_handle_and_identity(
                    &identity,
                    "cache",
                    id,
                    vec![put],
                    0
                )?,
                StorageBucketCachePutOutcome::Stored
            );
            let query = StorageBucketCacheQuery {
                request_url: "https://batch.test/item".to_owned(),
                method: "GET".to_owned(),
                headers: vec![("x-shape".to_owned(), "different".to_owned())],
                ignore_search: false,
                ignore_method: false,
                ignore_vary: false,
            };
            let found = store
                .match_cache_entries_for_handle_and_identity(&identity, "cache", id, &query)
                .unwrap();
            assert_eq!(
                found.len(),
                usize::from(matches),
                "{kind:?}, credentials={credentials}, expose={expose}, vary={vary}"
            );
            let retained = store
                .cache_entries_for_handle_and_identity(&identity, "cache", id)
                .unwrap();
            assert_eq!(retained[0].response.head.headers[0].1, vary.as_bytes());
            let unfiltered = StorageBucketCacheQuery {
                ignore_vary: true,
                ..query
            };
            assert_eq!(
                store
                    .match_cache_entries_for_handle_and_identity(
                        &identity,
                        "cache",
                        id,
                        &unfiltered
                    )
                    .unwrap()
                    .len(),
                1
            );
        }
    }
    Ok(())
}
