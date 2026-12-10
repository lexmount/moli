//! Cache fixtures with explicit usage for tests near the default quota.

use super::*;

impl StorageBucketRegistry {
    pub fn seed_cache_entry_for_test(
        &mut self,
        identity: &StorageBucketIdentity,
        cache_name: &str,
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
        cache_name: &str,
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
        let cache = self.database.cache_open(bucket, cache_name)?;
        let body = self.database.begin_cache_body(bucket)?;
        let published: Result<_> = (|| {
            self.database
                .append_cache_body(body, std::iter::once(&response.body))?;
            self.publish_cache_entry_with_quota(
                bucket,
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
            self.database.reap_cache_body(body)?;
        }
        published
    }
}
