use std::{fmt, marker::PhantomData, ops::Deref, rc::Rc, sync::Arc};

use anyhow::{Context, Result};
use moli_cookie_jar::{SharedBrowserCookieStore, StoredCookieSetReport};
use url::Url;

use crate::{
    FetchCancelHandle, FetchConfig, InterceptedResponseKind, NetworkFetchResult, RawResponse,
    Request, Response, StreamingHtmlResponse, StreamingRawResponse,
    client_hints::{ClientHintPreferences, ClientHintResponsePolicy, SharedClientHintPreferences},
    network_fetch_result::{NetworkFetchFailureContext, NetworkObservationRecorder},
    response_effects::{apply_http_response_effects, can_apply_response_effect},
    runtime::{FetchRuntimeHandle, FetchRuntimeJoinReport, FetchRuntimeOwner},
};

/// Cloneable request-side access to a fetch client.
///
/// HTTP redirects follow the request's redirect mode. An empty HTTP reply is
/// exposed as a transport failure so a navigation owner can decide how to proceed.
///
/// The semantic thread owner is intentionally absent from this type, so a
/// completion callback may capture a handle without acquiring join ownership.
#[derive(Clone)]
pub struct FetchClientHandle {
    config: FetchConfig,
    cookie_store: SharedBrowserCookieStore,
    client_hint_preferences: SharedClientHintPreferences,
    runtime: FetchRuntimeHandle,
    dictionaries: crate::compression_dictionary::SharedDictionaryStore,
    http_authentication: crate::http_authentication::SharedHttpAuthenticationCache,
}

/// Unique structured-concurrency owner for one fetch client.
///
/// This preserves the established `FetchClient::new(...)` construction
/// surface while keeping the semantic thread's join authority out of every
/// cloneable request handle. Deref exposes [`FetchClientHandle`] for ordinary
/// request operations; `clone()` therefore clones only that handle.
pub struct FetchClient {
    handle: FetchClientHandle,
    runtime_owner: FetchRuntimeOwner,
    _thread_affine: PhantomData<Rc<()>>,
}

impl FetchClientHandle {
    /// Prepare resource-dependent request headers before interception or
    /// network admission, after the caller has selected the resource kind.
    pub fn prepare_request(&self, request: &mut Request) {
        request.prepare_accept_header(&self.config);
        let url = request.url.clone();
        crate::http_authentication::HttpAuthenticationCache::prepare(
            &self.http_authentication,
            &self.config,
            request,
            &url,
        );
        if let std::borrow::Cow::Owned(prepared) =
            crate::compression_dictionary::DictionaryStore::prepare(
                &self.dictionaries,
                &self.config,
                request,
                &url,
            )
        {
            *request = prepared;
        }
    }

    /// Creates native WebSockets on this client's HTTP owner and Multi. The
    /// capability does not keep the FetchClient owner alive; shutdown closes
    /// its WebSockets and makes future connection attempts fail.
    pub fn websocket_connector(&self) -> crate::CurlWebSocketConnector {
        self.runtime.websocket_connector()
    }

    /// Captures browser-owned QUIC policy without extending the semantic
    /// network owner's lifetime. Poll connections on the resource executor.
    pub fn webtransport_connector(&self) -> crate::WebTransportConnector {
        self.runtime.webtransport_connector()
    }

    /// Materialized text compatibility API.
    ///
    /// Non-auth requests enter the streaming raw transport first and only
    /// materialize at this API boundary. New call sites should prefer
    /// `fetch_raw_stream_with_cancel()` or `fetch_html_stream()` when they can
    /// consume chunks directly.
    pub async fn fetch(&self, request: Request) -> Result<Response> {
        self.fetch_with_cancel(request, FetchCancelHandle::new())
            .await
    }

    /// Materialized raw compatibility API.
    ///
    /// Non-auth requests enter the streaming raw transport first and only
    /// materialize at this API boundary. Auth challenge-response still uses the
    /// buffered libcurl path so intermediate 401/407 bodies are hidden.
    pub async fn fetch_raw(&self, request: Request) -> Result<RawResponse> {
        self.fetch_raw_with_cancel(request, FetchCancelHandle::new())
            .await
    }

    pub async fn fetch_raw_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<RawResponse> {
        if request.auth_requires_buffered_transport() {
            // Digest auth retries are still completed inside libcurl on the
            // buffered path. Keep auth requests there until the raw streaming
            // collector can model intermediate auth challenges without
            // surfacing them as final responses.
            return self
                .runtime
                .submit_auth_raw(request, cancel_handle)?
                .await
                .context("fetch runtime task dropped raw response channel")?;
        }

        let response = self
            .fetch_raw_stream_with_cancel(request, cancel_handle)
            .await?;
        response.into_materialized_raw_response().await
    }

    pub async fn fetch_raw_with_network_metadata(
        &self,
        request: Request,
    ) -> Result<NetworkFetchResult<RawResponse>> {
        self.fetch_raw_with_cancel_and_network_metadata(request, FetchCancelHandle::new())
            .await
    }

