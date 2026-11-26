use std::{
    fmt::{self, Write as _},
    sync::{Arc, OnceLock},
};

use moli_cookie_jar::{NetworkCookieRequestContext, StoredCookiePartitionKey};
use moli_http_cache::HttpCacheStore;
use moli_storage_key::{MoliStorageKey, OpaqueOriginNonce, site_for_url};
use sha2::{Digest, Sha256};
use url::Url;

use crate::FetchConfig;

type ClearSiteHandler = Box<dyn Fn(&MoliStorageKey) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ClearSiteDataHandler(Arc<ClearSiteDataTargets>);

struct ClearSiteDataTargets {
    storage: OnceLock<ClearSiteHandler>,
    memory_cache: OnceLock<ClearSiteHandler>,
    disk_cache: Option<HttpCacheStore>,
}

impl fmt::Debug for ClearSiteDataHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClearSiteDataHandler")
            .field("storage_bound", &self.0.storage.get().is_some())
            .field("memory_cache_bound", &self.0.memory_cache.get().is_some())
            .field("disk_cache", &self.0.disk_cache.is_some())
            .finish()
    }
}

impl ClearSiteDataHandler {
    pub(crate) fn new(config: &FetchConfig) -> Self {
        Self(Arc::new(ClearSiteDataTargets {
            storage: OnceLock::new(),
            memory_cache: OnceLock::new(),
            disk_cache: config.http_cache_dir().map(HttpCacheStore::new),
        }))
    }

    pub(crate) fn bind_storage(&self, handler: impl Fn(&MoliStorageKey) + Send + Sync + 'static) {
        assert!(
            self.0.storage.set(Box::new(handler)).is_ok(),
            "site storage clearing already has a browser context"
        );
    }

    pub(crate) fn bind_memory_cache(
        &self,
        handler: impl Fn(&MoliStorageKey) + Send + Sync + 'static,
    ) {
        assert!(
            self.0.memory_cache.set(Box::new(handler)).is_ok(),
            "site cache clearing already has a resource runtime"
        );
    }

    pub(crate) fn clear_for_response(
        &self,
        directives: ClearSiteData,
        url: &Url,
        context: &NetworkCookieRequestContext,
    ) {
        let storage = self.0.storage.get().filter(|_| directives.storage);
        let memory_cache = self.0.memory_cache.get().filter(|_| directives.cache);
        let disk_cache = self.0.disk_cache.as_ref().filter(|_| directives.cache);
        if storage.is_none() && memory_cache.is_none() && disk_cache.is_none() {
            return;
        }
        let key = response_storage_key(url, context);
        if let Some(handler) = storage {
            handler(&key);
        }
        if let Some(handler) = memory_cache {
            handler(&key);
        }
        if let Some(store) = disk_cache
            && let Err(error) = store.remove_entries_with_key_scope(&http_cache_scope(&key))
        {
            tracing::warn!(%error, origin = %key.origin(), "failed to clear site HTTP cache");
        }
    }
}

#[derive(Default)]
pub(crate) struct ClearSiteData {
    pub(crate) cache: bool,
    pub(crate) cookies: bool,
    pub(crate) storage: bool,
}

impl ClearSiteData {
    pub(crate) fn from_network_response(url: &Url, headers: &[(String, Vec<u8>)]) -> Self {
        let mut clear = Self::default();
        let values = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("clear-site-data"))
            .map(|(_, value)| crate::decode_header_value(value))
            .collect::<Vec<_>>();
        if values.is_empty() || !moli_url::is_potentially_trustworthy_url(url) {
            return clear;
        }
        let value = values.join(",");
        for directive in crate::split_http_header_list(&value) {
            clear.cache |= matches!(directive, "\"cache\"" | "\"*\"");
            clear.cookies |= matches!(directive, "\"cookies\"" | "\"*\"");
            clear.storage |= matches!(directive, "\"storage\"" | "\"*\"");
        }
        clear
    }
}

pub(crate) fn http_cache_scope(key: &MoliStorageKey) -> String {
    let digest = Sha256::digest(key.serialized_storage_key());
    let mut scope = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(scope, "{byte:02x}").expect("formatting into a String is infallible");
    }
    scope
}

pub(crate) fn response_storage_key(
    url: &Url,
    context: &NetworkCookieRequestContext,
) -> MoliStorageKey {
    if context.is_top_level_navigation() {
        return MoliStorageKey::first_party_from_url(url, None);
    }
    // Use the response's origin in the request's top-level partition.
    let browser = &context.browser_context;
    let (top_level_site, nonce, cross_site_ancestor) = match &browser.cookie_partition_key {
        Some(StoredCookiePartitionKey::Site {
            top_level_site,
            has_cross_site_ancestor,
        }) => (top_level_site.clone(), None, *has_cross_site_ancestor),
        Some(StoredCookiePartitionKey::Opaque {
            nonce,
            has_cross_site_ancestor,
        }) => (
            "null".to_owned(),
            Some(OpaqueOriginNonce::new(*nonce)),
            *has_cross_site_ancestor,
        ),
        None => (
            site_for_url(browser.top_frame_origin_url.as_ref().unwrap_or(url)),
            None,
            false,
        ),
    };
    let key = MoliStorageKey::from_url_and_top_level_site(url, top_level_site, nonce);
    if cross_site_ancestor {
        key.with_cross_site_ancestor()
    } else {
        key
    }
}
