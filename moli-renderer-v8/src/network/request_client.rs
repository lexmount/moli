use std::{
    fmt,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

use anyhow::{Context, Result, anyhow, ensure};
#[cfg(any(test, feature = "test-support"))]
use moli_cookie_jar::new_shared_browser_cookie_store;
use moli_cookie_jar::{
    BrowserCookieFacadeContext, NetworkCookieRequestContext, SharedBrowserCookieStore,
    StoredCookieSetReport,
};
use moli_disk_pool::DiskPool;
#[cfg(any(test, feature = "test-support"))]
use moli_fetch::FetchConfig;
use moli_fetch::{
    BrowserRequestMetadata, FetchCancelHandle, LocalFilePolicy, NetworkFetchResult, RawResponse,
    Request, RequestMode, Response, ResponseHead, StreamingRawResponse,
    validate_cors_response_chain,
};
use moli_http_cache::{
    HttpCacheRequestPolicy, merge_not_modified_headers, validation_headers_from_headers,
};
use moli_parkable_image::ParkableImageManager;
use moli_url_policy::LocalFileNavigationAccess;

use crate::types::SubresourcePolicyContext;
use crate::{
    protocol_types::OptionalResourceFetchMask,
    resource::{Resource, SharedImageDecode},
    types::SubresourceResourceType,
};

#[cfg(any(test, feature = "test-support"))]
use super::backend::BrowserResourceRuntimeOwner;
use super::{
    backend::{
        BrowserResourceRuntime, BrowserResourceRuntimeDiagnostics, BrowserResourceRuntimeOwnerRoot,
        RawSubresourceCacheKey, RawSubresourceCacheLookup, ScriptResponseStartCallback,
        ScriptTextCacheKey, ScriptTextCacheLookup, SharedMemoryResourceCacheDiagnostics,
        SharedScriptTextLoad, is_no_cors_script_preload, raw_subresource_memory_cache_key,
        raw_subresource_memory_cache_lifetime, script_text_cache_key,
        script_text_request_is_memory_cacheable,
    },
    context::DocumentResourceLoaderAuthority,
    loads,
    navigation::DocumentFetchContextSeed,
    policy::PageNetworkPolicy,
};

#[derive(Clone)]
pub struct ResourceRequestClient {
    resource_runtime: BrowserResourceRuntime,
    page_network_policy: PageNetworkPolicy,
    browser_site_context: Option<Arc<BrowserCookieFacadeContext>>,
    context: RequestClientContext,
    // The initiating environment owns this key, independently of the URL,
    // request mode, and any shared browser transport.
    object_url_access_key: Option<Arc<crate::blob::ObjectUrlAccessKey>>,
    script_request_origin: Option<Arc<moli_url::WebOrigin>>,
    document_requests: Option<Arc<DocumentRequestContext>>,
}

#[derive(Clone, Default)]
enum ClientSecurityPolicy {
    #[default]
    None,
    // Cached Document client views can precede header-policy installation.
    // A load lease instead captures the policy before dispatch and carries no
    // mutable Document state into its IO lifetime.
    Document(Arc<parking_lot::RwLock<SubresourcePolicyContext>>),
    Captured(SubresourcePolicyContext),
}

impl ClientSecurityPolicy {
    fn snapshot(&self) -> SubresourcePolicyContext {
        match self {
            Self::None => SubresourcePolicyContext::default(),
            Self::Document(policy) => *policy.read(),
            Self::Captured(policy) => *policy,
        }
    }
}

#[derive(Clone, Default)]
struct DocumentRequestContext {
    navigation_timing_seed: Option<super::navigation::NavigationTiming>,
    previous_document_unload_seed: Option<super::context::DocumentUnloadTiming>,
    preloads: super::preloads::DocumentPreloads,
    document_cache_scope: Option<Arc<()>>,
    response_links: Option<super::context::DocumentResponseLinkObserver>,
    client_security_policy: ClientSecurityPolicy,
}

impl DocumentRequestContext {
    fn security_policy(&self) -> SubresourcePolicyContext {
        self.client_security_policy.snapshot()
    }

    fn frozen_request_view(context: &Arc<Self>) -> Arc<Self> {
        if !matches!(
            context.client_security_policy,
            ClientSecurityPolicy::Document(_)
        ) {
            return Arc::clone(context);
        }
        Arc::new(Self {
            client_security_policy: ClientSecurityPolicy::Captured(context.security_policy()),
            ..context.as_ref().clone()
        })
    }
}

#[derive(Clone, Default)]
enum RequestClientContext {
    #[default]
    Standalone,
    Navigation {
        local_file_url: Option<Arc<url::Url>>,
    },
    Document(Weak<DocumentResourceLoaderAuthority>),
}

/// Thread-affine lifetime root for a standalone resource request client.
///
/// Renderer work obtains a clone of the dereferenced [`ResourceRequestClient`]
/// handle; the owner itself is neither `Clone` nor `Send`.
pub struct ResourceRequestClientOwner {
    client: ResourceRequestClient,
    _resource_runtime_owner: BrowserResourceRuntimeOwnerRoot,
}

/// Worker imports block their own execution-context runner. Their shared
/// transport must stay runnable even when that consumer blocks or retires.
enum ScriptTextLoadExecution {
    Context(super::RendererResourceTaskRunner),
    BlockingWorker,
}

impl ScriptTextLoadExecution {
    fn dispatch<F>(
        self,
        task: impl std::future::Future<Output = Result<Response>> + Send + 'static,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        match self {
            Self::Context(runner) => runner.spawn(async move { callback(task.await) }),
            Self::BlockingWorker => {
                thread::Builder::new()
                    .name("lm-worker-cached-script-fetch".to_owned())
                    .spawn(move || {
                        let result = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .context("failed to build cached worker script runtime")
                            .and_then(|runtime| runtime.block_on(task));
                        callback(result);
                    })
                    .context("failed to spawn cached worker script fetch thread")?;
            }
        }
        Ok(())
    }
}

impl ResourceRequestClient {
    /// Transfer a committed navigation's clock through initial page bootstrap.
    /// The bootstrap consumes this seed before binding the Document client.
    pub fn with_navigation_timing_seed(
        mut self,
        seed: &super::navigation::DocumentFetchContextSeed,
    ) -> Self {
        self.document_request_context_mut().navigation_timing_seed = Some(seed.navigation_timing());
        self
    }

    pub(crate) fn take_navigation_timing_seed(
        &mut self,
    ) -> Option<super::navigation::NavigationTiming> {
        self.document_requests
            .as_mut()
            .and_then(|context| Arc::make_mut(context).navigation_timing_seed.take())
    }

    pub(crate) fn set_previous_document_unload_seed(
        &mut self,
        timing: Option<super::context::DocumentUnloadTiming>,
    ) {
        self.document_request_context_mut()
            .previous_document_unload_seed = timing;
    }

    pub(crate) fn take_previous_document_unload_seed(
        &mut self,
    ) -> Option<super::context::DocumentUnloadTiming> {
        self.document_requests
            .as_mut()
            .and_then(|context| Arc::make_mut(context).previous_document_unload_seed.take())
    }

    // Standalone clients must return their thread-affine lifetime owner; the
    // owner dereferences to this request-side handle for existing call sites.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::new_ret_no_self)]
    pub fn new(config: &FetchConfig) -> Result<ResourceRequestClientOwner> {
        Self::new_with_cookie_store(config, new_shared_browser_cookie_store())
    }

    pub(crate) fn resource_task_runner(&self) -> super::RendererResourceTaskRunner {
        self.resource_runtime.task_runner()
    }

    pub fn memory_cache_diagnostics(&self) -> SharedMemoryResourceCacheDiagnostics {
        self.resource_runtime.memory_cache_diagnostics()
    }

    pub fn resource_runtime_diagnostics(&self) -> BrowserResourceRuntimeDiagnostics {
        self.resource_runtime.diagnostics()
    }

    pub fn browser_resource_runtime(&self) -> BrowserResourceRuntime {
        self.resource_runtime.clone()
    }

    pub(crate) fn replace_browser_resource_runtime(
        &mut self,
        resource_runtime: BrowserResourceRuntime,
    ) {
        self.resource_runtime = resource_runtime;
    }

    pub fn disk_pool(&self) -> Option<DiskPool> {
        self.resource_runtime.disk_pool()
    }

    pub(crate) fn parkable_image_manager(
        &self,
        runner: &crate::network::RendererResourceTaskRunner,
    ) -> ParkableImageManager {
        self.resource_runtime
            .ensure_parkable_image_scheduler(runner);
        self.resource_runtime.parkable_image_manager()
    }

