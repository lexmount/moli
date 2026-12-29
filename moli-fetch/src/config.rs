use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use cidr::AnyIpCidr;
use moli_browser_profile::{BrowserIdentityProfile, DEFAULT_ACCEPT_LANGUAGE};
use moli_curl::{CurlTlsConfig, DnsOverHttps, HostResolveConfig, NetworkAddressPolicy};
use moli_http_cache::HttpCacheStore;
use moli_url_policy::LocalFilePolicy;

use crate::{Request, WebBotAuthSigner};

#[derive(Debug)]
struct CookieHeaderScope {
    value: String,
    host: OnceLock<String>,
}

/// Cloned browser configurations share one default host binding. Treat a new
/// setting as a new authority so config matching cannot reuse another binding.
#[derive(Clone, Debug)]
struct ScopedCookieHeader {
    state: Arc<CookieHeaderScope>,
}

impl PartialEq for ScopedCookieHeader {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FetchConfig {
    browser_identity: BrowserIdentityProfile,
    default_request_headers: Vec<(String, String)>,
    additional_cookies: Option<ScopedCookieHeader>,
    request_timeout_ms: u64,
    http_connect_timeout_ms: Option<u64>,
    obey_robots: bool,
    web_security_disabled: bool,
    http_proxy: Option<String>,
    http_no_proxy: Option<String>,
    http_cache: Option<HttpCacheStore>,
    http_cache_dir_explicit: bool,
    http_cache_max_bytes: Option<u64>,
    host_resolve: HostResolveConfig,
    dns_over_https: Option<DnsOverHttps>,
    proxy_bearer_token: Option<String>,
    http_max_concurrent: Option<NonZeroU32>,
    // Scheduler cap for simultaneously active transfers to one origin. This is
    // intentionally separate from the libcurl per-host connection-pool cap so
    // HTTP/2 can use multiple streams without being limited by the HTTP/1
    // socket default.
    http_max_host_open: Option<NonZeroU32>,
    // Shared HTTP/WS transport cap passed to libcurl's per-host connection
    // pool. When unset, use six connections per host/group.
    http_max_host_connections: Option<u8>,
    // Shared HTTP/WS transport cap for cached/open connections across hosts.
    http_max_total_connections: Option<u16>,
    // HTTP/2 stream cap; this is separate from HTTP/1 connection count.
    http2_max_concurrent_streams: Option<u16>,
    http_max_response_size: Option<usize>,
    block_private_networks: bool,
    block_cidrs: Vec<AnyIpCidr>,
    allowed_private_hosts: Arc<[url::Host]>,
    local_file_policy: LocalFilePolicy,
    tls: CurlTlsConfig,
    web_bot_auth: Option<WebBotAuthSigner>,
}

impl FetchConfig {
    pub const DEFAULT_USER_AGENT: &str = moli_browser_profile::DEFAULT_USER_AGENT;
    /// Chromium's normal socket pool uses six connections per host/group for
    /// HTTP/1-style connection pooling. This is a transport connection cap, not
    /// a runtime active-transfer cap and not an HTTP/2 stream cap.
    pub const DEFAULT_HTTP_MAX_HOST_CONNECTIONS: u8 = 6;

    pub fn user_agent(&self) -> &str {
        self.browser_identity.user_agent()
    }

    pub fn set_user_agent(&mut self, user_agent: impl Into<String>) {
        self.browser_identity = self.browser_identity.with_user_agent(user_agent);
    }

    /// Sets a raw `Accept-Language` header and derives Navigator languages for
    /// compatibility with callers that supply the wire value.
    pub fn set_accept_language(&mut self, accept_language: impl Into<String>) {
        self.set_browser_identity(self.browser_identity.with_accept_language(accept_language));
    }

    /// Sets ordered browser language preferences and derives `Accept-Language`.
    pub fn set_languages(&mut self, languages: Vec<String>) -> Result<(), String> {
        let identity = self.browser_identity.with_languages(languages)?;
        self.set_browser_identity(identity);
        Ok(())
    }

    pub fn accept_language(&self) -> &str {
        self.browser_identity.accept_language()
    }

