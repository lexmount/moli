use super::super::{StorageBucketCacheName, storage_bucket_cache_bucket_dir};
use super::*;

const ORIGIN: &str = "https://cache-order.test";
const URL: &str = "https://cache-order.test/item";

fn response(body: &[u8]) -> StorageBucketCachedResponse {
    StorageBucketCachedResponse {
        head: moli_fetch_types::FetchResponseHead {
            body_is_null: false,

            metadata: moli_fetch_types::FetchResponseMetadata {
                url_list: vec![URL.parse().unwrap()],
                ..Default::default()
            },
            status: 200,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
        },
        body: body.to_vec(),
    }
}

#[test]
fn cache_creation_order_survives_reopen_delete_and_lossless_names() -> Result<()> {
    let temp = TempStorePath::new("cache-creation-order");
    let root = temp.cache_root();
    let names = vec![
        "z".into(),
        "a".into(),
        "Z".into(),
        "".into(),
        StorageBucketCacheName::from_utf16(vec![0xd800]),
        "\u{fffd}".into(),
        "\0".into(),
        "😀".into(),
    ];
    let expected = names
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 1)
        .map(|(_, name)| name.clone())
        .chain([names[1].clone()])
        .collect::<Vec<_>>();
    {
        let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
        let mut store = store.lock();
        let identity = store.open_bucket(ORIGIN, "bucket")?;
        for (index, name) in names.iter().enumerate() {
            assert_eq!(
                store.seed_cache_entry_for_test(
                    &identity,
                    name,
                    URL,
                    response(&[index as u8]),
                    1,
                    0
                )?,
                StorageBucketCachePutOutcome::Stored,
            );
        }
        assert_eq!(
            store.cache_names_for_identity(&identity),
            Some(names.clone())
        );
        let deleted = store
            .cache
            .database
            .cache_named(identity.bucket_id(), &names[1])?
            .unwrap();
        assert_eq!(
            store.delete_cache_for_identity(&identity, &names[1])?,
            Some(true)
        );
        let recreated = store
            .cache
            .database
            .cache_open(identity.bucket_id(), &names[1])?;
        assert_ne!(recreated, deleted);
        assert_eq!(
            store.cache_names_for_identity(&identity),
            Some(expected.clone())
        );
    }
    let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let mut store = store.lock();
    let identity = store.open_bucket(ORIGIN, "bucket")?;
    assert_eq!(store.cache_names_for_identity(&identity), Some(expected));
    for (index, name) in names.iter().enumerate() {
        let matched = store
            .match_cache_entry_for_identity(&identity, name, URL)
            .unwrap();
        if index == 1 {
            assert_eq!(matched, None);
        } else {
            assert_eq!(matched.unwrap().body, [index as u8]);
        }
    }
    Ok(())
}

#[test]
fn legacy_cache_files_import_explicit_order_and_sort_older_names() -> Result<()> {
    let temp = TempStorePath::new("cache-legacy-order");
    let root = temp.cache_root();
    let id = StorageBucketId::new(1).unwrap();
    let bucket_dir = storage_bucket_cache_bucket_dir(&root, ORIGIN, id);
    fs::create_dir_all(&bucket_dir)?;
    fs::write(&temp.path,
        br#"{"version":5,"nextBucketId":2,"cachePathsUseBucketIds":true,"origins":{"https://cache-order.test":{"bucket":{"bucketId":1}}}}"#)?;
    for (name, order) in [("a", None), ("b", None), ("c", Some(1)), ("z", Some(0))] {
        let path = super::super::storage_bucket_cache_file_path(&root, ORIGIN, id, name);
        fs::write(
            path,
            serde_json::to_vec(&serde_json::json!({
                "version": 2, "cacheOrder": order, "entries": [{
                    "requestUrl": URL, "usageBytes": 1, "status": 200,
                    "statusText": "OK", "headers": [], "bodyBase64": "eA=="
                }]
            }))?,
        )?;
    }
    let store = new_shared_sqlite_storage_bucket_store_with_cache_root(&temp.path, &root)?;
    let store = store.lock();
    let identity = store.bucket_identity(ORIGIN, "bucket").unwrap();
    assert_eq!(
        store.cache_names_for_identity(&identity),
        Some(vec!["z".into(), "c".into(), "a".into(), "b".into()])
    );
    for name in ["z", "c", "a", "b"] {
        assert_eq!(
            store
                .match_cache_entry_for_identity(&identity, name, URL)
                .flatten()
                .unwrap()
                .body,
            b"x"
        );
    }
    Ok(())
}
