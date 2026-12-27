use anyhow::{Result, bail};
use moli_fetch::{
    FetchCancelHandle, NetworkFetchFailureContext, NetworkFetchResult, NetworkObservationJournal,
    RawResponse, RedirectInfo, RedirectSource, Request, RequestRedirectHandling, Response,
    ResponseHead, StreamingRawResponse,
};
use url::Url;

use crate::{
    network::ResourceRequestClient,
    runtime::{RendererBrowserContextRuntime, RendererReservedServiceWorkerClient},
};

use super::NavigationResourceLoader;

/// Request execution shared by top-level, child and auxiliary navigations.
/// The navigation owner decides when a hop may start and where its result can
/// commit. This object owns transport routing, request overrides and redirects;
/// it deliberately has no DevTools session or frame-lifecycle state.
#[derive(Debug)]
pub struct NavigationInterception {
    loader: NavigationResourceLoader,
    request: Request,
    navigation_url: Url,
    opportunistic_https_upgrade: Option<Url>,
}

#[derive(Debug)]
pub struct NavigationMainResource<R = StreamingRawResponse> {
    pub fetch_result: NetworkFetchResult<R>,
    pub reserved_service_worker_client: Option<RendererReservedServiceWorkerClient>,
}

impl<R> NavigationMainResource<R> {
    pub fn without_request_observation(response: R) -> Self {
        Self {
            fetch_result: NetworkFetchResult::without_request_observation(response),
            reserved_service_worker_client: None,
        }
    }

    pub async fn try_map_response<T>(
        self,
        map: impl std::ops::AsyncFnOnce(R) -> Result<T>,
    ) -> Result<NavigationMainResource<T>> {
        let (response, journal) = self.fetch_result.into_parts_with_observation_journal();
        let response = map(response).await?;
        Ok(NavigationMainResource {
            fetch_result: NetworkFetchResult::with_observation_journal(response, journal),
            reserved_service_worker_client: self.reserved_service_worker_client,
        })
    }
}

pub enum NavigationMainResourceHop {
    /// An HTTP or Service Worker response, or a terminal transport failure.
    Response {
        result: Result<Box<NavigationHopResponse>>,
        source: RedirectSource,
    },
    InternalRedirect(Option<NetworkObservationJournal>),
}

pub enum NavigationHopResponse {
    Streaming(NavigationMainResource),
    Buffered(NavigationMainResource<RawResponse>),
}

struct CancelOnDrop(Option<NavigationResourceLoader>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(loader) = self.0.take() {
            loader.cancel();
        }
    }
}

impl NavigationInterception {
    pub fn new(loader: NavigationResourceLoader, request: Request) -> Self {
        // Bind the selected URL before a redirect or service worker can replace it.
        loader
            .request_client()
            .bind_additional_cookie_scope(&request);
        Self {
            navigation_url: request.url.clone(),
            loader,
            request,
            opportunistic_https_upgrade: None,
        }
    }

