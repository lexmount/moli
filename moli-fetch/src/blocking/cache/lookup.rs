use anyhow::Result;
use moli_http_cache::{HttpCacheBodyWriter, HttpCachedEntryReader, unix_now_ms};
use url::Url;

use crate::{FetchConfig, Request};

use super::{
    CachedStreamingResponseLookup,
    key::{cache_store_and_key_for_request, normalized_cache_url_string},
    metadata::cache_metadata_for_response_parts,
    request_cache_policy_for_url,
    vary::vary_headers_match,
};

pub(crate) fn load_cached_streaming_response_lookup(
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
) -> Result<Option<CachedStreamingResponseLookup>> {
    if !request.effective_cache_mode().allows_http_cache_lookup() {
        return Ok(None);
    }
    let Some((store, key)) =
        cache_store_and_key_for_request(config, request, request_url, cookie_header)
    else {
        return Ok(None);
    };
    let Some(mut cached) = store.load_reader(&key)? else {
        return Ok(None);
    };
    if cached.metadata.encoded_body_size.is_none() {
        // A decoded cache file cannot recover an older compressed wire size.
        // Identity entries can be upgraded from their actual body file length.
        if cached.metadata.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-encoding")
                && !value.is_empty()
                && !value.eq_ignore_ascii_case(b"identity")
        }) {
            return Ok(None);
        }
        cached.metadata.encoded_body_size = Some(cached.body_len()?);
    }
    let cache_request_url = normalized_cache_url_string(request_url);
    if cached.metadata.request_url != cache_request_url
        || !vary_headers_match(config, request, request_url, &cached.metadata.vary_headers)
    {
        return Ok(None);
    }
    if entry_reader_body_exceeds_response_limit(config, &cached) {
        tracing::debug!(
            url = %request_url,
            "cached streaming response body exceeds configured response limit; treating as cache miss"
        );
        return Ok(None);
    }
    // Normalized cache keys should not leak the first request's fragment into
    // later streaming hits.
    cached.metadata.final_url = request_url.to_string();
    let needs_validation = !request
        .effective_cache_mode()
        .allows_stale_http_cache_response()
        && !request_cache_policy_for_url(config, request, request_url).allows_reuse_at(
            &cached.metadata.headers,
            cached.metadata.stored_at_unix_ms,
            cached.metadata.expires_at_unix_ms,
            request
                .effective_cache_mode()
                .requires_http_cache_validation(),
            unix_now_ms(),
        );
    let _ = store.touch_loaded_entry(&key, &cached.metadata);
    Ok(Some(cached_streaming_record_from_entry(
        key,
        cached,
        needs_validation,
    )?))
}

pub(crate) fn cached_streaming_response_body_exceeds_response_limit(
    config: &FetchConfig,
    cached: &CachedStreamingResponseLookup,
) -> bool {
    config
        .http_max_response_size()
        .zip(
            cached
                .body
                .get_ref()
                .metadata()
                .ok()
                .map(|metadata| metadata.len()),
        )
        .is_some_and(|(limit, body_len)| body_len > limit as u64)
}

pub(crate) fn remove_cached_response(
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
) -> Result<()> {
    let Some((store, key)) =
        cache_store_and_key_for_request(config, request, request_url, cookie_header)
    else {
        return Ok(());
    };
    store.remove_entry(&key)
}

pub(crate) fn create_streaming_cache_body_writer_for_response_parts(
    config: &FetchConfig,
    generation: u64,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
    status: u16,
    headers: &[(String, Vec<u8>)],
) -> Result<Option<HttpCacheBodyWriter>> {
    let Some((store, key)) =
        cache_store_and_key_for_request(config, request, request_url, cookie_header)
    else {
        return Ok(None);
    };
    let Some(_) = cache_metadata_for_response_parts(
        config,
        request,
        request_url,
        request_url,
        status,
        None,
        headers,
        false,
    ) else {
        return Ok(None);
    };
    store.create_body_writer_for_generation(&key, generation)
}

pub(crate) fn finish_streaming_cached_response(
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
    final_url: &Url,
    status: u16,
    status_text: Option<&str>,
    headers: &[(String, Vec<u8>)],
    redirected: bool,
    body_sizes: Option<crate::FetchResponseBodySizes>,
    writer: HttpCacheBodyWriter,
) -> Result<()> {
    let Some((_, _)) = cache_store_and_key_for_request(config, request, request_url, cookie_header)
    else {
        return Ok(());
    };
    let Some(mut metadata) = cache_metadata_for_response_parts(
        config,
        request,
        request_url,
        final_url,
        status,
        status_text,
        headers,
        redirected,
    ) else {
        return Ok(());
    };

    metadata.encoded_body_size = body_sizes.map(|sizes| sizes.encoded);
    writer.finish(metadata)?;
    tracing::debug!(url = %request_url, "stored streaming response in disk cache");
    Ok(())
}

fn cached_streaming_record_from_entry(
    key: String,
    entry: HttpCachedEntryReader,
    needs_validation: bool,
) -> Result<CachedStreamingResponseLookup> {
    let body_sizes = crate::FetchResponseBodySizes {
        encoded: entry
            .metadata
            .encoded_body_size
            .expect("cache lookup resolved encoded size"),
        decoded: entry.body_len()?,
    };
    let metadata = entry.metadata.clone();
    Ok(CachedStreamingResponseLookup {
        key,
        body_sizes,
        metadata,
        final_url: entry.metadata.final_url,
        status: entry.metadata.status,
        headers: entry.metadata.headers,
        body: entry.body,
        needs_validation,
        cache_state: crate::ResponseCacheState::Local,
    })
}

fn entry_reader_body_exceeds_response_limit(
    config: &FetchConfig,
    cached: &HttpCachedEntryReader,
) -> bool {
    config
        .http_max_response_size()
        .zip(cached.body_len().ok())
        .is_some_and(|(limit, body_len)| body_len > limit as u64)
}
