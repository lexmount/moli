//! Cache fixtures with explicit usage for tests near the default quota.

use super::*;

impl StorageBucketRegistry {
    pub fn seed_cache_entry_for_test(
        &mut self,
        identity: &StorageBucketIdentity,
        cache_name: impl Into<StorageBucketCacheName>,
        request_key: &str,
        response: StorageBucketCachedResponse,
        usage_bytes: u64,
        non_cache_usage_bytes: u64,
    ) -> Result<StorageBucketCachePutOutcome> {
        self.seed_cache_entry_with_request_for_test(
            identity,
            cache_name,
            request_key,
            StorageBucketCachedRequest::default(),
            response,
            usage_bytes,
            non_cache_usage_bytes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed_cache_entry_with_request_for_test(
        &mut self,
        identity: &StorageBucketIdentity,
        cache_name: impl Into<StorageBucketCacheName>,
        request_key: &str,
        request: StorageBucketCachedRequest,
        response: StorageBucketCachedResponse,
        usage_bytes: u64,
        non_cache_usage_bytes: u64,
    ) -> Result<StorageBucketCachePutOutcome> {
        let Ok(record) = self.check_cache_bucket(identity) else {
            return Ok(StorageBucketCachePutOutcome::Stale);
        };
        let bucket = identity.bucket_id();
        let quota = record.quota.unwrap_or(DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES);
        let cache = self.cache.database.cache_open(bucket, cache_name)?;
        let body = self.cache.database.begin_cache_body(bucket)?;
        let published: Result<_> = (|| {
            self.cache
                .database
                .append_cache_body(body, std::iter::once(&response.body))?;
            self.cache.publish_cache_entry_with_quota(
                bucket,
                record.durability,
                quota,
                non_cache_usage_bytes,
                database::StagedCacheEntry {
                    cache,
                    body,
                    url: request_key,
                    url_without_fragment: cache_request_key_without_fragment(request_key),
                    url_without_search: cache_request_key_without_search_or_fragment(request_key),
                    request: &request,
                    response_head: &response.head,
                    usage_bytes,
                },
            )
        })();
        if !matches!(published, Ok(StorageBucketCachePutOutcome::Stored)) {
            self.cache.database.reap_cache_body(body)?;
        }
        published
    }
}

#[derive(Default)]
pub(super) struct FixtureCache(
    pub Option<Box<dyn std::ops::DerefMut<Target = cache::CacheRegistry> + Send>>,
);
impl std::fmt::Debug for FixtureCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FixtureCache")
    }
}
impl std::ops::Deref for FixtureCache {
    type Target = cache::CacheRegistry;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("borrowed fixture")
    }
}
impl std::ops::DerefMut for FixtureCache {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("borrowed fixture")
    }
}

pub(super) fn borrow(
    store: &StorageBucketRegistryHandle,
) -> impl std::ops::DerefMut<Target = StorageBucketRegistry> + use<> {
    struct Guard<G: std::ops::DerefMut<Target = StorageBucketRegistry>>(G);
    impl<G: std::ops::DerefMut<Target = StorageBucketRegistry>> std::ops::Deref for Guard<G> {
        type Target = StorageBucketRegistry;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }
    impl<G: std::ops::DerefMut<Target = StorageBucketRegistry>> std::ops::DerefMut for Guard<G> {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.0
        }
    }
    impl<G: std::ops::DerefMut<Target = StorageBucketRegistry>> Drop for Guard<G> {
        fn drop(&mut self) {
            self.0.cache.0.take();
        }
    }
    let mut registry = store.database.borrow_for_test().unwrap();
    registry.cache.0 = Some(Box::new(store.cache.borrow_for_test().unwrap()));
    Guard(registry)
}
impl StorageBucketRegistry {
    pub(super) fn check_cache_bucket(
        &self,
        identity: &StorageBucketIdentity,
    ) -> Result<BucketRecord> {
        Ok(self
            .database
            .by_id(identity.bucket_id())?
            .filter(|(current, record)| current == identity && record.is_live())
            .context("missing bucket")?
            .1)
    }
    #[cfg(test)]
    pub(super) fn cache_origin_usage(&self, origin: &str) -> Result<u64> {
        let ids = self
            .database
            .identities("storage_key = ?1 AND deleted = 0", [origin])?
            .into_iter()
            .map(|id| id.bucket_id())
            .collect::<Vec<_>>();
        self.cache.database.total_usage(&ids)
    }
}