    pub fn shares_resource_runtime_with(&self, other: &Self) -> bool {
        self.resource_runtime
            .shares_state_with(&other.resource_runtime)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_with_cookie_store(
        config: &FetchConfig,
        cookie_store: SharedBrowserCookieStore,
    ) -> Result<ResourceRequestClientOwner> {
        let registration = BrowserResourceRuntimeOwner::try_new(config, cookie_store)?;
        let (resource_runtime_owner, binding) =
            BrowserResourceRuntimeOwnerRoot::try_new(registration)?;
        let client = Self::from_browser_resource_runtime(binding.current());
        Ok(ResourceRequestClientOwner {
            client,
            _resource_runtime_owner: resource_runtime_owner,
        })
    }

    pub fn from_browser_resource_runtime(resource_runtime: BrowserResourceRuntime) -> Self {
        Self::from_browser_resource_runtime_with_page_network_policy(
            resource_runtime,
            PageNetworkPolicy::default(),
        )
    }

    pub fn from_browser_resource_runtime_with_page_network_policy(
        resource_runtime: BrowserResourceRuntime,
        page_network_policy: PageNetworkPolicy,
    ) -> Self {
        Self {
            resource_runtime,
            page_network_policy,
            browser_site_context: None,
            context: RequestClientContext::Standalone,
            object_url_access_key: None,
            script_request_origin: None,
            document_requests: None,
        }
    }

    pub(crate) fn with_document_client_policy(
        mut self,
        policy: Arc<parking_lot::RwLock<SubresourcePolicyContext>>,
    ) -> Self {
        self.document_request_context_mut().client_security_policy =
            ClientSecurityPolicy::Document(policy);
        self
    }

    pub(crate) fn network_credentials_mode(
        &self,
        mode: moli_fetch::RequestMode,
        credentials: moli_fetch::RequestCredentialsMode,
    ) -> moli_fetch::RequestCredentialsMode {
        self.document_requests
            .as_deref()
            .map(DocumentRequestContext::security_policy)
            .unwrap_or_default()
            .network_credentials_mode(mode, credentials)
    }

    pub(crate) fn with_script_request_origin(mut self, origin: moli_url::WebOrigin) -> Self {
        self.script_request_origin = Some(Arc::new(origin));
        self
    }

    pub(crate) fn with_document_preloads(
        mut self,
        preloads: super::preloads::DocumentPreloads,
    ) -> Self {
        self.document_request_context_mut().preloads = preloads;
        self
    }

    pub(crate) fn with_new_document_cache_scope(mut self) -> Self {
        self.document_request_context_mut().document_cache_scope = Some(Arc::new(()));
        self
    }

    pub(crate) fn with_document_response_links(
        mut self,
        observer: super::context::DocumentResponseLinkObserver,
    ) -> Self {
        self.document_request_context_mut().response_links = Some(observer);
        self
    }

    pub(crate) fn without_document_response_links(mut self) -> Self {
        if let Some(context) = &mut self.document_requests {
            Arc::make_mut(context).response_links = None;
        }
        self
    }

    fn document_request_context_mut(&mut self) -> &mut DocumentRequestContext {
        Arc::make_mut(self.document_requests.get_or_insert_with(Default::default))
    }

    fn response_link_observer(
        &self,
        request: &Request,
        status: u16,
        headers: &[(String, Vec<u8>)],
    ) -> Option<super::context::DocumentResponseLinkObserver> {
        if !Self::response_link_eligible(request.request_mode, status, headers) {
            return None;
        }
        self.document_requests.as_ref()?.response_links.clone()
    }

    fn response_link_eligible(
        mode: moli_fetch::RequestMode,
        status: u16,
        headers: &[(String, Vec<u8>)],
    ) -> bool {
        // Main-resource hints belong to the committed destination Document,
        // never to the initiating Document's subresource authority.
        !(mode == moli_fetch::RequestMode::Navigate
            || (matches!(status, 301 | 302 | 303 | 307 | 308)
                && headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("location"))))
            && headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("link"))
    }

    fn observe_streaming_response_links(
        &self,
        request: &Request,
        response: StreamingRawResponse,
    ) -> StreamingRawResponse {
        let Some(observer) =
            self.response_link_observer(request, response.status, &response.headers)
        else {
            return response;
        };
        let head = response.head();
        let origin = request
            .request_origin()
            .or(self.script_request_origin.as_deref());
        let needs_prefix = origin.is_some_and(|origin| {
            crate::network_host::fetch_response_needs_orb_body_validation(
                origin,
                &head.final_url,
                &head.headers,
                request.request_mode,
            )
        });
        let request = crate::response_links::ResponseLinkRequestMetadata::from(request);
        response.with_body_prefix_observer(if needs_prefix { 1024 } else { 0 }, move |prefix| {
            observer.observe(
                &request,
                head,
                prefix,
                crate::response_links::ResponseLinkResponseSource::Network,
            );
        })
    }

    fn observe_buffered_response_links(&self, request: &Request, response: &RawResponse) {
        if let Some(observer) =
            self.response_link_observer(request, response.status, &response.headers)
        {
            let bytes = response.body_bytes();
            observer.observe(
                &crate::response_links::ResponseLinkRequestMetadata::from(request),
                response.head(),
                bytes[..bytes.len().min(1024)].to_vec(),
                crate::response_links::ResponseLinkResponseSource::Network,
            );
        }
    }

    fn observe_buffered_text_response_links(&self, request: &Request, response: &Response) {
        if let Some(observer) =
            self.response_link_observer(request, response.status, &response.headers)
        {
            let bytes = response.body_bytes();
            observer.observe(
                &crate::response_links::ResponseLinkRequestMetadata::from(request),
                response.head(),
                bytes[..bytes.len().min(1024)].to_vec(),
                crate::response_links::ResponseLinkResponseSource::Network,
            );
        }
    }

    pub(crate) fn observe_service_worker_response_links(
        &self,
        request: &Request,
        head: &ResponseHead,
    ) {
        if let Some(observer) = self.response_link_observer(request, head.status, &head.headers) {
            observer.observe(
                &crate::response_links::ResponseLinkRequestMetadata::from(request),
                head.clone(),
                Vec::new(),
                crate::response_links::ResponseLinkResponseSource::ServiceWorker,
            );
        }
    }

    pub(crate) fn can_consume_document_preload(&self, request: &Request) -> bool {
        self.document_requests
            .as_ref()
            .is_some_and(|context| context.preloads.can_consume(request))
    }

    // Looking up a Document response must not apply the transport's offline
    // policy: a miss can still be handled by a Service Worker. The request
    // entry points retain their normal policy and response validation.
    pub(crate) fn consume_document_preload(
        &self,
        request: &Request,
    ) -> Option<super::preloads::DocumentPreloadConsumer> {
        self.document_requests.as_ref()?.preloads.consume(request)
    }

    pub(crate) fn register_document_preload(
        &self,
        request: &Request,
    ) -> Option<super::preloads::DocumentPreloadProducer> {
        self.document_requests.as_ref()?.preloads.register(request)
    }

    pub(crate) fn register_document_preload_if_absent(
        &self,
        request: &Request,
    ) -> Option<super::preloads::DocumentPreloadProducer> {
        self.document_requests
            .as_ref()?
            .preloads
            .register_response_hint(request)
    }

    fn script_request_with_client_origin(&self, request: Request) -> Request {
        if request.request_origin().is_none()
            && let Some(origin) = &self.script_request_origin
        {
            request.with_request_origin(origin.as_ref().clone())
        } else {
            request
        }
    }

    /// Prepare an exact Document commit using proof from its navigation loader.
    /// Only the resulting active Document authority can consume file resources.
    pub fn for_committed_navigation(seed: &DocumentFetchContextSeed) -> Self {
        let mut client = Self::from_browser_resource_runtime_with_page_network_policy(
            seed.browser_resource_runtime(),
            seed.page_network_policy(),
        )
        .with_navigation_timing_seed(seed);
        client.context = RequestClientContext::Navigation {
            local_file_url: seed
                .loaded_local_file()
                .then(|| Arc::new(seed.final_url().clone())),
        };
        client
    }

    pub(super) fn commits_file_document(&self, url: &url::Url) -> bool {
        matches!(&self.context, RequestClientContext::Navigation { local_file_url: Some(expected) } if **expected == *url)
    }

    pub(super) fn with_document_authority(
        mut self,
        authority: &Arc<DocumentResourceLoaderAuthority>,
    ) -> Self {
        self.context = RequestClientContext::Document(Arc::downgrade(authority));
        self.object_url_access_key = None;
        self
    }

    pub(super) fn bind_object_url_access_key(&mut self, key: crate::blob::ObjectUrlAccessKey) {
        self.object_url_access_key = Some(Arc::new(key));
    }

    pub(crate) fn object_url_access_key(&self) -> Option<&crate::blob::ObjectUrlAccessKey> {
        self.object_url_access_key.as_deref()
    }

    pub(crate) fn object_url_body_and_type(&self, url: &url::Url) -> Option<(String, String)> {
        self.object_url_access_key()?.body_and_type(url.as_str())
    }

    pub(crate) fn is_document_bound(&self) -> bool {
        matches!(self.context, RequestClientContext::Document(_))
    }

    pub(super) fn document_resource_authority(
        &self,
    ) -> Result<Option<Arc<DocumentResourceLoaderAuthority>>> {
        let RequestClientContext::Document(authority) = &self.context else {
            return Ok(None);
        };
        let authority = authority
            .upgrade()
            .ok_or_else(|| anyhow!("net::ERR_ABORTED"))?;
        ensure!(authority.accepts_ordinary_loads(), "net::ERR_ABORTED");
        Ok(Some(authority))
    }

    pub(crate) fn has_document_file_access(&self) -> bool {
        if self.local_file_policy().blocks_host_file_access() {
            return false;
        }
        matches!(&self.context, RequestClientContext::Document(authority)
            if authority.upgrade().is_some_and(|authority| authority.allows_local_files()))
    }

    pub(crate) fn with_browser_site_context(
        mut self,
        browser_site_context: BrowserCookieFacadeContext,
    ) -> Self {
        self.browser_site_context = Some(Arc::new(browser_site_context));
        self
    }

    pub(crate) fn with_shared_browser_site_context(
        mut self,
        browser_site_context: Arc<BrowserCookieFacadeContext>,
    ) -> Self {
        self.browser_site_context = Some(browser_site_context);
        self
    }

    pub(crate) fn browser_site_context(&self) -> Option<&BrowserCookieFacadeContext> {
        self.browser_site_context.as_deref()
    }

    pub(crate) fn shared_browser_site_context(&self) -> Option<Arc<BrowserCookieFacadeContext>> {
        self.browser_site_context.clone()
    }

    pub(crate) fn network_events_enabled(&self) -> bool {
        self.page_network_policy.network_events.enabled()
    }

    pub(crate) fn with_network_event_subscription(
        mut self,
        subscription: super::NetworkEventSubscription,
    ) -> Self {
        self.page_network_policy.network_events = subscription;
        self
    }

    pub fn page_network_policy(&self) -> PageNetworkPolicy {
        self.page_network_policy.clone()
    }

    pub fn local_file_policy(&self) -> LocalFilePolicy {
        self.resource_runtime.client().local_file_policy()
    }

    pub(super) fn file_navigation_access(&self, request: &Request) -> LocalFileNavigationAccess {
        if !self.local_file_policy().blocks_host_file_access()
            && request.request_mode == RequestMode::Navigate
            && request.method == "GET"
            && request.redirect_count() == 0
            && request.local_file_navigation_access() == LocalFileNavigationAccess::BrowserGranted
        {
            LocalFileNavigationAccess::BrowserGranted
        } else {
            LocalFileNavigationAccess::Denied
        }
    }

    pub(crate) fn permits_file_script_read(&self, url: &url::Url) -> bool {
        url.scheme() == "file" && self.has_document_file_access() && self.web_security_disabled()
    }

    fn local_text_response(&self, request: &Request) -> Option<Result<Response>> {
        use crate::network_host::LocalUrlAccess;

        // History traversal can reload a top-level Blob document through the
        // browser's loader without an initiating document's resource client.
        let access = if request.request_mode == RequestMode::Navigate
            && request.navigation_destination()
                == moli_fetch::NavigationRequestDestination::Document
        {
            LocalUrlAccess::TopLevelNavigation
        } else {
            LocalUrlAccess::Resource(self.object_url_access_key())
        };
        access
            .resolve_with_headers(
                &request.url,
                &request.method,
                &request.request_headers.to_byte_strings(),
            )
            .map(|result| result.map_err(anyhow::Error::msg))
    }

    async fn fetch_file_stream(
        &self,
        request: Request,
        cancel: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        use BrowserRequestMetadata as Destination;
        let navigation =
            self.file_navigation_access(&request) == LocalFileNavigationAccess::BrowserGranted;
        let display_resource = matches!(
            request.browser_request_metadata(),
            Some(
                Destination::Image
                    | Destination::Style
                    | Destination::Script
                    | Destination::Font
                    | Destination::Audio
                    | Destination::Video
                    | Destination::TextTrack
            )
        );
        let resource = self.has_document_file_access()
            && request.request_mode != RequestMode::Navigate
            && request.method == "GET"
            && request.redirect_count() == 0
            && ((display_resource && request.request_mode == RequestMode::NoCors)
                || request.browser_request_metadata() == Some(Destination::Font)
                || self.permits_file_script_read(&request.url));
        ensure!(
            navigation || resource,
            "file URL is not accessible from this request"
        );
        self.resource_runtime
            .client()
            .fetch_authorized_file_stream(request.url, cancel)
            .await
    }

    /// Captures page request configuration for an owned operation. Headers,
    /// cache and blocked-URL policy stay fixed; network emulation stays live.
    pub fn frozen_request_client(&self) -> Self {
        Self {
            page_network_policy: self.page_network_policy.frozen_request_view(),
            document_requests: self
                .document_requests
                .as_ref()
                .map(DocumentRequestContext::frozen_request_view),
            ..self.clone()
        }
    }

    pub fn shares_page_network_policy_with(&self, other: &Self) -> bool {
        self.page_network_policy
            .shares_state_with(&other.page_network_policy)
    }

    pub fn shares_memory_cache_partition_with(&self, other: &Self) -> bool {
        self.page_network_policy
            .shares_memory_cache_partition_with(&other.page_network_policy)
    }

    /// Creates a target-owned adapter that shares only transport/cache state.
    pub fn fork_with_isolated_page_network_policy(&self) -> Self {
        Self::from_browser_resource_runtime_with_page_network_policy(
            self.resource_runtime.clone(),
            self.page_network_policy.isolated_copy(),
        )
    }

    /// Creates a Document-owned adapter inside this client's Page target.
    pub(crate) fn fork_with_isolated_document_network_policy(&self) -> Self {
        let mut client = Self::from_browser_resource_runtime_with_page_network_policy(
            self.resource_runtime.clone(),
            self.page_network_policy.isolated_same_page_copy(),
        );
        if matches!(self.context, RequestClientContext::Navigation { .. }) {
            client.context = self.context.clone();
        }
        // The new Document gets its own policy, while retaining the clock of
        // the navigation being committed. Committed Document clients have
        // already consumed this seed and cannot pass it to inherited children.
        if let Some(timing) = self
            .document_requests
            .as_ref()
            .and_then(|context| context.navigation_timing_seed.clone())
        {
            client.document_request_context_mut().navigation_timing_seed = Some(timing);
        }
        client
            .document_request_context_mut()
            .previous_document_unload_seed = self
            .document_requests
            .as_ref()
            .and_then(|context| context.previous_document_unload_seed.clone());
        client
    }

    /// Creates a Worker-owned adapter while retaining the creator Document's
    /// browser-site context for cookie and Fetch Metadata decisions.
    pub(crate) fn fork_with_isolated_worker_network_policy(&self) -> Self {
        let mut client = Self::from_browser_resource_runtime_with_page_network_policy(
            self.resource_runtime.clone(),
            self.page_network_policy.isolated_same_page_copy(),
        );
        client.browser_site_context = self.browser_site_context.clone();
        client
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn for_service_worker_target(
        &self,
        policy: &crate::network::ResourceInterceptionPolicy,
    ) -> Self {
        let mut client = Self::from_browser_resource_runtime_with_page_network_policy(
            self.resource_runtime.clone(),
            policy.0.clone(),
        );
        client.browser_site_context = self.browser_site_context.clone();
        client
    }

    pub(crate) fn fork_for_shared_worker_target(&self) -> Self {
        let mut client = self.fork_with_isolated_page_network_policy();
        client.browser_site_context = self.browser_site_context.clone();
        client
    }

    /// Materializes a text response at callers that require a buffered body.
    ///
    /// New renderer resource loads should prefer `fetch_text_stream()` or
    /// `fetch_text_stream_with_cancel()` so the HTTP cache and network body stay
    /// streaming until the current JS/Web API boundary requires text.
    pub async fn fetch(&self, request: Request) -> Result<Response> {
        self.fetch_with_optional_cancel(request, None).await
    }

    /// Materializes a raw response at callers that require a buffered body.
    ///
    /// Prefer `fetch_raw_stream_with_cancel()` when the caller can consume raw
    /// chunks or pass them into another streaming boundary.
    pub async fn fetch_raw(&self, request: Request) -> Result<RawResponse> {
        let request = self.apply_network_policy(request)?;
        if request.url.scheme() == "file" {
            return self
                .fetch_file_stream(request, FetchCancelHandle::new())
                .await?
                .into_materialized_raw_response()
                .await;
        }
        let response = self
            .resource_runtime
            .client()
            .fetch_raw(request.clone())
            .await?;
        self.observe_buffered_response_links(&request, &response);
        Ok(response)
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
        let request = self.apply_observed_network_policy(request)?;
        if request.url.scheme() == "file" {
            let response = self
                .fetch_file_stream(request, cancel_handle)
                .await?
                .into_materialized_raw_response()
                .await?;
            return Ok(NetworkFetchResult::without_request_observation(response));
        }
        let observed = self
            .resource_runtime
            .client()
            .fetch_raw_with_cancel_and_network_metadata(request.clone(), cancel_handle)
            .await?;
        let (response, journal) = observed.into_parts_with_observation_journal();
        self.observe_buffered_response_links(&request, &response);
        Ok(NetworkFetchResult::with_observation_journal(
            response, journal,
        ))
    }

    pub async fn fetch_raw_stream_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        let request = self.apply_network_policy(request)?;
        self.fetch_raw_stream_with_cancel_after_policy(request, cancel_handle)
            .await
    }

    pub async fn fetch_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<Response> {
        self.fetch_with_optional_cancel(request, Some(cancel_handle))
            .await
    }

    pub async fn fetch_text_stream(&self, request: Request) -> Result<Response> {
        self.fetch_text_stream_with_cancel(request, FetchCancelHandle::new())
            .await
    }

    /// Fetches a browser resource for a consumer that requires a CORS-accepted
    /// response. Checks streaming responses before collecting the body and
    /// checks shared script responses for every consumer, including cache hits.
    pub(crate) async fn fetch_browser_resource_text(
        &self,
        request: impl Into<super::ResourceTextRequest>,
        cancel: Option<FetchCancelHandle>,
    ) -> Result<(Response, bool)> {
        let super::ResourceTextRequest {
            request,
            blob_resource,
        } = request.into();
        let cancel = cancel.unwrap_or_default();
        let origin = request.browser_origin()?;
        let cors_origin = (request.request_mode == RequestMode::Cors
            && !self.web_security_disabled())
        .then(|| origin.clone());
        let credentials_mode = request.credentials_mode;
        let use_script_cache =
            request.browser_request_metadata() == Some(BrowserRequestMetadata::Script);

        if blob_resource.is_none()
            && !use_script_cache
            && let Some(origin) = &cors_origin
            && request.transport_follows_redirects()
            && !request.auth_requires_buffered_transport()
        {
            let response = self.fetch_raw_stream_with_cancel(request, cancel).await?;
            validate_cors_response_chain(origin, &response.head(), credentials_mode, false)
                .map_err(anyhow::Error::msg)?;
            return collect_streaming_raw_response_as_text(response)
                .await
                .map(|response| (response, false));
        }

        let (response, reused_in_document) = if let Some(resource) = blob_resource {
            let request = self.apply_observed_network_policy(request)?;
            let headers = request.request_headers.to_byte_strings();
            let response = tokio::select! {
                () = cancel.cancelled() => return Err(anyhow!("net::ERR_ABORTED")),
                result = resource.response(&request.url, &request.method, &headers) => {
                    result.context("Blob URL changed after request preparation")??
                }
            };
            (response, false)
        } else if use_script_cache {
            self.fetch_script_text_with_document_reuse(request, cancel)
                .await?
        } else {
            (
                self.fetch_text_stream_with_cancel(request, cancel).await?,
                false,
            )
        };
        if let Some(origin) = &cors_origin {
            validate_cors_response_chain(origin, &response.head(), credentials_mode, false)
                .map_err(anyhow::Error::msg)?;
        }
        Ok((response, reused_in_document))
    }

    pub async fn fetch_text_stream_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<Response> {
        let request = self.apply_network_policy(request)?;
        self.fetch_text_stream_with_cancel_after_policy(request, cancel_handle)
            .await
    }

    pub(crate) async fn fetch_document_resource_text_stream(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<(Response, bool)> {
        let request = self.apply_network_policy(request)?;
        self.fetch_text_stream_with_document_scope(
            request,
            cancel_handle,
            self.document_cache_scope(),
            None::<fn()>,
        )
        .await
    }

    fn document_cache_scope(&self) -> Option<Weak<()>> {
        self.document_requests
            .as_ref()
            .and_then(|context| context.document_cache_scope.as_ref())
            .map(Arc::downgrade)
    }

    pub(crate) async fn fetch_text_stream_with_network_metadata(
        &self,
        request: Request,
    ) -> Result<NetworkFetchResult<Response>> {
        self.fetch_text_stream_with_cancel_and_network_metadata(request, FetchCancelHandle::new())
            .await
    }

    pub(crate) async fn fetch_text_stream_with_cancel_and_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<Response>> {
        let request = self.apply_observed_network_policy(request)?;
        if request.url.scheme() != "file"
            && (request.auth_requires_buffered_transport()
                || (!request.transport_follows_redirects()
                    && request.redirect_mode() != moli_fetch::RequestRedirectMode::Error))
        {
            let observed = self
                .resource_runtime
                .client()
                .fetch_with_cancel_and_network_metadata(request.clone(), cancel_handle)
                .await?;
            let (response, journal) = observed.into_parts_with_observation_journal();
            self.observe_buffered_text_response_links(&request, &response);
            return Ok(NetworkFetchResult::with_observation_journal(
                response, journal,
            ));
        }

        let (observed, _) = self
            .fetch_raw_stream_after_policy(request, cancel_handle, true, None)
            .await?;
        let (response, observation_journal) = observed.into_parts_with_observation_journal();
        let response = collect_streaming_raw_response_as_text(response.payload).await?;
        Ok(NetworkFetchResult::with_observation_journal(
            response,
            observation_journal,
        ))
    }

    #[cfg(test)]
    pub(crate) fn fetch_cacheable_script_text_stream(
        &self,
        request: Request,
    ) -> impl std::future::Future<Output = Result<Response>> + '_ {
        self.fetch_cacheable_script_text_stream_with_cancel(request, FetchCancelHandle::new())
    }

    pub(crate) async fn fetch_cacheable_script_text_stream_with_cancel(
        &self,
        request: Request,
        cancel: FetchCancelHandle,
    ) -> Result<Response> {
        self.fetch_script_text_with_document_reuse(request, cancel)
            .await
            .map(|(response, _)| response)
    }

    async fn fetch_script_text_with_document_reuse(
        &self,
        mut request: Request,
        cancel: FetchCancelHandle,
    ) -> Result<(Response, bool)> {
        request
            .browser_request_metadata
            .get_or_insert(moli_fetch::BrowserRequestMetadata::Script);
        let request = self.apply_network_policy(self.script_request_with_client_origin(request))?;
        if let Some(preload) = self.consume_document_preload(&request) {
            return preload
                .response()
                .await
                .map(|preload| (preload.response.into(), false))
                .map_err(|error| super::preloads::ConsumedPreloadError(error).into());
        }
        if let Some(result) = self.local_text_response(&request) {
            return result.map(|response| (response, false));
        }
        let timing_enabled = moli_trace::cdp_nav_timing_enabled();
        let timing_url = timing_enabled.then(|| request.url.to_string());
        if !script_text_request_is_memory_cacheable(&request) {
            let started = timing_enabled.then(Instant::now);
            if let Some(url) = timing_url.as_deref() {
                tracing::info!(
                    target: "moli_cdp_nav_timing",
                    url,
                    cacheable = false,
                    cache_role = "direct",
                    stage = "script_text_request_start",
                );
            }
            let result = self
                .fetch_script_text_stream_with_cancel_after_policy(request, cancel, None)
                .await;
            if let (Some(started), Some(url)) = (started, timing_url.as_deref()) {
                let status = result.as_ref().ok().map(|response| response.status);
                tracing::info!(
                    target: "moli_cdp_nav_timing",
                    url,
                    cacheable = false,
                    cache_role = "direct",
                    status,
                    ok = result.is_ok(),
                    elapsed_ms = started.elapsed().as_millis(),
                    stage = "script_text_request_done",
                );
            }
            return result.map(|response| (response, false));
        }

        let (key, lookup) = self.lookup_cached_script_text(&request, "script_text_cache_lookup");

        let subscription = match lookup {
            ScriptTextCacheLookup::Owner(subscription) => subscription,
            ScriptTextCacheLookup::PendingWaiter(subscription) => {
                let started = timing_enabled.then(Instant::now);
                if let Some(url) = timing_url.as_deref() {
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url,
                        cacheable = true,
                        cache_role = "waiter",
                        stage = "script_text_cache_wait_start",
                    );
                }
                let result = subscription
                    .wait()
                    .await
                    .and_then(|response| script_response_for_cache_consumer(&request, response))
                    .map_err(anyhow::Error::msg);
                if let (Some(started), Some(url)) = (started, timing_url.as_deref()) {
                    let status = result.as_ref().ok().map(|response| response.status);
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url,
                        cacheable = true,
                        cache_role = "waiter",
                        status,
                        ok = result.is_ok(),
                        elapsed_ms = started.elapsed().as_millis(),
                        stage = "script_text_cache_wait_done",
                    );
                }
                return result.map(|response| (response, false));
            }
            ScriptTextCacheLookup::CompletedHit(result) => {
                let result = result
                    .map(response_with_memory_cache_hit)
                    .and_then(|response| script_response_for_cache_consumer(&request, response))
                    .map_err(anyhow::Error::msg);
                if let Some(url) = timing_url.as_deref() {
                    let status = result.as_ref().ok().map(|response| response.status);
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url,
                        cacheable = true,
                        cache_role = "hit",
                        status,
                        ok = result.is_ok(),
                        stage = "script_text_cache_hit",
                    );
                }
                return result.map(|response| (response, false));
            }
        };

        let started = timing_enabled.then(Instant::now);
        if let Some(url) = timing_url.as_deref() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url,
                cacheable = true,
                cache_role = "owner",
                stage = "script_text_request_start",
            );
        }
        let cache_request = request.clone();
        let load = Arc::clone(subscription.load());
        let on_response_start = move || load.notify_response_started();
        let fetched = if is_no_cors_script_preload(&request) {
            self.fetch_text_stream_with_document_scope(
                request,
                cancel,
                self.document_cache_scope(),
                Some(on_response_start),
            )
            .await
        } else {
            self.fetch_script_text_stream_with_cancel_after_policy(
                request,
                cancel,
                Some(Box::new(on_response_start)),
            )
            .await
            .map(|response| (response, false))
        };
        let (result, reused_in_document) = match fetched {
            Ok((response, reused)) => (Ok(response), reused),
            Err(error) => (Err(format!("{error:#}")), false),
        };
        if let (Some(started), Some(url)) = (started, timing_url.as_deref()) {
            let status = result.as_ref().ok().map(|response| response.status);
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url,
                cacheable = true,
                cache_role = "owner",
                status,
                ok = result.is_ok(),
                elapsed_ms = started.elapsed().as_millis(),
                stage = "script_text_request_done",
            );
        }
        self.complete_cached_script_text_load(
            &key,
            subscription.load(),
            &cache_request,
            result.clone(),
        );
        result
            .map(|response| (response, reused_in_document))
            .map_err(anyhow::Error::msg)
    }

    pub(crate) async fn fetch_cacheable_script_text_stream_with_load(
        &self,
        request: Request,
        resource_load: loads::ResourceLoadLease,
        cancel: FetchCancelHandle,
    ) -> Result<Response> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let execution = ScriptTextLoadExecution::Context(resource_load.task_runner());
        self.fetch_cacheable_script_text_callback_inner(
            request,
            resource_load,
            None,
            execution,
            cancel,
            move |result| {
                let _ = tx.send(result);
            },
        )?;
        rx.await
            .map_err(|_| anyhow!("script load completion channel closed"))?
    }

    pub(crate) fn fetch_cacheable_script_text_callback_with_load<F>(
        &self,
        request: Request,
        resource_load: loads::ResourceLoadLease,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        let execution = ScriptTextLoadExecution::Context(resource_load.task_runner());
        self.fetch_cacheable_script_text_callback_inner(
            request,
            resource_load,
            None,
            execution,
            FetchCancelHandle::new(),
            callback,
        )
    }

    fn fetch_cacheable_script_text_callback_inner<F>(
        &self,
        mut request: Request,
        resource_load: loads::ResourceLoadLease,
        response_start: Option<ScriptResponseStartCallback>,
        execution: ScriptTextLoadExecution,
        cancel: FetchCancelHandle,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        request
            .browser_request_metadata
            .get_or_insert(moli_fetch::BrowserRequestMetadata::Script);
        let request = self.apply_network_policy(self.script_request_with_client_origin(request))?;
        if let Some(preload) = self.consume_document_preload(&request) {
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
            resource_load.attach_consumer_cancel(move || {
                let _ = cancel_tx.send(());
            });
            return execution.dispatch(async move {
                tokio::select! {
                    result = preload.response() => result.map(|preload| preload.response.into()).map_err(|error| super::preloads::ConsumedPreloadError(error).into()),
                    _ = cancel_rx => Err(super::preloads::ConsumedPreloadError("preload consumer cancelled".to_owned()).into()),
                }
            }, move |result| {
                if result.is_ok() && let Some(response_start) = response_start {
                    response_start();
                }
                resource_load.finish();
                callback(result);
            });
        }
        if let Some(result) = self.local_text_response(&request) {
            return execution.dispatch(async move { result }, move |result| {
                if result.is_ok()
                    && let Some(response_start) = response_start
                {
                    response_start();
                }
                callback(result);
            });
        }
        let timing_enabled = moli_trace::cdp_nav_timing_enabled();
        let timing_url = timing_enabled.then(|| request.url.to_string());
        if !script_text_request_is_memory_cacheable(&request) {
            let started = timing_enabled.then(Instant::now);
            if let Some(url) = timing_url.as_deref() {
                tracing::info!(
                    target: "moli_cdp_nav_timing",
                    url,
                    cacheable = false,
                    cache_role = "direct-callback",
                    stage = "script_text_request_start",
                );
            }
            resource_load.attach_cancel_handle(cancel.clone());
            let started_fetch = self.fetch_script_text_callback_with_cancel_after_policy(
                request,
                cancel,
                execution,
                response_start,
                move |result| {
                    if let (Some(started), Some(url)) = (started, timing_url.as_deref()) {
                        let status = result.as_ref().ok().map(|response| response.status);
                        tracing::info!(
                            target: "moli_cdp_nav_timing",
                            url,
                            cacheable = false,
                            cache_role = "direct-callback",
                            status,
                            ok = result.is_ok(),
                            elapsed_ms = started.elapsed().as_millis(),
                            stage = "script_text_request_done",
                        );
                    }
                    callback(result);
                },
            );
            return started_fetch;
        }

        let (key, lookup) =
            self.lookup_cached_script_text(&request, "script_text_cache_lookup_callback");

        let (subscription, owns_transport) = match lookup {
            ScriptTextCacheLookup::Owner(subscription) => (subscription, true),
            ScriptTextCacheLookup::PendingWaiter(subscription) => (subscription, false),
            ScriptTextCacheLookup::CompletedHit(result) => {
                let result = result
                    .map(response_with_memory_cache_hit)
                    .and_then(|response| script_response_for_cache_consumer(&request, response))
                    .map_err(anyhow::Error::msg);
                if let Some(url) = timing_url.as_deref() {
                    let status = result.as_ref().ok().map(|response| response.status);
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url,
                        cacheable = true,
                        cache_role = "hit-callback",
                        status,
                        ok = result.is_ok(),
                        stage = "script_text_cache_hit",
                    );
                }
                if result.is_ok()
                    && let Some(response_start) = response_start
                {
                    response_start();
                }
                callback(result);
                return Ok(());
            }
        };

        let cache_role = if owns_transport {
            "owner-callback"
        } else {
            "waiter-callback"
        };
        let started = timing_enabled.then(Instant::now);
        if let Some(url) = timing_url.as_deref() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url,
                cacheable = true,
                cache_role,
                stage = "script_text_cache_wait_start",
            );
        }
        let callback_timing_url = timing_url.clone();
        let consumer_request = (!owns_transport).then(|| request.clone());
        let completion: Box<dyn FnOnce(std::result::Result<Response, String>) + Send> =
            Box::new(move |result| {
                let result = result.and_then(|response| match &consumer_request {
                    Some(request) => script_response_for_cache_consumer(request, response),
                    None => Ok(response),
                });
                if let (Some(started), Some(url)) = (started, callback_timing_url.as_deref()) {
                    let status = result.as_ref().ok().map(|response| response.status);
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url,
                        cacheable = true,
                        cache_role,
                        status,
                        ok = result.is_ok(),
                        elapsed_ms = started.elapsed().as_millis(),
                        stage = "script_text_cache_wait_done",
                    );
                }
                callback(result.map_err(anyhow::Error::msg));
            });
        let load = Arc::clone(subscription.load());
        let consumer = subscription.wait_callback_with_response_start(completion, response_start);
        if let Some(consumer) = consumer {
            resource_load.attach_consumer_cancel(move || consumer.cancel());
        }
        if !owns_transport {
            return Ok(());
        }

        if let Some(url) = timing_url.as_deref() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url,
                cacheable = true,
                cache_role = "owner-callback",
                stage = "script_text_request_start",
            );
        }
        let request_client = self.clone();
        let owner_load = Arc::clone(&load);
        let cache_request = request.clone();
        let callback_cache_request = cache_request.clone();
        let callback_key = key.clone();
        load.attach_transport_cancel(cancel.clone());
        let header_load = Arc::clone(&load);
        if let Err(error) = self.fetch_script_text_callback_with_cancel_after_policy(
            request,
            cancel,
            execution,
            Some(Box::new(move || header_load.notify_response_started())),
            move |result| {
                let result = result.map_err(|error| format!("{error:#}"));
                request_client.complete_cached_script_text_load(
                    &callback_key,
                    &owner_load,
                    &callback_cache_request,
                    result,
                );
            },
        ) {
            let result = Err(format!("{error:#}"));
            self.complete_cached_script_text_load(&key, &load, &cache_request, result);
        }
        Ok(())
    }

    fn lookup_cached_script_text(
        &self,
        request: &Request,
        stage: &'static str,
    ) -> (ScriptTextCacheKey, ScriptTextCacheLookup) {
        let page_cache_partition_id = self.page_network_policy.memory_cache_partition_id();
        if moli_trace::cdp_nav_timing_enabled() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url = %request.url,
                cacheable = true,
                page_cache_partition_id,
                credentials_mode = request.credentials_mode.as_ref(),
                cookie_context = ?request.cookie_context,
                stage,
            );
        }
        let key = script_text_cache_key(request).for_page_cache_partition(page_cache_partition_id);
        let mut cache = self.resource_runtime.memory_cache().lock();
        let lookup = if request.effective_cache_mode().allows_memory_cache_lookup() {
            cache.lookup_script_text(key.clone())
        } else {
            cache.replace_script_text(key.clone())
        };
        (key, lookup)
    }

    fn complete_cached_script_text_load(
        &self,
        key: &ScriptTextCacheKey,
        load: &SharedScriptTextLoad,
        request: &Request,
        result: std::result::Result<Response, String>,
    ) {
        self.resource_runtime
            .memory_cache()
            .lock()
            .complete_script_text(key, load, request, &result);
        // Callbacks may reenter this cache. Its mutex must be released first.
        load.finish(result);
    }

    async fn fetch_script_text_stream_with_cancel_after_policy(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        response_start: Option<ScriptResponseStartCallback>,
    ) -> Result<Response> {
        if request.request_mode == moli_fetch::RequestMode::Cors
            && request.request_origin().is_some()
        {
            return crate::network_host::fetch_cors_script_text(
                self,
                request,
                cancel_handle,
                response_start,
            )
            .await
            .map_err(anyhow::Error::msg);
        }
        match response_start {
            Some(response_start) => {
                self.fetch_text_stream_with_response_start_after_policy(
                    request,
                    cancel_handle,
                    response_start,
                )
                .await
            }
            None => {
                self.fetch_text_stream_with_cancel_after_policy(request, cancel_handle)
                    .await
            }
        }
    }

    fn fetch_script_text_callback_with_cancel_after_policy<F>(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        execution: ScriptTextLoadExecution,
        response_start: Option<ScriptResponseStartCallback>,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        let client = self.clone();
        execution.dispatch(
            async move {
                client
                    .fetch_script_text_stream_with_cancel_after_policy(
                        request,
                        cancel_handle,
                        response_start,
                    )
                    .await
            },
            callback,
        )
    }

    async fn fetch_text_stream_with_response_start_after_policy(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        on_response_start: impl FnOnce() + Send,
    ) -> Result<Response> {
        self.fetch_text_stream_with_document_scope(
            request,
            cancel_handle,
            None,
            Some(on_response_start),
        )
        .await
        .map(|(response, _)| response)
    }

    async fn fetch_text_stream_with_cancel_after_policy(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<Response> {
        self.fetch_text_stream_with_document_scope(request, cancel_handle, None, None::<fn()>)
            .await
            .map(|(response, _)| response)
    }

    async fn fetch_text_stream_with_document_scope(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        document: Option<Weak<()>>,
        on_response_start: Option<impl FnOnce() + Send>,
    ) -> Result<(Response, bool)> {
        if request.url.scheme() != "file"
            && (request.auth_requires_buffered_transport()
                || (!request.transport_follows_redirects()
                    && request.redirect_mode() != moli_fetch::RequestRedirectMode::Error))
        {
            // Challenge-response schemes still need libcurl's buffered auth
            // retry behavior until the streaming collector models
            // intermediate authentication challenges explicitly. Manual
            // redirect callers need the intermediate 3xx response before raw
            // streaming starts. Error-mode script fetches can use the raw
            // stream and its HTTP cache; their caller rejects any 3xx status.
            let response = self
                .resource_runtime
                .client()
                .fetch_with_cancel(request.clone(), cancel_handle)
                .await?;
            self.observe_buffered_text_response_links(&request, &response);
            return Ok((response, false));
        }

        let (observed, reused) = self
            .fetch_raw_stream_after_policy(request, cancel_handle, false, document)
            .await?;
        if let Some(on_response_start) = on_response_start {
            on_response_start();
        }
        let response =
            collect_streaming_raw_response_as_text(observed.into_response().payload).await?;
        Ok((response, reused))
    }

    fn fetch_text_callback_with_cancel_after_policy<F>(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        if request.url.scheme() == "file" {
            let client = self.clone();
            self.resource_task_runner().spawn(async move {
                let result = client
                    .fetch_text_stream_with_cancel_after_policy(request, cancel_handle)
                    .await;
                callback(result);
            });
            return Ok(());
        }
        if let Some(result) = self.local_text_response(&request) {
            callback(result);
            return Ok(());
        }
        let observer = self
            .document_requests
            .as_ref()
            .and_then(|context| context.response_links.clone());
        let Some(observer) =
            observer.filter(|_| request.request_mode != moli_fetch::RequestMode::Navigate)
        else {
            return self.resource_runtime.client().fetch_with_cancel_callback(
                request,
                cancel_handle,
                callback,
            );
        };
        let hint_request = crate::response_links::ResponseLinkRequestMetadata::from(&request);
        self.resource_runtime.client().fetch_with_cancel_callback(
            request,
            cancel_handle,
            move |result| {
                if let Ok(response) = &result
                    && Self::response_link_eligible(
                        hint_request.mode,
                        response.status,
                        &response.headers,
                    )
                {
                    let bytes = response.body_bytes();
                    observer.observe(
                        &hint_request,
                        response.head(),
                        bytes[..bytes.len().min(1024)].to_vec(),
                        crate::response_links::ResponseLinkResponseSource::Network,
                    );
                }
                callback(result);
            },
        )
    }

    async fn fetch_raw_stream_with_cancel_after_policy(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        self.fetch_raw_stream_after_policy(request, cancel_handle, false, None)
            .await
            .map(|(observed, _)| observed.into_response().payload)
    }

    async fn fetch_raw_stream_after_policy(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        observe_network: bool,
        document: Option<Weak<()>>,
    ) -> Result<(NetworkFetchResult<Resource<StreamingRawResponse>>, bool)> {
        if request.url.scheme() == "file" {
            let response = self.fetch_file_stream(request, cancel_handle).await?;
            return Ok((
                NetworkFetchResult::without_request_observation(Resource::uncached(response)),
                false,
            ));
        }
        if let Some(response) = self.local_text_response(&request) {
            let response = streaming_raw_response_from_local_response(response?);
            return Ok((
                NetworkFetchResult::without_request_observation(Resource::uncached(response)),
                false,
            ));
        }

        let cache_request_headers = self
            .resource_runtime
            .client()
            .cache_request_headers(&request);
        let cache_only =
            HttpCacheRequestPolicy::from_headers(&cache_request_headers).only_if_cached;
        // A partition's HTTP cache must see updates from every page. Standalone
        // clients without that store still need the in-memory Fetch/XHR cache.
        let use_http_cache = matches!(
            request.browser_request_metadata(),
            Some(BrowserRequestMetadata::Fetch | BrowserRequestMetadata::Xhr)
        ) && self.resource_runtime.client().has_http_cache();
        let cache_key = if use_http_cache {
            None
        } else {
            raw_subresource_memory_cache_key(&request, &cache_request_headers).map(|key| {
                key.for_page_cache_partition(self.page_network_policy.memory_cache_partition_id())
            })
        };
        let (lookup, cache_write) = if let Some(cache_key) = &cache_key {
            let mut cache = self.resource_runtime.memory_cache().lock();
            let lookup = cache.lookup_raw_subresource(
                cache_key,
                &request,
                &cache_request_headers,
                document.as_ref(),
            );
            let write = (!matches!(lookup, Some(RawSubresourceCacheLookup::Local { .. })))
                .then(|| cache.raw_cache_write_token(cache_key));
            (lookup, write)
        } else {
            (None, None)
        };
        let mut network_request = request.clone();
        let cached = match lookup {
            Some(RawSubresourceCacheLookup::Local {
                response: cached,
                expires_at_unix_ms,
                reused_in_document,
            }) => {
                if let Some(expires_at) = expires_at_unix_ms {
                    self.resource_runtime.client().observe_cached_response(
                        &request,
                        &cached.payload,
                        expires_at,
                    );
                }
                let response = cached.map(streaming_raw_response_from_cached_subresource);
                response.payload.share_response_progress(&cancel_handle);
                return Ok((
                    NetworkFetchResult::without_request_observation(response),
                    reused_in_document,
                ));
            }
            Some(RawSubresourceCacheLookup::Revalidate(cached)) => {
                let validators = validation_headers_from_headers(&cached.payload.headers);
                if validators.is_empty() {
                    None
                } else {
                    // This runs after browser policy and CORS preflight. These
                    // are cache-owned fields, not author request headers.
                    network_request = network_request.with_cache_validation_headers(
                        moli_fetch::RequestHeaders::from_bytes(validators),
                    );
                    Some(cached)
                }
            }
            None => None,
        };

        let observed = if observe_network {
            self.resource_runtime
                .client()
                .fetch_raw_stream_with_cancel_and_network_metadata(
                    network_request,
                    cancel_handle.clone(),
                )
                .await?
        } else {
            NetworkFetchResult::without_request_observation(
                self.resource_runtime
                    .client()
                    .fetch_raw_stream_with_cancel(network_request, cancel_handle.clone())
                    .await?,
            )
        };
        let (response, observation_journal) = observed.into_parts_with_observation_journal();
        let mut response = response.with_lifetime_lease(self.resource_runtime.clone());
        if cache_only && response.status == 504 {
            // The transport checked its disk cache before producing this
            // local miss. It must not evict any retained memory variant.
            return Ok((
                NetworkFetchResult::with_observation_journal(
                    Resource::uncached(response),
                    observation_journal,
                ),
                false,
            ));
        }
        if response.status == 304
            && (!response.redirected || !request.transport_follows_redirects())
            && response.final_url == request.url
            && let Some(cached) = cached
        {
            // Complete the real 304 transfer before exposing the retained
            // body. Its timing and observation journal remain the wire facts;
            // only the consumer's representation status and body are reused.
            response.finish().await?;
            let mut head = cached.payload.head();
            head.headers = merge_not_modified_headers(&cached.payload.headers, &response.headers);
            head.from_cache = true;
            head.cache_state = moli_fetch::ResponseCacheState::Validated;
            head.request_cookie_report = response.request_cookie_report.clone();
            head.cookie_set_reports = response.cookie_set_reports.clone();
            head.network_metadata = response.network_metadata.clone();
            if let Some(sizes) = cached.payload.body_sizes() {
                cancel_handle.set_response_body_sizes(sizes);
            }
            let merged =
                RawResponse::from_head_and_body(head.clone(), cached.payload.clone_body_bytes())
                    .with_body_sizes(cached.payload.body_sizes());
            if let (Some(cache_key), Some(cache_write)) = (cache_key, cache_write)
                && let Some(lifetime) = raw_subresource_memory_cache_lifetime(
                    &request,
                    &merged.head(),
                    document.is_some(),
                )
            {
                let mut cache = self.resource_runtime.memory_cache().lock();
                if cache_write.load(Ordering::Relaxed) {
                    cache.insert_raw_subresource(
                        cache_key,
                        Resource {
                            payload: merged,
                            image_decode: cached.image_decode.clone(),
                        },
                        lifetime,
                        &cache_request_headers,
                        document,
                    );
                }
            }
            let completed = StreamingRawResponse::from_materialized_body(
                head,
                cached.payload.clone_body_bytes(),
                cached.payload.body_sizes(),
            )
            .with_network_request_extra_info(response.network_request_extra_info().cloned());
            response.share_response_progress(&completed.cancellation_handle());
            let completed = self.observe_streaming_response_links(&request, completed);
            return Ok((
                NetworkFetchResult::with_observation_journal(
                    Resource {
                        payload: completed,
                        image_decode: cached.image_decode,
                    },
                    observation_journal,
                ),
                false,
            ));
        }
        let response = self.observe_streaming_response_links(&request, response);
        // A navigation may consume a completed document prefetch. It does not
        // produce speculative entries or acquire a cache tee's body task on a
        // miss. In particular, standalone navigation keeps its streaming owner.
        let cache_key = cache_key.filter(|key| key.allows_response_store(&request));
        let response = if let (Some(cache_key), Some(cache_write)) = (cache_key, cache_write) {
            self.tee_raw_subresource_response_for_memory_cache(
                request,
                cache_key,
                cache_write,
                response,
                document,
            )
        } else {
            Resource::uncached(response)
        };
        Ok((
            NetworkFetchResult::with_observation_journal(response, observation_journal),
            false,
        ))
    }

    pub async fn fetch_raw_stream_with_cancel_and_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<StreamingRawResponse>> {
        let request = self.apply_observed_network_policy(request)?;
        let (observed, _) = self
            .fetch_raw_stream_after_policy(request, cancel_handle, true, None)
            .await?;
        Ok(observed.map_response(Resource::into_inner))
    }

    pub(crate) async fn fetch_resource_with_network_metadata(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<NetworkFetchResult<Resource<StreamingRawResponse>>> {
        let request = self.apply_observed_network_policy(request)?;
        self.fetch_raw_stream_after_policy(request, cancel_handle, true, None)
            .await
            .map(|(observed, _)| observed)
    }

    fn tee_raw_subresource_response_for_memory_cache(
        &self,
        request: Request,
        cache_key: RawSubresourceCacheKey,
        cache_write: Arc<AtomicBool>,
        response: StreamingRawResponse,
        document: Option<Weak<()>>,
    ) -> Resource<StreamingRawResponse> {
        self.tee_raw_subresource_response_for_memory_cache_with_body_eof_observer(
            request,
            cache_key,
            cache_write,
            response,
            document,
            None,
        )
    }

    fn tee_raw_subresource_response_for_memory_cache_with_body_eof_observer(
        &self,
        request: Request,
        cache_key: RawSubresourceCacheKey,
        cache_write: Arc<AtomicBool>,
        mut response: StreamingRawResponse,
        document: Option<Weak<()>>,
        mut body_eof_observer: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Resource<StreamingRawResponse> {
        let head = response.head();
        let mut cache_head = head.clone();
        if !request.transport_follows_redirects() {
            // The caller reconstructs the URL list from the individual
            // responses. Cache the representation for this hop.
            cache_head.redirected = false;
            cache_head.redirect_chain.clear();
        }
        let lifetime =
            raw_subresource_memory_cache_lifetime(&request, &cache_head, document.is_some());
        let image_decode = (lifetime.is_some()
            && request.resource_type == moli_fetch::RequestResourceType::Image)
            .then(SharedImageDecode::default);
        let cached_decode = image_decode.clone();
        let cache_request_headers = self
            .resource_runtime
            .client()
            .cache_request_headers(&request);
        let (body_tx, body_rx) = tokio::sync::mpsc::channel(8);
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        let resource_runtime = self.resource_runtime.clone();
        let backing = response.body_backing().cloned();
        let outward_cancel = response.cancellation_handle().child_for_subrequest();
        response.share_response_progress(&outward_cancel);
        tokio::spawn(async move {
            let limit = resource_runtime
                .memory_cache()
                .lock()
                .raw_body_bytes_limit();
            let mut body = lifetime.as_ref().map(|_| Vec::new());
            let completion = 'forwarding: {
                loop {
                    let chunk = tokio::select! {
                        // Dropping the outward response closes this sender's
                        // receiver. Win that cancellation boundary even when the
                        // upstream transfer has stalled between body chunks.
                        _ = body_tx.closed() => break 'forwarding None,
                        chunk = response.next_chunk() => chunk,
                    };
                    let Some(chunk) = chunk else {
                        if let Some(observer) = body_eof_observer.take() {
                            let _ = observer.send(());
                        }
                        break;
                    };
                    if let Some(buffer) = body.as_mut() {
                        if buffer.len().saturating_add(chunk.len()) <= limit {
                            buffer.extend_from_slice(&chunk);
                        } else {
                            body = None;
                        }
                    }
                    if body_tx.send(chunk).await.is_err() {
                        break 'forwarding None;
                    }
                }
                let terminal = tokio::select! {
                    // Body EOF and terminal transfer completion are separate
                    // boundaries. If the outward response is discarded in that
                    // interval, do not keep the exact runtime lease alive while
                    // waiting for an upstream completion that may never arrive.
                    _ = body_tx.closed() => break 'forwarding None,
                    completion = response.finish() => completion,
                };
                Some(terminal)
            };

            if completion.as_ref().is_some_and(Result::is_ok) {
                let mut cache = resource_runtime.memory_cache().lock();
                if cache_write.load(Ordering::Relaxed) {
                    if let (Some(lifetime), Some(bytes)) = (lifetime, body) {
                        let materialized = RawResponse::from_head_and_body(cache_head, bytes)
                            .with_body_sizes(response.response_timing().body_sizes());
                        cache.insert_raw_subresource(
                            cache_key,
                            Resource {
                                payload: materialized,
                                image_decode: cached_decode,
                            },
                            lifetime,
                            &cache_request_headers,
                            document,
                        );
                    } else {
                        cache.remove_raw_subresource(
                            &cache_key,
                            &cache_request_headers,
                            document.as_ref(),
                        );
                    }
                }
            }

            // The outward terminal is also the exact cleanup barrier. Release
            // the cache writer's runtime handle before dropping the inner
            // response (which closes its pending completion sender), and do
            // both before publishing the outward terminal. An observer can
            // therefore reap this retired runtime without racing Tokio's later
            // destruction of the completed task future.
            drop(resource_runtime);
            drop(response);
            if let Some(completion) = completion {
                let _ = completion_tx.send(completion);
            }
        });
        Resource {
            payload: StreamingRawResponse::new_with_head(
                head,
                body_rx,
                outward_cancel,
                completion_rx,
            )
            .with_body_backing(backing),
            image_decode,
        }
    }

    pub(crate) fn fetch_text_callback<F>(&self, request: Request, callback: F) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        let request = self.apply_network_policy(request)?;
        self.fetch_text_callback_with_cancel_after_policy(
            request,
            FetchCancelHandle::new(),
            callback,
        )
    }

    pub(crate) fn fetch_cacheable_script_text_for_worker_blocking_boundary_with_load(
        &self,
        request: Request,
        resource_load: loads::ResourceLoadLease,
        on_response_start: impl FnOnce() + Send + 'static,
    ) -> Result<Response> {
        let (response_tx, response_rx) = mpsc::sync_channel(1);
        let load = resource_load.clone();
        let started = self.fetch_cacheable_script_text_callback_inner(
            request,
            resource_load,
            Some(Box::new(on_response_start)),
            ScriptTextLoadExecution::BlockingWorker,
            FetchCancelHandle::new(),
            move |result| {
                let _ = response_tx.send(result);
            },
        );
        if let Err(error) = started {
            load.finish();
            return Err(error);
        }
        // Retiring this consumer drops its callback and sender. The Worker
        // unblocks even if a sibling still needs the shared transport.
        let result = response_rx
            .recv()
            .context("worker script cache consumer retired");
        load.finish();
        result?
    }

    pub(crate) fn fetch_text_for_worker_blocking_boundary_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<Response> {
        self.fetch_text_for_worker_blocking_boundary_with_response_start(
            request,
            cancel_handle,
            || {},
        )
    }

    pub(crate) fn fetch_text_for_worker_blocking_boundary_with_response_start(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        on_response_start: impl FnOnce() + Send + 'static,
    ) -> Result<Response> {
        let request_client = self.clone();
        let (response_tx, response_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("lm-worker-script-fetch".to_owned())
            .spawn(move || {
                // importScripts() and module-worker graph loading are
                // synchronous script boundaries. Run the async request client on a
                // helper runtime and use the text streaming path before the
                // final source string materialization.
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .context("failed to build worker script fetch runtime")
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let request = request_client.apply_network_policy(request)?;
                            request_client
                                .fetch_text_stream_with_response_start_after_policy(
                                    request,
                                    cancel_handle,
                                    on_response_start,
                                )
                                .await
                        })
                    });
                let _ = response_tx.send(result);
            })
            .context("failed to spawn worker script fetch thread")?;
        response_rx
            .recv()
            .context("worker script fetch thread dropped response channel")?
    }

    async fn fetch_with_optional_cancel(
        &self,
        request: Request,
        cancel_handle: Option<FetchCancelHandle>,
    ) -> Result<Response> {
        let request = self.apply_network_policy(request)?;
        if request.url.scheme() != "file"
            && (request.auth_requires_buffered_transport()
                || (!request.transport_follows_redirects()
                    && request.redirect_mode() != moli_fetch::RequestRedirectMode::Error))
        {
            // Digest auth retries are still completed inside libcurl on the
            // buffered path. Keep auth requests there until the streaming
            // collector can distinguish intermediate auth challenges from
            // final responses. Manual redirect callers also need buffered
            // access to intermediate 3xx responses.
            let response = match cancel_handle {
                Some(cancel_handle) => {
                    self.resource_runtime
                        .client()
                        .fetch_with_cancel(request.clone(), cancel_handle)
                        .await
                }
                None => self.resource_runtime.client().fetch(request.clone()).await,
            }?;
            self.observe_buffered_text_response_links(&request, &response);
            return Ok(response);
        }

        let cancel_handle = cancel_handle.unwrap_or_default();
        let response = self
            .fetch_raw_stream_with_cancel_after_policy(request, cancel_handle)
            .await?;
        response.into_lossy_materialized_text_response().await
    }

    pub fn user_agent(&self) -> &str {
        self.resource_runtime.client().user_agent()
    }

    pub fn browser_identity(&self) -> &moli_browser_profile::BrowserIdentityProfile {
        self.resource_runtime.client().browser_identity()
    }

    pub(crate) fn effective_browser_identity(
        &self,
    ) -> std::sync::Arc<moli_browser_profile::BrowserIdentityProfile> {
        self.page_network_policy
            .browser_identity_override()
            .unwrap_or_else(|| std::sync::Arc::new(self.browser_identity().clone()))
    }

    pub fn http_proxy(&self) -> Option<&str> {
        self.resource_runtime.client().http_proxy()
    }

    pub fn http_host_resolve(&self) -> &[String] {
        self.resource_runtime.client().http_host_resolve()
    }

    pub fn http_no_proxy(&self) -> Option<&str> {
        self.resource_runtime.client().http_no_proxy()
    }

    pub fn proxy_bearer_token(&self) -> Option<&str> {
        self.resource_runtime.client().proxy_bearer_token()
    }

    pub fn tls_verify_host(&self) -> bool {
        self.resource_runtime.client().tls_verify_host()
    }

    pub fn web_security_disabled(&self) -> bool {
        self.resource_runtime.client().web_security_disabled()
    }

    pub fn websocket_connector(&self) -> moli_fetch::CurlWebSocketConnector {
        self.resource_runtime.client().websocket_connector()
    }

    pub(crate) fn store_websocket_response_cookies(
        &self,
        socket_url: &url::Url,
        headers: &[(String, Vec<u8>)],
        request_context: &NetworkCookieRequestContext,
    ) -> Vec<StoredCookieSetReport> {
        let count = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .count();
        if count == 0 {
            return Vec::new();
        }
        let cookie_store = self.cookie_store();
        let mut store = match cookie_store.lock() {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(%error, "WebSocket response cookies could not access storage");
                return vec![StoredCookieSetReport::store_unavailable(); count];
            }
        };
        store.store_response_headers_with_context_reports(
            &moli_websocket::websocket_cookie_url(socket_url),
            headers,
            request_context,
        )
    }

    pub fn webtransport_connector(&self) -> moli_fetch::WebTransportConnector {
        self.resource_runtime.client().webtransport_connector()
    }

    pub fn tls_config(&self) -> &moli_fetch::CurlTlsConfig {
        self.resource_runtime.client().tls_config()
    }

    pub fn request_timeout_ms(&self) -> u64 {
        self.resource_runtime.client().request_timeout_ms()
    }

    pub fn cookie_store(&self) -> SharedBrowserCookieStore {
        self.resource_runtime.client().cookie_store()
    }

    pub fn set_extra_http_headers(&self, headers: &moli_fetch::RequestHeaders) {
        self.page_network_policy.set_extra_http_headers(headers);
    }

    pub fn set_network_offline(&self, offline: bool) {
        self.page_network_policy.set_network_offline(offline);
    }

    pub fn set_blocked_url_patterns(&self, patterns: &[String]) {
        self.page_network_policy.set_blocked_url_patterns(patterns);
    }

    pub fn set_image_fetch_enabled(&self, enabled: bool) {
        self.set_optional_resource_fetch_enabled(SubresourceResourceType::Image, enabled);
    }

    pub fn image_fetch_enabled(&self) -> bool {
        self.optional_resource_fetch_enabled(SubresourceResourceType::Image)
    }

    pub fn set_optional_resource_fetch_mask(&self, mask: OptionalResourceFetchMask) {
        self.page_network_policy
            .set_optional_resource_fetch_mask(mask);
    }

    pub fn optional_resource_fetch_mask(&self) -> OptionalResourceFetchMask {
        self.page_network_policy.optional_resource_fetch_mask()
    }

    pub fn set_optional_resource_fetch_enabled(
        &self,
        resource_type: SubresourceResourceType,
        enabled: bool,
    ) {
        self.page_network_policy
            .set_optional_resource_fetch_enabled(resource_type, enabled);
    }

    pub fn optional_resource_fetch_enabled(&self, resource_type: SubresourceResourceType) -> bool {
        self.page_network_policy
            .optional_resource_fetch_enabled(resource_type)
    }

    pub fn set_subframe_loading_enabled(&self, enabled: bool) {
        self.page_network_policy
            .set_subframe_loading_enabled(enabled);
    }

    pub fn subframe_loading_enabled(&self) -> bool {
        self.page_network_policy.subframe_loading_enabled()
    }

    pub fn author_styles_disabled(&self) -> bool {
        self.page_network_policy.author_styles_disabled()
    }

    pub fn set_bypass_service_worker(&self, bypass: bool) {
        self.page_network_policy.set_bypass_service_worker(bypass);
    }

    pub fn bypass_service_worker(&self) -> bool {
        self.page_network_policy.bypass_service_worker()
    }

    pub fn set_cache_disabled(&self, disabled: bool) {
        self.page_network_policy.set_cache_disabled(disabled);
    }

    pub(crate) fn prepare_service_worker_request(&self, request: &mut Request) {
        // Controlled fetch reconstructs requests without the full network-policy
        // opt-in. Apply headers before defaults, while allowing offline workers
        // to serve cached or synthetic responses.
        self.page_network_policy
            .snapshot()
            .apply_request_headers(request);
        self.resource_runtime.client().prepare_request(request);
    }

    /// Snapshot browser request metadata at admission, using the same header,
    /// credential and site-context policies as transport dispatch. Protocols
    /// that expose a request before its response must not start with empty
    /// headers and cookies and rely on a later CDP-only ExtraInfo update.
    pub(crate) fn prepare_subresource_request_observation(
        &self,
        request: Request,
    ) -> (
        moli_fetch::RequestHeaders,
        Option<moli_cookie_jar::StoredCookieQueryReport>,
    ) {
        let mut request = self.bind_browser_site_context(request);
        self.prepare_service_worker_request(&mut request);
        let cookie_report = if request.allows_credentials_for_url(&request.url) {
            moli_fetch::observe_cookie_access_report_for_request(
                &self.cookie_store(),
                &request.url,
                request.network_cookie_context(),
            )
            .ok()
            .flatten()
        } else {
            None
        };
        (request.interception_request_headers(), cookie_report)
    }

    /// Bind the owner's cookie scope before a caller retains redirect state,
    /// using the same partition handling as transport dispatch.
    pub(crate) fn bind_browser_site_context(&self, mut request: Request) -> Request {
        if let Some(browser_site_context) = self.browser_site_context.as_deref() {
            let mut browser_site_context = browser_site_context.clone();
            // Child navigations bind the destination frame's partition before
            // entering its parent's loader. Keep that key while applying the
            // owner's other cookie settings, including Storage Access policy.
            if let Some(key) = request.network_partition_key() {
                browser_site_context = browser_site_context.with_serialized_storage_key(key);
            }
            request = request.with_browser_site_context(browser_site_context);
        }
        request
    }

    /// Apply response headers supplied by the interception owner, in the same
    /// cookie scope as the transport would use for this request.
    pub fn apply_intercepted_response_effects(
        &self,
        request: impl FnOnce() -> Request,
        response_url: &url::Url,
        status: u16,
        headers: &[(String, Vec<u8>)],
        kind: moli_fetch::InterceptedResponseKind<'_>,
    ) -> Result<Vec<moli_cookie_jar::StoredCookieSetReport>> {
        self.resource_runtime
            .client()
            .apply_intercepted_response_effects(
                || self.bind_browser_site_context(request()),
                response_url,
                status,
                headers,
                kind,
            )
    }

    fn apply_observed_network_policy(&self, request: Request) -> Result<Request> {
        let mut request = self.apply_network_policy(request)?;
        // Navigation uses typed transport errors even with no Network listener.
        // Leave successful exchanges unobserved unless requested by the caller.
        if request.network_observation == moli_fetch::NetworkObservationMode::Auto {
            request.network_observation = moli_fetch::NetworkObservationMode::ErrorsOnly;
        }
        Ok(request)
    }

    fn apply_network_policy(&self, mut request: Request) -> Result<Request> {
        request.browser_origin()?;
        request.credentials_mode =
            self.network_credentials_mode(request.request_mode, request.credentials_mode);
        let request = self.bind_browser_site_context(request);
        let mut request = self
            .page_network_policy
            .snapshot()
            .apply_to_request(request)?;
        request.admit_request_url_with_web_security(&request.url, self.web_security_disabled())?;
        self.resource_runtime.client().prepare_request(&mut request);
        if self.network_events_enabled() {
            request.network_observation = moli_fetch::NetworkObservationMode::Full;
        }
        Ok(request)
    }
}

