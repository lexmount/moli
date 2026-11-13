use super::super::StorageBucketCacheName;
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
        let store = temp.open()?;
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
    let store = temp.open()?;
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