    pub fn set_browser_identity(&mut self, browser_identity: BrowserIdentityProfile) {
        if browser_identity.accept_language() != self.accept_language() {
            let mut language = Some(browser_identity.accept_language());
            self.default_request_headers.retain_mut(|(name, value)| {
                if !name.eq_ignore_ascii_case("accept-language") {
                    return true;
                }
                let Some(language) = language.take() else {
                    return false;
                };
                *value = language.to_owned();
                true
            });
        }
        self.browser_identity = browser_identity;
    }

    pub fn set_user_agent_suffix(&mut self, suffix: impl AsRef<str>) {
        self.set_user_agent(format!("{} {}", Self::DEFAULT_USER_AGENT, suffix.as_ref()));
    }

    pub fn browser_identity(&self) -> &BrowserIdentityProfile {
        &self.browser_identity
    }

    /// Configured Cookie data. Network requests select it through the default
    /// host scope established by the first HTTP(S) top-level navigation.
    pub fn additional_cookies(&self) -> Option<&str> {
        self.additional_cookies
            .as_ref()
            .map(|cookies| cookies.state.value.as_str())
    }

    /// Sets literal Cookie data with a default host-only scope. Cloned configs
    /// share the first navigation's binding; later navigations cannot rebind it.
    pub fn set_additional_cookies(&mut self, cookies: Option<String>) {
        self.additional_cookies = cookies.map(|value| ScopedCookieHeader {
            state: Arc::new(CookieHeaderScope {
                value,
                host: OnceLock::new(),
            }),
        });
    }

    /// Pins configured Cookie data to the first HTTP(S) top-level navigation.
    /// Browser navigation owners call this before Service Worker interception;
    /// the fetch runtime also calls it for direct HTTP clients.
    pub fn bind_additional_cookie_scope(&self, request: &Request) {
        if !request.is_navigation_request() || !request.is_top_level_navigation_request() {
            return;
        }
        let Some(cookies) = self.additional_cookies.as_ref() else {
            return;
        };
        let initial_url = request
            .redirect_chain()
            .first()
            .map_or(&request.url, |hop| &hop.from_url);
        if matches!(initial_url.scheme(), "http" | "https")
            && let Some(host) = initial_url.host_str()
        {
            cookies.state.host.get_or_init(|| host.to_owned());
        }
    }

    pub(crate) fn additional_cookies_for_request(
        &self,
        request: &Request,
        url: &url::Url,
    ) -> Option<&str> {
        let cookies = self.additional_cookies.as_ref()?;
        let host = cookies.state.host.get()?;
        let initial_url = request
            .redirect_chain()
            .first()
            .map_or(&request.url, |hop| &hop.from_url);
        // Explicit top-level transfers keep curl's redirect behavior. Automatic
        // subrequests and later unrelated navigations use the pinned host only.
        let scoped_navigation = request.is_navigation_request()
            && request.is_top_level_navigation_request()
            && initial_url.host_str() == Some(host.as_str());
        (matches!(url.scheme(), "http" | "https")
            && (url.host_str() == Some(host.as_str()) || scoped_navigation))
            .then_some(cookies.state.value.as_str())
    }

    pub fn default_request_headers(&self) -> &[(String, String)] {
        &self.default_request_headers
    }

    pub fn set_default_request_headers(&mut self, headers: Vec<(String, String)>) {
        let replaces_language_header = self
            .default_request_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("accept-language"));
        self.default_request_headers = headers;
        self.refresh_identity_accept_language(replaces_language_header);
    }

    pub fn push_default_request_header(
        &mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) {
        let name = name.into();
        let supplies_language = name.eq_ignore_ascii_case("accept-language");
        self.default_request_headers.push((name, value.into()));
        if supplies_language {
            self.refresh_identity_accept_language(false);
        }
    }

    pub fn request_timeout_ms(&self) -> u64 {
        self.request_timeout_ms
    }

    /// Set the total HTTP transfer timeout in milliseconds. Zero disables the deadline.
    pub fn set_request_timeout_ms(&mut self, request_timeout_ms: u64) {
        self.request_timeout_ms = request_timeout_ms;
    }

    pub fn set_connect_timeout_ms(&mut self, http_connect_timeout_ms: Option<u64>) {
        self.http_connect_timeout_ms = http_connect_timeout_ms;
    }