    pub fn resource_loader(&self) -> &NavigationResourceLoader {
        &self.loader
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn request_mut(&mut self) -> &mut Request {
        &mut self.request
    }

    /// Return each HTTP redirect to the navigation owner for its next-hop decision.
    pub fn set_caller_follows_redirects(&mut self, enabled: bool) {
        use RequestRedirectHandling::{Follow, FollowByCaller};
        let handling = match (self.request.redirect_handling(), enabled) {
            (Follow, true) => FollowByCaller,
            (FollowByCaller, false) => Follow,
            (handling, _) => handling,
        };
        self.request.set_redirect_handling(handling);
    }

    fn caller_follows_redirects(&self) -> bool {
        self.request.redirect_handling() == RequestRedirectHandling::FollowByCaller
    }

    /// Overrides the current transport hop without changing the document's URL.
    pub fn apply_request_override(
        &mut self,
        url: Url,
        method: String,
        headers: moli_fetch::RequestHeaders,
        body: Option<bytes::Bytes>,
        body_text: Option<std::sync::Arc<str>>,
        redirect_headers: Option<moli_fetch::RequestHeaders>,
    ) {
        self.request.url = url;
        self.request.method = method;
        self.request.request_headers = headers;
        self.request.set_body(body, body_text);
        self.request.set_redirect_headers(redirect_headers);
    }

    pub fn navigation_url(&self, response: &ResponseHead) -> Url {
        if self.request.transport_follows_redirects() && response.redirected {
            response.final_url.clone()
        } else {
            self.navigation_url.clone()
        }
    }

    /// Called only when the network hop failed without an accepted response.
    fn follow_https_redirect_on_transport_failure(
        &mut self,
        error: &anyhow::Error,
    ) -> Result<bool> {
        let redirect = if let Some(original) = self.opportunistic_https_upgrade.take() {
            self.request.https_upgrade_fallback(&original, error)
        } else {
            self.request.https_upgrade_after_empty_response(error)
        };
        let Some(redirect) = redirect else {
            return Ok(false);
        };
        if !self.loader.restart_after_transport_failure() {
            return Ok(false);
        }
        self.follow_internal_redirect(redirect)?;
        Ok(true)
    }

    fn follow_internal_redirect(&mut self, redirect: RedirectInfo) -> Result<()> {
        let destination = redirect.to_url.clone();
        self.request.follow_redirect(redirect)?;
        self.navigation_url = destination;
        Ok(())
    }

    fn transport_request(&self) -> Result<Request> {
        moli_url_policy::route_navigation_url(
            &self.request.url,
            self.loader
                .request_client()
                .file_navigation_access(&self.request),
        )?;
        Ok(self.request.clone())
    }

    async fn execute<T>(
        loader: &NavigationResourceLoader,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut guard = CancelOnDrop(Some(loader.clone()));
        let result = operation.await;
        guard.0.take();
        result
    }

    pub async fn fetch_text(&self) -> Result<NetworkFetchResult<Response>> {
        Self::execute(
            &self.loader,
            self.loader
                .fetch_with_network_metadata(self.transport_request()?),
        )
        .await
    }

    pub async fn fetch_raw(&self) -> Result<RawResponse> {
        Self::execute(
            &self.loader,
            self.loader.fetch_raw(self.transport_request()?),
        )
        .await
    }

    pub async fn fetch_raw_stream(&self) -> Result<NetworkFetchResult<StreamingRawResponse>> {
        Self::execute(
            &self.loader,
            self.loader
                .fetch_raw_stream_with_network_metadata(self.transport_request()?),
        )
        .await
    }

    /// Fetches the current admitted hop. The owner admits the next request
    /// again if either this response or HTTPS recovery produces a redirect.
    /// A Service Worker dispatch or redirect policy error ends this execution.
    pub async fn execute_hop(
        &mut self,
        runtime: Option<&RendererBrowserContextRuntime>,
        buffered: bool,
    ) -> Result<NavigationMainResourceHop> {
        use NavigationHopResponse::{Buffered, Streaming};
        use NavigationMainResourceHop::{InternalRedirect, Response};

        if self.caller_follows_redirects()
            && let Some(redirect) = self.request.same_host_https_upgrade()
        {
            let original = redirect.from_url.clone();
            self.follow_internal_redirect(redirect)?;
            self.opportunistic_https_upgrade = Some(original);
            return Ok(InternalRedirect(None));
        }

        let (reserved_service_worker_client, response) = if let Some(runtime) = runtime {
            let fetched = tokio::select! {
                biased;
                () = self.loader.cancelled() => return Err(moli_fetch::FetchCancelled.into()),
                result = runtime.fetch_service_worker_main_resource_for_navigation(&self.request, &self.loader) => result?,
            };
            (fetched.reserved_client, fetched.response)
        } else {
            (None, None)
        };
        if let Some(mut response) = response {
            self.loader.note_service_worker_response_ready()?;
            self.opportunistic_https_upgrade = None;
            let source = response.redirect_source();
            let response = StreamingRawResponse::from_materialized(
                response.head(),
                response.take_body_bytes(),
            );
            return Ok(Response {
                result: Ok(Box::new(Streaming(NavigationMainResource {
                    fetch_result: NetworkFetchResult::without_request_observation(response),
                    reserved_service_worker_client,
                }))),
                source,
            });
        }

        let fetched = if buffered {
            self.fetch_buffered().await.map(|fetch_result| {
                Buffered(NavigationMainResource {
                    fetch_result,
                    reserved_service_worker_client,
                })
            })
        } else {
            self.fetch_raw_stream().await.map(|fetch_result| {
                Streaming(NavigationMainResource {
                    fetch_result,
                    reserved_service_worker_client,
                })
            })
        };
        // Only a failed network transfer can trigger HTTPS recovery.
        match fetched {
            Err(error)
                if self.caller_follows_redirects()
                    && self.follow_https_redirect_on_transport_failure(&error)? =>
            {
                Ok(InternalRedirect(
                    error
                        .downcast_ref::<NetworkFetchFailureContext>()
                        .map(|failure| failure.observation_journal().clone()),
                ))
            }
            result => {
                self.opportunistic_https_upgrade = None;
                Ok(Response {
                    result: result.map(Box::new),
                    source: RedirectSource::Network,
                })
            }
        }
    }

    /// Loads a top-level document when there is no protocol owner to admit each hop.
    pub fn fetch_main_resource(
        self,
        runtime: &RendererBrowserContextRuntime,
    ) -> impl std::future::Future<Output = Result<NavigationMainResource>> + '_ {
        self.fetch_main_resource_with_runtime(Some(runtime))
    }