impl ResourceRequestClientOwner {
    pub fn handle(&self) -> ResourceRequestClient {
        self.client.clone()
    }
}

impl std::ops::Deref for ResourceRequestClientOwner {
    type Target = ResourceRequestClient;

    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl fmt::Debug for ResourceRequestClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceRequestClient")
            .field("resource_runtime", &self.resource_runtime)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ResourceRequestClientOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceRequestClientOwner")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

fn script_response_for_cache_consumer(
    request: &Request,
    response: Response,
) -> std::result::Result<Response, String> {
    for redirect in &response.redirect_chain {
        request.check_redirect_target(&redirect.to_url)?;
    }
    Ok(response)
}

async fn collect_streaming_raw_response_as_text(
    response: StreamingRawResponse,
) -> Result<Response> {
    response.into_lossy_materialized_text_response().await
}

fn streaming_raw_response_from_cached_subresource(response: RawResponse) -> StreamingRawResponse {
    let body_sizes = response.body_sizes();
    let (mut head, body) = response.into_parts();
    head.from_cache = true;
    head.network_metadata.connection = None;
    head.cache_state = moli_fetch::ResponseCacheState::Local;
    head.cookie_set_reports.clear();
    mark_redirects_as_cached(&mut head.redirect_chain);
    let bytes = body
        .try_into_materialized_bytes()
        .expect("cached RawResponse body should remain materialized");
    StreamingRawResponse::from_materialized_body(head, bytes, body_sizes)
}

pub(crate) fn streaming_raw_response_from_local_response(
    response: Response,
) -> StreamingRawResponse {
    let raw_response = response.into_materialized_raw_response();
    StreamingRawResponse::from_materialized_body(
        raw_response.head(),
        raw_response.clone_body_bytes(),
        raw_response.body_sizes(),
    )
}

fn response_with_memory_cache_hit(mut response: Response) -> Response {
    response.from_cache = true;
    response.cache_state = moli_fetch::ResponseCacheState::Local;
    response.network_metadata.connection = None;
    response.cookie_set_reports.clear();
    mark_redirects_as_cached(&mut response.redirect_chain);
    response.with_network_request_extra_info(None)
}

fn mark_redirects_as_cached(redirects: &mut [moli_fetch::RedirectInfo]) {
    for redirect in redirects {
        redirect.from_cache = true;
        redirect.network_metadata.connection = None;
        redirect.network_extra_info_available = false;
        redirect.request_extra_info = None;
        redirect.response_extra_info = None;
        redirect.redirect_has_extra_info = false;
        redirect.cookie_set_reports.clear();
    }
}

#[cfg(test)]
mod tests;