    pub fn set_obey_robots(&mut self, obey_robots: bool) {
        self.obey_robots = obey_robots;
    }

    /// Instance policy for browser origin access, CORS and ORB enforcement.
    /// CSP, CORP, credentials and origin/storage identities remain independent.
    pub fn web_security_disabled(&self) -> bool {
        self.web_security_disabled
    }

    pub fn set_web_security_disabled(&mut self, disabled: bool) {
        self.web_security_disabled = disabled;
    }

    pub fn set_proxy_options(
        &mut self,
        http_proxy: Option<String>,
        proxy_bearer_token: Option<String>,
    ) {
        self.http_proxy = http_proxy;
        self.proxy_bearer_token = proxy_bearer_token;
    }

    pub fn set_connection_limits(
        &mut self,
        http_max_concurrent: Option<NonZeroU32>,
        http_max_host_open: Option<NonZeroU32>,
        http_max_response_size: Option<usize>,
    ) {
        // These are fetch-runtime scheduler limits. In particular,
        // `http_max_host_open` limits active work per origin and does not
        // configure libcurl's connection pool.
        self.http_max_concurrent = http_max_concurrent;
        self.http_max_host_open = http_max_host_open;
        self.http_max_response_size = http_max_response_size;
    }

    pub fn set_transport_connection_limits(
        &mut self,
        http_max_host_connections: Option<u8>,
        http_max_total_connections: Option<u16>,
        http2_max_concurrent_streams: Option<u16>,
    ) {
        // Host/total limits count HTTP and WebSocket sockets together. The
        // runtime scheduler and HTTP/2 stream limits count work separately.
        self.http_max_host_connections = http_max_host_connections;
        self.http_max_total_connections = http_max_total_connections;
        self.http2_max_concurrent_streams = http2_max_concurrent_streams;
    }

    pub fn tls_verify_host(&self) -> bool {
        self.tls.verify
    }

    pub fn set_local_file_policy(&mut self, policy: LocalFilePolicy) {
        self.local_file_policy = policy;
    }

    pub fn local_file_policy(&self) -> LocalFilePolicy {
        self.local_file_policy
    }

    pub fn set_tls_verify_host(&mut self, tls_verify_host: bool) {
        self.tls.verify = tls_verify_host;
    }

    pub fn tls_config(&self) -> &CurlTlsConfig {
        &self.tls
    }

    #[cfg(feature = "tls-certificate-exceptions")]
    pub fn enable_tls_certificate_exceptions(&mut self) {
        self.tls.certificate_exceptions.get_or_insert_default();
    }

    #[cfg(feature = "tls-certificate-exceptions")]
    pub fn has_tls_certificate_exception(&self, url: &url::Url) -> bool {
        self.tls
            .certificate_exceptions
            .as_ref()
            .is_some_and(|store| store.contains(url))
    }

    /// Call from a blocking thread after the user approves an untrusted HTTPS
    /// navigation. Verify subsequent connections against the observed key.
    #[cfg(feature = "tls-certificate-exceptions")]
    pub fn approve_tls_certificate(&self, url: &url::Url) -> anyhow::Result<()> {
        let store = self.tls.certificate_exceptions.as_ref().ok_or_else(|| {
            anyhow::anyhow!("certificate exceptions are disabled for this browser")
        })?;
        let mut probe_config = self.clone();
        probe_config.tls.certificate_exceptions = None;
        crate::tls_exceptions::approve(&probe_config, store, url)
    }

    /// Configure TLS trust and mutual-TLS credentials for this fetch runtime,
    /// including navigations and subresources. Client identities are used only
    /// when the request's credentials mode allows them for the current URL;
    /// CA trust applies regardless of credentials mode.
    pub fn set_tls_credentials(
        &mut self,
        ca_cert: Option<PathBuf>,
        client_cert: Option<PathBuf>,
        client_key: Option<PathBuf>,
        client_cert_password: Option<String>,
    ) {
        self.tls.ca_cert = ca_cert;
        self.tls.client_cert = client_cert;
        self.tls.client_key = client_key;
        self.tls.client_cert_password = client_cert_password;
    }