    pub async fn fetch_raw_with_cancel_and_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<RawResponse>> {
        let (request, recorder) = prepare_network_observation(request);
        network_fetch_result_from_result(
            self.fetch_raw_with_cancel(request, cancel_handle).await,
            recorder,
        )
    }

    pub async fn fetch_raw_stream_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        self.runtime
            .submit_raw_stream(request, cancel_handle)?
            .into_response()
            .await
    }

    /// Streams a local file URL that the caller has authorized, using the
    /// configured response size limit.
    pub async fn fetch_authorized_file_stream(
        &self,
        url: url::Url,
        cancel_handle: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        crate::file_loader::stream_file(url, self.config.http_max_response_size(), cancel_handle)
            .await
    }

    pub async fn fetch_raw_stream_with_cancel_and_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<StreamingRawResponse>> {
        let (request, recorder) = prepare_network_observation(request);
        network_fetch_result_from_result(
            self.fetch_raw_stream_with_cancel(request, cancel_handle)
                .await,
            recorder,
        )
    }

    pub async fn fetch_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<Response> {
        if request.auth_requires_buffered_transport() || !request.transport_follows_redirects() {
            // Auth retries still need the buffered libcurl path so
            // intermediate 401/407 challenge bodies are not exposed as final
            // streaming responses. Manual redirect callers also need the
            // intermediate 3xx response before any raw streaming body starts.
            return self
                .runtime
                .submit_with_cancel(request, cancel_handle)?
                .await
                .context("fetch runtime task dropped response channel")?;
        }

        let response = self
            .fetch_raw_stream_with_cancel(request, cancel_handle)
            .await?;
        response.into_lossy_materialized_text_response().await
    }

    pub async fn fetch_with_cancel_and_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<Response>> {
        let (request, recorder) = prepare_network_observation(request);
        network_fetch_result_from_result(
            self.fetch_with_cancel(request, cancel_handle).await,
            recorder,
        )
    }

    pub fn fetch_with_cancel_callback<F>(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        self.runtime
            .submit_with_cancel_callback(request, cancel_handle, Box::new(callback))
            .map_err(|(_, error)| error)
    }

    pub async fn fetch_html_stream(&self, request: Request) -> Result<StreamingHtmlResponse> {
        self.runtime
            .submit_html_stream_with_cancel(request, FetchCancelHandle::new())?
            .into_response()
            .await
    }

    pub fn has_http_cache(&self) -> bool {
        self.config.http_cache_store().is_some()
    }

    pub fn user_agent(&self) -> &str {
        self.config.user_agent()
    }

    pub fn browser_identity(&self) -> &moli_browser_profile::BrowserIdentityProfile {
        self.config.browser_identity()
    }

    /// Deterministic author, configured and browser-generated request fields
    /// for renderer Vary matching, using the transport's encoded header builder.
    /// Cookie-store and other mutable transport-only fields are not included;
    /// renderer caches must not admit Vary on those fields from this view.
    pub fn cache_request_headers(&self, request: &Request) -> crate::RequestHeaders {
        let prepared = crate::compression_dictionary::DictionaryStore::prepare(
            &self.dictionaries,
            &self.config,
            request,
            &request.url,
        );
        crate::blocking::outgoing_request_header_bytes_for_url(
            &self.config,
            &prepared,
            &request.url,
            None,
        )
    }

    /// A complete cached representation can register its dictionary again.
    /// Its retained freshness deadline must not be extended by this read.
    pub fn observe_cached_response(
        &self,
        request: &Request,
        response: &RawResponse,
        fresh_until_unix_ms: u64,
    ) {
        if response
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("use-as-dictionary"))
        {
            crate::compression_dictionary::DictionaryResponse::from_cached(
                Arc::clone(&self.dictionaries),
                request,
                response,
                fresh_until_unix_ms,
            );
        }
    }

    pub fn matches_config(&self, config: &FetchConfig) -> bool {
        &self.config == config
    }

    pub fn web_security_disabled(&self) -> bool {
        self.config.web_security_disabled()
    }
    pub fn http_proxy(&self) -> Option<&str> {
        self.config.http_proxy()
    }

    pub fn http_host_resolve(&self) -> &[String] {
        self.config.http_host_resolve()
    }

    pub fn http_no_proxy(&self) -> Option<&str> {
        self.config.http_no_proxy()
    }

    pub fn proxy_bearer_token(&self) -> Option<&str> {
        self.config.proxy_bearer_token()
    }

    pub fn tls_verify_host(&self) -> bool {
        self.config.tls_verify_host()
    }

    pub fn local_file_policy(&self) -> moli_url_policy::LocalFilePolicy {
        self.config.local_file_policy()
    }

    pub fn tls_config(&self) -> &moli_curl::CurlTlsConfig {
        self.config.tls_config()
    }

    pub fn request_timeout_ms(&self) -> u64 {
        self.config.request_timeout_ms()
    }

    pub fn cookie_store(&self) -> SharedBrowserCookieStore {
        Arc::clone(&self.cookie_store)
    }

    /// Apply newly supplied HTTP headers from a browser interception. Call
    /// before delivery or redirect handling, once for each supplied response.
    pub fn apply_intercepted_response_effects(
        &self,
        request: impl FnOnce() -> Request,
        response_url: &Url,
        status: u16,
        headers: &[(String, Vec<u8>)],
        kind: InterceptedResponseKind<'_>,
    ) -> Result<Vec<StoredCookieSetReport>> {
        if !matches!(response_url.scheme(), "http" | "https")
            || ((100..200).contains(&status) && status != 101)
        {
            return Ok(Vec::new());
        }
        let headers = kind.effect_headers(headers);
        if !headers
            .iter()
            .any(|(name, _)| can_apply_response_effect(name))
        {
            return Ok(Vec::new());
        }
        let request = request();
        let cookie_context = request
            .allows_credentials_for_url(response_url)
            .then(|| request.network_cookie_context());
        let client_hint_policy = ClientHintResponsePolicy::for_intercepted_response(
            &self.client_hint_preferences,
            &request,
        );
        Ok(apply_http_response_effects(
            &self.cookie_store,
            response_url,
            &headers,
            cookie_context.as_ref(),
            Some(&client_hint_policy),
            None,
        )?
        .cookie_set_reports)
    }

    /// Bind the renderer cache so a network response can clear it before delivery.
    pub fn bind_clear_site_memory_cache(
        &self,
        handler: impl Fn(&moli_storage_key::MoliStorageKey) + Send + Sync + 'static,
    ) {
        self.runtime.bind_clear_site_memory_cache(handler);
    }

    /// Bind the browser context's storage cleanup before admitting requests.
    /// The handler runs before authentic, credentialed network responses with
    /// a storage clear directive are delivered to their consumers.
    pub fn bind_clear_site_storage(
        &self,
        handler: impl Fn(&moli_storage_key::MoliStorageKey) + Send + Sync + 'static,
    ) {
        self.runtime.bind_clear_site_storage(handler);
    }

    /// Idempotently asks the semantic owner to stop without joining it.
    /// Structured owner roots use this when the last external runtime lease is
    /// released; only [`FetchClient`] may subsequently join.
    pub fn request_shutdown(&self) {
        self.runtime.request_shutdown();
    }

    #[cfg(test)]
    pub(crate) fn runtime_owner_count_for_testing(&self) -> usize {
        self.runtime.owner_count_for_testing()
    }
}

