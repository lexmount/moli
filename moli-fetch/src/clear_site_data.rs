use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use moli_cookie_jar::{NetworkCookieRequestContext, StoredCookiePartitionKey};
use moli_storage_key::{MoliStorageKey, OpaqueOriginNonce, site_for_url};
use url::Url;

type ClearStorageHandler = Box<dyn Fn(&MoliStorageKey) + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct ClearSiteStorage(Arc<OnceLock<ClearStorageHandler>>);

impl fmt::Debug for ClearSiteStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClearSiteStorage")
            .field("bound", &self.0.get().is_some())
            .finish()
    }
}

impl ClearSiteStorage {
    pub(crate) fn bind(&self, handler: impl Fn(&MoliStorageKey) + Send + Sync + 'static) {
        assert!(
            self.0.set(Box::new(handler)).is_ok(),
            "site storage clearing already has a browser context"
        );
    }

    pub(crate) fn observe_network_response(
        &self,
        url: &Url,
        headers: &[(String, Vec<u8>)],
        context: &NetworkCookieRequestContext,
    ) {
        if let Some(handler) = self.0.get()
            && has_storage_directive(headers)
            && moli_url::is_potentially_trustworthy_url(url)
        {
            handler(&response_storage_key(url, context));
        }
    }
}

fn response_storage_key(url: &Url, context: &NetworkCookieRequestContext) -> MoliStorageKey {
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

fn has_storage_directive(headers: &[(String, Vec<u8>)]) -> bool {
    let value = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("clear-site-data"))
        .map(|(_, value)| crate::decode_header_value(value))
        .collect::<Vec<_>>()
        .join(",");
    crate::split_http_header_list(&value)
        .any(|directive| matches!(directive, "\"storage\"" | "\"*\""))
}