    pub fn ca_cert(&self) -> Option<&std::path::Path> {
        self.tls.ca_cert.as_deref()
    }

    pub fn client_cert(&self) -> Option<&std::path::Path> {
        self.tls.client_cert.as_deref()
    }

    pub fn client_key(&self) -> Option<&std::path::Path> {
        self.tls.client_key.as_deref()
    }

    pub fn client_cert_password(&self) -> Option<&str> {
        self.tls.client_cert_password.as_deref()
    }

    pub fn web_bot_auth(&self) -> Option<&WebBotAuthSigner> {
        self.web_bot_auth.as_ref()
    }

    pub fn set_web_bot_auth(&mut self, web_bot_auth: Option<WebBotAuthSigner>) {
        self.web_bot_auth = web_bot_auth;
    }

    pub fn set_http_proxy(&mut self, http_proxy: Option<String>) {
        self.http_proxy = http_proxy;
    }

    pub fn set_http_no_proxy(&mut self, http_no_proxy: Option<String>) {
        self.http_no_proxy = http_no_proxy;
    }

    /// Replaces the host overrides shared by HTTP and WebSocket requests.
    ///
    /// Returns an error and keeps the previous overrides if any entry is invalid.
    pub fn set_http_host_resolve(&mut self, entries: Vec<String>) -> anyhow::Result<()> {
        self.host_resolve = entries.try_into()?;
        Ok(())
    }

    pub fn set_dns_over_https(&mut self, resolver: Option<DnsOverHttps>) {
        self.dns_over_https = resolver;
    }

    pub fn dns_over_https(&self) -> Option<&DnsOverHttps> {
        self.dns_over_https.as_ref()
    }

    pub fn set_http_cache_dir(&mut self, http_cache_dir: Option<String>) {
        self.http_cache_dir_explicit = http_cache_dir.is_some();
        self.set_http_cache_root(http_cache_dir.as_deref().map(Path::new));
    }

    /// A cloned configuration follows its new storage partition unless the
    /// caller supplied an explicit cache directory.
    pub fn set_partition_http_cache_dir(&mut self, root: &Path) {
        if !self.http_cache_dir_explicit {
            self.set_http_cache_root(Some(root));
        }
    }

    /// Use the partition's existing store with this configuration's quota.
    pub fn set_partition_http_cache_store(&mut self, store: &HttpCacheStore) {
        if !self.http_cache_dir_explicit {
            let mut store = store.clone();
            store.set_max_bytes(self.http_cache_max_bytes);
            self.http_cache = Some(store);
        }
    }

    fn set_http_cache_root(&mut self, root: Option<&Path>) {
        if self.http_cache.as_ref().map(HttpCacheStore::root) != root {
            self.http_cache =
                root.map(|dir| HttpCacheStore::with_max_bytes(dir, self.http_cache_max_bytes));
        }
    }

    pub fn set_http_cache_max_bytes(&mut self, http_cache_max_bytes: Option<u64>) {
        if let Some(store) = &mut self.http_cache {
            store.set_max_bytes(http_cache_max_bytes);
        }
        self.http_cache_max_bytes = http_cache_max_bytes;
    }

    pub fn set_network_blocking(
        &mut self,
        block_private_networks: bool,
        block_cidrs: Vec<AnyIpCidr>,
    ) {
        self.block_private_networks = block_private_networks;
        self.block_cidrs = block_cidrs;
    }

    pub fn set_allowed_private_hosts(&mut self, hosts: Vec<url::Host>) {
        self.allowed_private_hosts = hosts.into();
    }

    pub fn allowed_private_hosts(&self) -> &[url::Host] {
        &self.allowed_private_hosts
    }

    pub fn http_proxy(&self) -> Option<&str> {
        self.http_proxy.as_deref()
    }

    pub fn http_no_proxy(&self) -> Option<&str> {
        self.http_no_proxy.as_deref()
    }

    pub fn http_host_resolve(&self) -> &[String] {
        self.host_resolve.entries()
    }

    pub fn host_resolve_config(&self) -> &HostResolveConfig {
        &self.host_resolve
    }