impl FetchClient {
    pub fn new(config: &FetchConfig, cookie_store: SharedBrowserCookieStore) -> Self {
        Self::try_new(config, cookie_store).expect("initialize fetch client")
    }

    pub fn try_new(config: &FetchConfig, cookie_store: SharedBrowserCookieStore) -> Result<Self> {
        if let Err(error) = crate::blocking::trim_http_cache(config) {
            tracing::debug!("failed to trim HTTP cache during fetch client startup: {error}");
        }
        let client_hint_preferences =
            Arc::new(parking_lot::Mutex::new(ClientHintPreferences::default()));
        let dictionaries = Arc::default();
        let http_authentication = Arc::default();
        let runtime_owner = FetchRuntimeOwner::try_new_with_network_state(
            config,
            Arc::clone(&cookie_store),
            Arc::clone(&client_hint_preferences),
            Arc::clone(&dictionaries),
            Arc::clone(&http_authentication),
        )?;
        let handle = FetchClientHandle {
            config: config.clone(),
            runtime: runtime_owner.handle(),
            cookie_store,
            client_hint_preferences,
            dictionaries,
            http_authentication,
        };
        Ok(Self {
            handle,
            runtime_owner,
            _thread_affine: PhantomData,
        })
    }

    pub fn handle(&self) -> FetchClientHandle {
        self.handle.clone()
    }

    pub fn request_shutdown(&self) {
        self.runtime_owner.request_shutdown();
    }

    pub fn join(&mut self) -> FetchRuntimeJoinReport {
        self.runtime_owner.join()
    }

    pub fn shutdown(mut self) -> FetchRuntimeJoinReport {
        self.request_shutdown();
        self.runtime_owner.join()
    }
}

impl Deref for FetchClient {
    type Target = FetchClientHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

fn prepare_network_observation(request: Request) -> (Request, Option<NetworkObservationRecorder>) {
    if request.network_observation == crate::NetworkObservationMode::ErrorsOnly {
        return (request, None);
    }
    let recorder = NetworkObservationRecorder::default();
    (
        request.with_network_observation_recorder(recorder.clone()),
        Some(recorder),
    )
}

fn network_fetch_result_from_result<R>(
    result: Result<R>,
    recorder: Option<NetworkObservationRecorder>,
) -> Result<NetworkFetchResult<R>> {
    let observation_journal = recorder.map(|r| r.snapshot()).unwrap_or_default();
    match result {
        Ok(response) => Ok(NetworkFetchResult::with_observation_journal(
            response,
            observation_journal,
        )),
        Err(source) if source.is::<NetworkFetchFailureContext>() => Err(source),
        Err(source) => Err(NetworkFetchFailureContext::attach(
            source,
            observation_journal,
        )),
    }
}

impl fmt::Debug for FetchClientHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchClientHandle")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for FetchClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchClient")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}