    /// Downloads that need to re-fetch their body use the browser's network
    /// navigation redirect policy. The download transfer owns each hop.
    pub async fn fetch_download(
        client: &ResourceRequestClient,
        request: Request,
        cancel: FetchCancelHandle,
    ) -> Result<StreamingRawResponse> {
        if !matches!(request.url.scheme(), "http" | "https") {
            return client.fetch_raw_stream_with_cancel(request, cancel).await;
        }
        let loader = NavigationResourceLoader::new_with_cancel_handle(
            client.clone(),
            request.url.clone(),
            client.resource_task_runner(),
            cancel,
        );
        Ok(Self::new(loader, request)
            .fetch_main_resource_with_runtime(None)
            .await?
            .fetch_result
            .into_response())
    }

    async fn fetch_main_resource_with_runtime(
        mut self,
        runtime: Option<&RendererBrowserContextRuntime>,
    ) -> Result<NavigationMainResource> {
        self.set_caller_follows_redirects(matches!(self.request.url.scheme(), "http" | "https"));
        let mut observations = NetworkObservationJournal::default();
        loop {
            let buffered = self.request.auth_requires_buffered_transport();
            let (result, source) = match self.execute_hop(runtime, buffered).await {
                Ok(NavigationMainResourceHop::Response { result, source }) => (result, source),
                Ok(NavigationMainResourceHop::InternalRedirect(journal)) => {
                    if let Some(journal) = journal {
                        observations.append(journal);
                    }
                    continue;
                }
                Err(error) => (Err(error), RedirectSource::Network),
            };
            let resource = match result.map(|response| *response) {
                Ok(NavigationHopResponse::Streaming(resource)) => resource,
                Ok(NavigationHopResponse::Buffered(resource)) => {
                    resource
                        .try_map_response(async |response| {
                            StreamingRawResponse::from_materialized_raw_response(response)
                        })
                        .await?
                }
                Err(mut error) => {
                    if let Some(failure) = error.downcast_mut::<NetworkFetchFailureContext>() {
                        failure.prepend_observation_journal(observations);
                    }
                    return Err(error);
                }
            };
            let (response, journal) = resource.fetch_result.into_parts_with_observation_journal();
            let extra_info = !response.from_cache
                && journal.has_response_observation_for_redirect_hop(response.redirect_chain.len());
            observations.append(journal);
            if self
                .follow_redirect(&response.head(), source, extra_info)?
                .is_some()
            {
                continue;
            }
            return Ok(NavigationMainResource {
                fetch_result: NetworkFetchResult::with_observation_journal(response, observations),
                reserved_service_worker_client: resource.reserved_service_worker_client,
            });
        }
    }

