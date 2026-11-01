use moli_cookie_jar::{StoredCookieQueryReport, StoredCookieSetReport};
use moli_fetch::{FetchCancelHandle, Request};
use moli_page_types::NavigationRedirect;

use super::ResourceRequestClient;

pub enum RendererNetworkResourceLoadPreparation {
    Ready(Box<RendererPreparedNetworkResourceLoad>),
    FrameNotFound,
    CspViolation,
    UnsupportedUrlScheme,
}

pub struct RendererPreparedNetworkResourceLoad {
    request_client: ResourceRequestClient,
    request: Request,
}

impl RendererPreparedNetworkResourceLoad {
    pub(crate) fn new(request_client: ResourceRequestClient, request: Request) -> Self {
        Self {
            request_client,
            request,
        }
    }

    pub fn disk_pool(&self) -> Option<moli_disk_pool::DiskPool> {
        self.request_client.disk_pool()
    }

    pub async fn execute(self) -> RendererNetworkResourceLoadOutcome {
        self.execute_with_cancel(FetchCancelHandle::new()).await
    }

    pub(crate) async fn execute_with_cancel(
        self,
        cancel_handle: FetchCancelHandle,
    ) -> RendererNetworkResourceLoadOutcome {
        let fetch_result = match self
            .request_client
            .fetch_raw_stream_with_cancel_and_network_metadata(
                self.request
                    .with_network_observation(moli_fetch::NetworkObservationMode::Headers),
                cancel_handle,
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                return RendererNetworkResourceLoadOutcome::FailedBeforeResponse(format!(
                    "{error:#}"
                ));
            }
        };
        let (mut response, request_observation) = fetch_result.into_parts();
        let network_request_headers =
            request_observation.map(|observation| observation.into_headers());
        let head = response.head();
        let mut body = Vec::new();
        while let Some(chunk) = response.next_chunk().await {
            body.extend_from_slice(&chunk);
        }
        let completion_error = response
            .finish()
            .await
            .err()
            .map(|error| format!("{error:#}"));
        RendererNetworkResourceLoadOutcome::Response(Box::new(
            RendererNetworkResourceLoadResponse {
                final_url: head.final_url,
                status: head.status,
                status_text: head.status_text,
                headers: head.headers,
                body,
                completion_error,
                request_cookie_report: head.request_cookie_report,
                request_include_credentials: head.request_include_credentials,
                cookie_set_reports: head.cookie_set_reports,
                redirect_chain: head.redirect_chain,
                from_cache: head.from_cache,
                cache_state: head.cache_state,
                preload_state: head.preload_state.clone(),
                network_metadata: head.network_metadata.clone(),
                network_request_headers,
            },
        ))
    }
}

pub enum RendererNetworkResourceLoadOutcome {
    Response(Box<RendererNetworkResourceLoadResponse>),
    FailedBeforeResponse(String),
}

pub struct RendererNetworkResourceLoadResponse {
    pub final_url: url::Url,
    pub status: u16,
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
    pub completion_error: Option<String>,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirect_chain: Vec<NavigationRedirect>,
    pub from_cache: bool,
    pub cache_state: moli_fetch::ResponseCacheState,
    pub preload_state: moli_fetch::ResponsePreloadState,
    pub network_metadata: moli_fetch::NetworkResponseMetadata,
    pub network_request_headers: Option<Vec<(String, String)>>,
}

impl RendererNetworkResourceLoadResponse {
    pub fn head(&self) -> moli_fetch::ResponseHead {
        moli_fetch::ResponseHead {
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: !self.redirect_chain.is_empty(),
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
        }
    }
}
