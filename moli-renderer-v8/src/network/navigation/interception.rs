use anyhow::{Result, bail};
use moli_fetch::{
    NetworkFetchResult, RawResponse, RedirectInfo, Request, Response, ResponseHead,
    StreamingRawResponse,
};
use url::Url;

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
    manual_redirects: bool,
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
        Self {
            navigation_url: request.url.clone(),
            loader,
            request,
            manual_redirects: false,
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
    pub fn set_manual_redirects(&mut self, enabled: bool) {
        self.manual_redirects = enabled;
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
        if !self.manual_redirects && response.redirected {
            response.final_url.clone()
        } else {
            self.navigation_url.clone()
        }
    }

    fn transport_request(&self) -> Result<Request> {
        moli_url_policy::route_navigation_url(
            &self.request.url,
            self.loader
                .request_client()
                .file_navigation_access(&self.request),
        )?;
        Ok(if self.manual_redirects {
            self.request.clone().with_single_hop()
        } else {
            self.request.clone()
        })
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
        network_extra_info_available: bool,
    ) -> Result<Option<RedirectInfo>> {
        self.follow_redirect_with_observation(
            head,
            moli_fetch::RedirectSource::Network,
            network_extra_info_available,
            None,
        )
    }

    pub fn follow_redirect_with_response_extra_info(
        &mut self,
        head: &ResponseHead,
        source: moli_fetch::RedirectSource,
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
        source: moli_fetch::RedirectSource,
        network_extra_info_available: bool,
        response_extra_info: Option<moli_fetch::NetworkResponseExtraInfo>,
    ) -> Result<Option<RedirectInfo>> {
        self.request.observe_redirect_requests(&head.redirect_chain);
        if !self.manual_redirects {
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
        source: moli_fetch::RedirectSource,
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
            moli_fetch::RedirectSource::SyntheticResponse,
            false,
            None,
        )
    }
}

#[cfg(test)]
mod tests;