    /// Prepares an owned transfer future while keeping redirect state with its owner.
    pub fn fetch_buffered(
        &self,
    ) -> impl std::future::Future<Output = Result<NetworkFetchResult<RawResponse>>> + Send + 'static
    {
        let loader = self.loader.clone();
        let request = self.transport_request();
        async move { Self::execute(&loader, loader.fetch_raw_with_network_metadata(request?)).await }
    }

    pub fn fetch_streaming(
        &self,
    ) -> impl std::future::Future<Output = Result<NetworkFetchResult<StreamingRawResponse>>>
    + Send
    + 'static {
        let loader = self.loader.clone();
        let request = self.transport_request();
        async move {
            Self::execute(
                &loader,
                loader.fetch_raw_stream_with_network_metadata(request?),
            )
            .await
        }
    }

    /// Returns the next hop to its owner before any transport is started.
    /// Synthetic and network responses use exactly the same redirect rules.
    pub fn follow_redirect(
        &mut self,
        head: &ResponseHead,
        source: RedirectSource,
        network_extra_info_available: bool,
    ) -> Result<Option<RedirectInfo>> {
        self.follow_redirect_with_observation(head, source, network_extra_info_available, None)
    }

    pub fn follow_redirect_with_response_extra_info(
        &mut self,
        head: &ResponseHead,
        source: RedirectSource,
        response_extra_info: Option<moli_fetch::NetworkResponseExtraInfo>,
    ) -> Result<Option<RedirectInfo>> {
        self.follow_redirect_with_observation(
            head,
            source,
            response_extra_info.is_some(),
            response_extra_info,
        )
    }

    fn follow_redirect_with_observation(
        &mut self,
        head: &ResponseHead,
        source: RedirectSource,
        network_extra_info_available: bool,
        response_extra_info: Option<moli_fetch::NetworkResponseExtraInfo>,
    ) -> Result<Option<RedirectInfo>> {
        self.request.observe_redirect_requests(&head.redirect_chain);
        if !self.caller_follows_redirects() {
            return Ok(None);
        }
        Self::redirect_destination(head, self.request.redirect_count())?
            .map(|next_url| {
                self.follow_redirect_to(
                    head.clone(),
                    next_url,
                    source,
                    network_extra_info_available,
                    response_extra_info,
                )
            })
            .transpose()
    }

    pub fn redirect_destination(head: &ResponseHead, redirect_count: usize) -> Result<Option<Url>> {
        crate::network_host::next_redirect_url(
            &head.final_url,
            head.status,
            &head.headers,
            redirect_count,
        )
        .map_err(anyhow::Error::msg)
    }

    fn follow_redirect_to(
        &mut self,
        head: ResponseHead,
        next_url: Url,
        source: RedirectSource,
        network_extra_info_available: bool,
        response_extra_info: Option<moli_fetch::NetworkResponseExtraInfo>,
    ) -> Result<RedirectInfo> {
        if !matches!(next_url.scheme(), "http" | "https") {
            bail!("document redirect to unsupported URL {next_url}");
        }
        let mut redirect =
            head.into_redirect(next_url.clone(), source, network_extra_info_available);
        redirect.response_extra_info = response_extra_info;
        self.request.follow_redirect(redirect.clone())?;
        self.loader.restart_after_response()?;
        self.opportunistic_https_upgrade = None;
        self.navigation_url = next_url;
        Ok(redirect)
    }

    pub fn follow_external_redirect(
        &mut self,
        head: ResponseHead,
        next_url: Url,
    ) -> Result<RedirectInfo> {
        self.loader.note_external_response_ready()?;
        self.request.observe_redirect_requests(&head.redirect_chain);
        self.follow_redirect_to(
            head,
            next_url,
            RedirectSource::SyntheticResponse,
            false,
            None,
        )
    }
}

#[cfg(test)]
mod tests;