    pub fn http_cache_dir(&self) -> Option<&str> {
        self.http_cache_store()
            .and_then(|store| store.root().to_str())
    }

    pub fn http_cache_store(&self) -> Option<&HttpCacheStore> {
        self.http_cache.as_ref()
    }

    /// Reuse a cache already resolved for this storage partition.
    pub fn bind_http_cache_store(&mut self, store: HttpCacheStore) {
        self.http_cache_max_bytes = store.max_bytes();
        self.http_cache = Some(store);
    }

    pub fn http_cache_max_bytes(&self) -> Option<u64> {
        self.http_cache_max_bytes
    }

    pub fn proxy_bearer_token(&self) -> Option<&str> {
        self.proxy_bearer_token.as_deref()
    }

    pub fn http_connect_timeout_ms(&self) -> Option<u64> {
        self.http_connect_timeout_ms
    }

    pub fn obey_robots(&self) -> bool {
        self.obey_robots
    }

    pub fn http_max_concurrent(&self) -> Option<NonZeroU32> {
        self.http_max_concurrent
    }

    pub fn http_max_host_open(&self) -> Option<NonZeroU32> {
        self.http_max_host_open
    }

    /// Effective libcurl per-host connection cap.
    ///
    /// The default only applies to the transport connection pool. It must not be
    /// reused as a scheduler per-origin active-transfer cap, because that would
    /// also throttle HTTP/2 streams to the HTTP/1 connection default.
    pub fn effective_http_max_host_connections(&self) -> Option<u8> {
        match self.http_max_host_connections {
            Some(0) => None,
            Some(value) => Some(value),
            None => Some(Self::DEFAULT_HTTP_MAX_HOST_CONNECTIONS),
        }
    }

    pub fn http_max_host_connections(&self) -> Option<u8> {
        self.http_max_host_connections
    }

    pub fn http_max_total_connections(&self) -> Option<u16> {
        self.http_max_total_connections
    }

    pub fn http2_max_concurrent_streams(&self) -> Option<u16> {
        self.http2_max_concurrent_streams
    }

    pub fn http_max_response_size(&self) -> Option<usize> {
        self.http_max_response_size
    }

    pub fn block_private_networks(&self) -> bool {
        self.block_private_networks
    }

    pub fn block_cidrs(&self) -> &[AnyIpCidr] {
        &self.block_cidrs
    }

    pub(crate) fn network_address_policy(&self) -> NetworkAddressPolicy {
        NetworkAddressPolicy::new(self.block_private_networks, self.block_cidrs.clone())
            .with_allowed_private_hosts(self.allowed_private_hosts.clone())
    }
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            browser_identity: BrowserIdentityProfile::default(),
            default_request_headers: Vec::new(),
            additional_cookies: None,
            request_timeout_ms: 0,
            http_connect_timeout_ms: None,
            obey_robots: false,
            web_security_disabled: false,
            http_proxy: None,
            http_no_proxy: None,
            http_cache: None,
            http_cache_dir_explicit: false,
            http_cache_max_bytes: Some(100 * 1024 * 1024),
            host_resolve: HostResolveConfig::default(),
            dns_over_https: None,
            proxy_bearer_token: None,
            http_max_concurrent: None,
            http_max_host_open: None,
            http_max_host_connections: None,
            http_max_total_connections: None,
            http2_max_concurrent_streams: None,
            http_max_response_size: None,
            block_private_networks: false,
            block_cidrs: Vec::new(),
            allowed_private_hosts: Arc::default(),
            local_file_policy: LocalFilePolicy::default(),
            tls: CurlTlsConfig::default(),
            web_bot_auth: None,
        }
    }
}

impl FetchConfig {
    fn refresh_identity_accept_language(&mut self, reset_if_absent: bool) {
        let language_fields = self
            .default_request_headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("accept-language"))
            .map(|(_, value)| value.as_str())
            .collect::<Vec<_>>();
        if !language_fields.is_empty() {
            self.browser_identity = self
                .browser_identity
                .with_accept_language(language_fields.join(", "));
        } else if reset_if_absent {
            self.browser_identity = self
                .browser_identity
                .with_accept_language(DEFAULT_ACCEPT_LANGUAGE);
        }
    }
}
