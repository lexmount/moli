use super::response_hop::{
    SubresourceResponseTransition, advance_subresource_response, is_redirect_status,
    network_response_extra_info, redirect_mode_error_message,
};
use super::*;
use crate::{
    resource::{EncodedImage, Resource},
    types::NetworkBodySourceId,
};
use crate::network::CorsPreflightCacheKey;
use moli_fetch::{
    BrowserRequestMetadata, FetchCancelHandle, NetworkFetchResult, NetworkObservationJournal,
    NetworkResponseExtraInfo, RedirectInfo, RequestCredentialsMode, RequestMode,
    RequestRedirectMode, ResponseHead, StreamingRawResponse,
};

const MAX_MANUAL_CORS_REDIRECTS: usize = 20;

#[cfg(test)]
#[path = "async_fetch/redirect_tests.rs"]
mod redirect_tests;

#[cfg(test)]
#[path = "async_fetch/stream_redirect_tests.rs"]
mod stream_redirect_tests;

#[cfg(test)]
#[path = "async_fetch/preflight_cache_tests.rs"]
mod preflight_cache_tests;

#[cfg(test)]
#[path = "async_fetch/cache_mode_tests.rs"]
mod cache_mode_tests;

/// Script fetches need CORS authorization before following every redirect,
/// even though their browser-generated GET requests do not require preflight.
pub(crate) async fn fetch_cors_script_text(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: FetchCancelHandle,
    response_start: Option<impl FnOnce() + Send>,
) -> Result<Response, String> {
    let observed = fetch_browser_subresource_raw_stream_with_cors_redirect_checks(
        loader,
        request,
        Some(cancel_handle),
        Vec::new(),
        None,
        None,
    )
    .await?;
    if let Some(response_start) = response_start {
        response_start();
    }
    observed
        .into_response()
        .into_lossy_materialized_text_response()
        .await
        .map_err(format_network_error)
}

#[cfg(test)]
pub(crate) async fn fetch_browser_subresource_with_preflight(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<Response, String> {
    fetch_browser_subresource_with_preflight_and_network_metadata(loader, request, cancel_handle)
        .await
        .map(NetworkFetchResult::into_response)
}

#[cfg(any(test, feature = "devtools"))]
fn intercepted_preflight_headers(request: &Request) -> Vec<(String, String)> {
    // A one-hop CDP override keeps the underlying headers for redirects.
    // These are also the headers to use for the author's CORS check.
    request
        .redirect_headers()
        .unwrap_or(&request.request_headers)
        .to_byte_strings()
}

#[cfg(any(test, feature = "devtools"))]
/// Fetch interception owns redirect decisions, so every HTTP hop must return
/// before the next request can run. Preflight still belongs to this hop.
pub(crate) async fn fetch_intercepted_window_hop(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<crate::protocol_types::NavigationResponse, String> {
    let mode = request.redirect_mode();
    let preflight_headers = intercepted_preflight_headers(&request);
    let cancel = cancel_handle.unwrap_or_default();
    let response_cancel = cancel.child_for_subrequest();
    let observed = fetch_subresource_hop(
        &loader,
        request.with_network_observation(moli_fetch::NetworkObservationMode::Headers),
        response_cancel.clone(),
        preflight_headers,
        None,
    )
    .await?;
    let (response, journal) = observed.into_parts_with_observation_journal();
    let extra_info = network_response_extra_info(&response.head, &journal);
    let redirect = matches!(response.head.status, 301 | 302 | 303 | 307 | 308)
        && (mode == RequestRedirectMode::Manual
            || response
                .head
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("location")));
    let materialized = if redirect {
        // Redirect bodies are never delivered to fetch(). Dropping the hop
        // retires its transport before the renderer announces the next pause.
        Response::from_head_and_text_body(response.head.clone(), String::new())
    } else {
        cancel.adopt_response_progress(&response_cancel);
        response.materialize().await?.0
    };
    Ok(
        crate::protocol_types::NavigationResponse::from(materialized)
            .with_network_request_headers(
                journal
                    .final_request_observation()
                    .map(|observation| observation.headers().to_vec()),
            )
            .with_network_response_extra_info(extra_info),
    )
}

#[cfg(test)]
async fn fetch_browser_subresource_with_preflight_and_network_metadata(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<NetworkFetchResult<Response>, String> {
    let preflight_request_headers = intercepted_preflight_headers(&request);
    fetch_browser_subresource_with_preflight_headers_and_observer(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
        None,
        None,
    )
    .await
}

pub(crate) async fn fetch_browser_subresource_with_preflight_headers(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
) -> Result<Response, String> {
    fetch_browser_subresource_with_preflight_headers_and_network_metadata(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
    )
    .await
    .map(NetworkFetchResult::into_response)
}

async fn fetch_browser_subresource_with_preflight_headers_and_network_metadata(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
) -> Result<NetworkFetchResult<Response>, String> {
    fetch_browser_subresource_with_preflight_headers_and_observer(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
        None,
        None,
    )
    .await
}

#[cfg(any(test, feature = "devtools"))]
pub(crate) async fn fetch_browser_subresource_for_owner(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<Response>, String> {
    fetch_browser_subresource_with_preflight_headers_and_observer(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
        None,
        redirect_owner,
    )
    .await
}

async fn fetch_browser_subresource_with_preflight_headers_and_observer(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<Response>, String> {
    if let Some(preload) = loader.consume_document_preload(&request) {
        let response = preload.response().await?.response.into();
        return Ok(NetworkFetchResult::without_request_observation(response));
    }
    if browser_request_needs_redirect_checks(&request) || redirect_owner.is_some() {
        return fetch_browser_subresource_with_cors_redirect_checks(
            loader,
            request,
            cancel_handle,
            preflight_request_headers,
            preflight_observer,
            redirect_owner,
        )
        .await;
    }
    let cancel_handle = cancel_handle.unwrap_or_default();
    let response_cancel = cancel_handle.child_for_fetch_hop();
    run_cors_preflight_if_needed(
        &loader,
        &request,
        Some(response_cancel.clone()),
        &preflight_request_headers,
        preflight_observer,
    )
    .await?;
    let cache_key = CorsPreflightCacheKey::for_request(&request);
    let observed =
        fetch_once_with_network_metadata(&loader, request, Some(response_cancel.clone())).await;
    if observed.is_err()
        && let Some(key) = cache_key
    {
        loader
            .browser_resource_runtime()
            .cors_preflight_cache()
            .lock()
            .remove_key(&key);
    }
    let observed = observed?;
    cancel_handle.adopt_response_progress(&response_cancel);
    Ok(observed)
}

pub(super) async fn fetch_subresource_hop(
    loader: &ResourceRequestClient,
    request: Request,
    cancel: FetchCancelHandle,
    preflight_headers: Vec<(String, String)>,
    observer: Option<&CorsPreflightNetworkObserver>,
) -> Result<NetworkFetchResult<super::loaded_response::LoadedResponse>, String> {
    // Both intercepted fetch and native XHR can echo browser-generated fields.
    // Origin, Host, Content-Length and Sec-* are not author CORS permissions.
    let preflight_headers: Vec<_> = preflight_headers
        .into_iter()
        .filter(|(name, _)| !moli_fetch::is_forbidden_request_header_name(name))
        .collect();
    run_cors_preflight_if_needed(
        loader,
        &request,
        Some(cancel.clone()),
        &preflight_headers,
        observer,
    )
    .await?;
    if request.auth_requires_buffered_transport() {
        // Preserve libcurl's existing multi-round credential negotiation for
        // Digest/NTLM/Negotiate. Ordinary hops, response interception and the
        // initial authentication challenge must use the head-first path below.
        return fetch_once_with_network_metadata_unvalidated(
            loader,
            request.with_single_hop(),
            Some(cancel),
        )
        .await
        .map(|observed| {
            observed.map_response(super::loaded_response::LoadedResponse::from_response)
        });
    }
    let observed = loader
        .fetch_raw_stream_with_cancel_and_network_metadata(request.with_single_hop(), cancel)
        .await
        .map_err(format_network_error)?;
    Ok(observed.map_response(|response| {
        super::loaded_response::LoadedResponse::from_stream(response, loader.disk_pool())
    }))
}

fn browser_request_needs_redirect_checks(request: &Request) -> bool {
    matches!(
        request.browser_request_metadata(),
        Some(
            BrowserRequestMetadata::Fetch
                | BrowserRequestMetadata::Dictionary
                | BrowserRequestMetadata::EventSource
                | BrowserRequestMetadata::JsonModule
                | BrowserRequestMetadata::TextModule
                | BrowserRequestMetadata::Manifest
                | BrowserRequestMetadata::Script
                | BrowserRequestMetadata::StyleModule
                | BrowserRequestMetadata::Xhr,
        )
    ) && (request.request_mode == RequestMode::Cors || request.body_source_is_null())
        && request.request_origin().is_some()
}

pub(crate) struct ManualCorsRedirectState {
    request: Request,
    preflight_request_headers: Vec<(String, String)>,
}

impl ManualCorsRedirectState {
    pub(crate) fn new(request: Request, preflight_request_headers: Vec<(String, String)>) -> Self {
        Self {
            request,
            preflight_request_headers,
        }
    }

    pub(crate) fn request(&self) -> &Request {
        &self.request
    }

    fn preflight_request_headers(&self) -> &[(String, String)] {
        &self.preflight_request_headers
    }

    // Construct this copy at transport dispatch, after configuring Fetch
    // policy: a later with_redirect_mode(Follow) would enable runtime following.
    pub(crate) fn single_hop_transport_request(&self) -> Request {
        self.request.clone().with_single_hop()
    }

    pub(crate) async fn run_current_hop_preflight_unobserved(
        &self,
        loader: &ResourceRequestClient,
        cancel_handle: FetchCancelHandle,
    ) -> Result<(), String> {
        self.run_current_hop_preflight(loader, Some(cancel_handle), None)
            .await
    }

    async fn run_current_hop_preflight(
        &self,
        loader: &ResourceRequestClient,
        cancel_handle: Option<FetchCancelHandle>,
        preflight_observer: Option<&CorsPreflightNetworkObserver>,
    ) -> Result<(), String> {
        if self.request.request_mode == RequestMode::SameOrigin
            && self.request.has_cross_origin_url(&self.request.url)
        {
            return Err("same-origin request mode blocked a cross-origin URL".to_owned());
        }
        run_cors_preflight_if_needed(
            loader,
            self.request(),
            cancel_handle,
            self.preflight_request_headers(),
            preflight_observer,
        )
        .await
    }

    pub(crate) fn advance(
        &mut self,
        head: ResponseHead,
        network_response_extra_info: Option<NetworkResponseExtraInfo>,
        web_security_disabled: bool,
    ) -> Result<SubresourceResponseTransition, String> {
        self.advance_response(
            head,
            network_response_extra_info,
            moli_fetch::RedirectSource::Network,
            web_security_disabled,
        )
    }

    pub(crate) fn advance_service_worker_response(
        &mut self,
        head: ResponseHead,
        web_security_disabled: bool,
    ) -> Result<SubresourceResponseTransition, String> {
        self.advance_response(
            head,
            None,
            moli_fetch::RedirectSource::ServiceWorker,
            web_security_disabled,
        )
    }

    fn advance_response(
        &mut self,
        head: ResponseHead,
        network_response_extra_info: Option<NetworkResponseExtraInfo>,
        source: moli_fetch::RedirectSource,
        web_security_disabled: bool,
    ) -> Result<SubresourceResponseTransition, String> {
        let transition = advance_subresource_response(
            &mut self.request,
            head,
            source,
            network_response_extra_info,
            web_security_disabled,
        )?;
        if transition == SubresourceResponseTransition::FollowedRedirect {
            // Only author headers participate in preflight. In particular, a
            // redirected script must not acquire embedder/browser-added headers here.
            self.preflight_request_headers.retain(|(name, _)| {
                self.request
                    .request_headers
                    .iter()
                    .any(|(remaining, _)| name.eq_ignore_ascii_case(remaining))
            });
        }
        Ok(transition)
    }

    pub(crate) fn into_redirect_chain(self) -> Vec<RedirectInfo> {
        self.request.redirect_chain().to_vec()
    }
}

pub(super) async fn wait_for_request_upload(
    request: &Request,
    cancel: &FetchCancelHandle,
) -> Result<(), String> {
    if let Some(body) = request.upload_body() {
        tokio::select! {
            _ = cancel.cancelled() => return Err("Request upload was cancelled".to_owned()),
            result = body.transmission() => result.map_err(|error| error.to_string())?,
        }
    }
    Ok(())
}

async fn fetch_browser_subresource_with_cors_redirect_checks(
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<Response>, String> {
    if !request.auth_requires_buffered_transport() {
        let redirect_mode = request.redirect_mode();
        let observed = fetch_browser_subresource_raw_stream_with_cors_redirect_checks(
            &loader,
            request,
            cancel_handle,
            preflight_request_headers,
            preflight_observer,
            redirect_owner,
        )
        .await?;
        let (response, journal) = observed.into_parts_with_observation_journal();
        let response = if redirect_mode == RequestRedirectMode::Manual
            && is_redirect_status(response.status)
        {
            // The opaque redirect has no exposed body. Dropping its private
            // transfer must not delay delivery until an unused body ends.
            Response::from_head_and_text_body(response.head(), String::new())
                .with_network_request_extra_info(response.network_request_extra_info().cloned())
        } else {
            response
                .into_lossy_materialized_text_response()
                .await
                .map_err(format_network_error)?
        };
        return Ok(NetworkFetchResult::with_observation_journal(
            response, journal,
        ));
    }

    // Auth challenge-response and manual/error redirect compatibility still
    // use the buffered collector, which waits for each response's entire body.
    // Unfinished bodies can stall these paths until cancellation or timeout.
    // Covered by buffered_redirect_body_wait_is_cancellable_without_committing_completion
    // in moli-fetch/src/tests/response_progress.rs.
    let mut redirects = ManualCorsRedirectState::new(
        loader.bind_browser_site_context(request),
        preflight_request_headers,
    );
    let cancel_handle = cancel_handle.unwrap_or_default();
    let mut journal = NetworkObservationJournal::default();

    loop {
        let hop_cancel = cancel_handle.child_for_fetch_hop();
        redirects
            .run_current_hop_preflight(&loader, Some(hop_cancel.clone()), preflight_observer)
            .await?;
        let observed = fetch_once_with_network_metadata_unvalidated(
            &loader,
            redirects.single_hop_transport_request(),
            Some(hop_cancel.clone()),
        )
        .await;
        if observed.is_err() {
            invalidate_cors_preflight(&loader, redirects.request());
        }
        let observed = observed?;
        let (mut response, hop_journal) = observed.into_parts_with_observation_journal();
        let head = response.head();
        let extra_info = network_response_extra_info(&head, &hop_journal);
        journal.append(hop_journal);
        wait_for_request_upload(redirects.request(), &cancel_handle).await?;
        let transition = redirects.advance(head, extra_info, loader.web_security_disabled());
        if transition.is_err() {
            invalidate_cors_preflight(&loader, redirects.request());
        }
        match transition? {
            SubresourceResponseTransition::FinalResponse
            | SubresourceResponseTransition::ManualResponse { .. } => {
                let redirect_chain = redirects.into_redirect_chain();
                response.redirected = !redirect_chain.is_empty();
                response.redirect_chain = redirect_chain;
                cancel_handle.adopt_response_progress(&hop_cancel);
                return Ok(NetworkFetchResult::with_observation_journal(
                    response, journal,
                ));
            }
            SubresourceResponseTransition::FollowedRedirect => {
                if let Some(owner) = redirect_owner {
                    owner.admit(&cancel_handle).await?;
                }
            }
        }
    }
}

async fn fetch_browser_subresource_raw_stream_with_cors_redirect_checks(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<StreamingRawResponse>, String> {
    let mut redirects = ManualCorsRedirectState::new(
        loader.bind_browser_site_context(request),
        preflight_request_headers,
    );
    let cancel_handle = cancel_handle.unwrap_or_default();
    let mut journal = NetworkObservationJournal::default();

    loop {
        let hop_cancel = cancel_handle.child_for_fetch_hop();
        redirects
            .run_current_hop_preflight(loader, Some(hop_cancel.clone()), preflight_observer)
            .await?;
        let observed = loader
            .fetch_raw_stream_with_cancel_and_network_metadata(
                redirects.single_hop_transport_request(),
                hop_cancel.clone(),
            )
            .await;
        if observed.is_err() {
            invalidate_cors_preflight(loader, redirects.request());
        }
        let observed = observed.map_err(format_network_error)?;
        let (mut response, hop_journal) = observed.into_parts_with_observation_journal();
        let head = response.head();
        let extra_info = network_response_extra_info(&head, &hop_journal);
        journal.append(hop_journal);
        wait_for_request_upload(redirects.request(), &cancel_handle).await?;
        let transition = redirects.advance(head, extra_info, loader.web_security_disabled());
        if transition.is_err() {
            invalidate_cors_preflight(loader, redirects.request());
        }
        match transition? {
            SubresourceResponseTransition::FinalResponse
            | SubresourceResponseTransition::ManualResponse { .. } => {
                let redirect_chain = redirects.into_redirect_chain();
                response.redirected = !redirect_chain.is_empty();
                response.redirect_chain = redirect_chain;
                cancel_handle.adopt_response_progress(&hop_cancel);
                return Ok(NetworkFetchResult::with_observation_journal(
                    response, journal,
                ));
            }
            SubresourceResponseTransition::FollowedRedirect => {}
        }

        // Keep completed connections reusable without waiting for an unused,
        // unfinished redirect body or cancelling the logical request.
        response.discard_unused().await;
        if let Some(owner) = redirect_owner {
            owner.admit(&cancel_handle).await?;
        }
    }
}

pub(crate) fn next_redirect_url(
    final_url: &url::Url,
    status: u16,
    headers: &[(String, Vec<u8>)],
    redirect_count: usize,
) -> Result<Option<url::Url>, String> {
    if !is_redirect_status(status) {
        return Ok(None);
    }
    let Some(location) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
        .map(|(_, value)| moli_fetch::encode_redirect_location(value))
    else {
        return Ok(None);
    };
    if redirect_count >= MAX_MANUAL_CORS_REDIRECTS {
        return Err(format!("redirect limit exceeded for {final_url}"));
    }
    final_url
        .join(&location)
        .or_else(|_| url::Url::parse(&location))
        .map(|mut url| {
            if !location.contains('#') {
                url.set_fragment(final_url.fragment());
            }
            Some(url)
        })
        .map_err(|error| {
            format!("failed to resolve redirect location `{location}` from {final_url}: {error}")
        })
}

#[cfg(test)]
async fn fetch_browser_subresource_raw_stream_with_preflight_headers_and_network_metadata(
    loader: &ResourceRequestClient,
    request: Request,
    cancel: Option<FetchCancelHandle>,
    headers: Vec<(String, String)>,
) -> Result<NetworkFetchResult<StreamingRawResponse>, String> {
    fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
        loader, request, cancel, headers, None, None,
    )
    .await
    .map(|result| result.map_response(Resource::into_inner))
}

pub(crate) async fn fetch_browser_subresource_raw_stream_for_owner(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<StreamingRawResponse>, String> {
    fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
        None,
        redirect_owner,
    )
    .await
    .map(|result| result.map_response(Resource::into_inner))
}

pub(super) async fn fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    redirect_owner: Option<&RedirectOwner>,
) -> Result<NetworkFetchResult<Resource<StreamingRawResponse>>, String> {
    if let Some(preload) = loader.consume_document_preload(&request) {
        let response = crate::network::streaming_raw_response_from_local_response(
            preload.response().await?.response.into(),
        );
        return Ok(NetworkFetchResult::without_request_observation(
            Resource::uncached(response),
        ));
    }
    if browser_request_needs_redirect_checks(&request) || redirect_owner.is_some() {
        return fetch_browser_subresource_raw_stream_with_cors_redirect_checks(
            loader,
            request,
            cancel_handle,
            preflight_request_headers,
            preflight_observer,
            redirect_owner,
        )
        .await
        .map(|result| result.map_response(Resource::uncached));
    }
    // Borrow the loader so its fetch runtime stays alive until the caller drains
    // and finishes the returned StreamingRawResponse.
    let cancel_handle = cancel_handle.unwrap_or_default();
    let hop_cancel = cancel_handle.child_for_fetch_hop();
    run_cors_preflight_if_needed(
        loader,
        &request,
        Some(hop_cancel.clone()),
        &preflight_request_headers,
        preflight_observer,
    )
    .await?;
    let redirect_mode = request.redirect_mode();
    let cache_key = CorsPreflightCacheKey::for_request(&request);
    let result = loader
        .fetch_resource_with_network_metadata(request, hop_cancel)
        .await;
    if result.is_err()
        && let Some(key) = cache_key
    {
        loader
            .browser_resource_runtime()
            .cors_preflight_cache()
            .lock()
            .remove_key(&key);
    }
    let result = result.map_err(format_network_error)?;
    let response = &result.response().payload;
    validate_redirect_mode_parts(
        &response.final_url,
        response.status,
        &response.headers,
        redirect_mode,
    )?;
    cancel_handle.adopt_response_progress(&response.cancellation_handle());
    Ok(result)
}

pub(super) fn format_network_error(error: anyhow::Error) -> String {
    format!("{error:#}")
}

fn invalidate_cors_preflight(loader: &ResourceRequestClient, request: &Request) {
    loader
        .browser_resource_runtime()
        .cors_preflight_cache()
        .lock()
        .remove(request);
}

async fn run_cors_preflight_if_needed(
    loader: &ResourceRequestClient,
    request: &Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: &[(String, String)],
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
) -> Result<(), String> {
    request.check_mixed_content()?;
    if loader.web_security_disabled() {
        return Ok(());
    }
    let request_origin = request
        .browser_origin()
        .map_err(|error| error.to_string())?;
    if request.request_mode == RequestMode::Cors
        && let Some(preflight_headers) = cors_preflight_request_headers(
            request.has_cross_origin_url(&request.url),
            &request.url,
            &request.method,
            preflight_request_headers,
            request.use_cors_preflight(),
        )
    {
        let runtime = loader.browser_resource_runtime();
        let cache_disabled = loader.page_network_policy().cache_disabled();
        if !cache_disabled
            && runtime.cors_preflight_cache().lock().can_skip(
                request,
                preflight_request_headers,
                std::time::Instant::now(),
            )
        {
            return Ok(());
        }
        let observable_preflight_headers = preflight_headers.clone();
        let mut preflight_request = Request::new_browser_bytes(
            "OPTIONS",
            request.url.as_str(),
            None,
            preflight_headers,
            request_origin.clone(),
        )
        .map_err(|error| format!("cors preflight: failed to build request: {error}"))?
        // Preflight performs one HTTP exchange; a redirect is a
        // non-ok response, never another OPTIONS request.
        .with_redirect_mode(RequestRedirectMode::Manual)
        .with_credentials_mode(RequestCredentialsMode::SameOrigin)
        .with_cache_mode(request.cache_mode())
        .with_redirect_chain(request.redirect_chain().to_vec())
        .with_network_partition_key(request.network_partition_key().map(str::to_owned))
        .with_referrer_from(request);
        if let Some(initiator_url) = request.cookie_context.initiator_url.as_ref() {
            preflight_request = preflight_request.with_initiator_url(initiator_url);
        }
        if let Some(metadata) = request.browser_request_metadata() {
            preflight_request = preflight_request.with_browser_request_metadata(metadata);
        } else {
            preflight_request =
                preflight_request.with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        }

        let preflight_response = match fetch_response_head_once(
            loader,
            preflight_request,
            cancel_handle
                .as_ref()
                .map(FetchCancelHandle::child_for_subrequest),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                if let Some(observer) = preflight_observer {
                    observer.send_preflight_failure(
                        request.url.clone(),
                        moli_fetch::RequestHeaders::from_byte_strings(
                            &observable_preflight_headers,
                        )
                        .expect("observed request headers are ByteStrings"),
                        error.clone(),
                    );
                }
                return Err(error);
            }
        };
        if let Some(observer) = preflight_observer {
            observer.send_preflight_success(
                request.url.clone(),
                moli_fetch::RequestHeaders::from_byte_strings(&observable_preflight_headers)
                    .expect("observed request headers are ByteStrings"),
                &preflight_response,
            );
        }
        let result = validate_cors_preflight_response(
            &request.serialized_origin(),
            request.credentials_mode,
            &request.method,
            preflight_request_headers,
            preflight_response.status,
            &preflight_response.headers,
            request.use_cors_preflight(),
        )?;
        runtime
            .cors_preflight_cache()
            .lock()
            .insert(request, result, std::time::Instant::now());
    }
    Ok(())
}

pub(crate) fn observe_async_xhr_upload(
    request: Request,
    completion_tx: &RendererResourceCompletionSender,
    internal_id: u64,
) -> Request {
    let mut request = request;
    if request.browser_request_metadata() == Some(BrowserRequestMetadata::Xhr)
        && request.upload_observer().is_none()
        && let Some(body) = request.body.as_ref()
    {
        let upload_tx = completion_tx.clone();
        let observer = moli_fetch::UploadObserver::new_browser(body.len() as u64, move |report| {
            let _ = upload_tx.send_async_subresource_event(AsyncSubresourceFetchEvent::Upload {
                internal_id,
                report,
            });
        });
        request = request.with_upload_observer(observer);
    }
    request
}

pub(crate) fn spawn_async_subresource_fetch(
    task_runner: crate::network::RendererResourceTaskRunner,
    completion_tx: RendererResourceCompletionSender,
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    internal_id: u64,
    network_context: AsyncSubresourceNetworkContext,
    request_url: url::Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    redirect_owner: Option<RedirectOwner>,
) {
    let request_body = request.body.clone();
    let request = completion_tx.observe_subresource_request(&loader, request, internal_id);
    let parkable_image_manager = matches!(
        request.browser_request_metadata(),
        Some(BrowserRequestMetadata::Image)
    )
    .then(|| loader.parkable_image_manager(&task_runner));
    let request = observe_async_xhr_upload(request, &completion_tx, internal_id);
    // Box this large transport future before moving it through the runner.
    // Service Worker fallback can submit it from a nested completion frame.
    task_runner.spawn(Box::pin(async move {
        if let Some(preload) = loader.consume_document_preload(&request) {
            let completion = preload.into_completion(internal_id, request).await;
            let _ = completion_tx.send_async_subresource(completion);
            return;
        }
        let preflight_observer =
            CorsPreflightNetworkObserver::new(completion_tx.clone(), network_context);
        let redirect_mode = request.redirect_mode();
        let auth_requires_buffered_transport = request.auth_requires_buffered_transport();
        let can_stream_subresource_body = matches!(
            request.browser_request_metadata(),
            Some(
                BrowserRequestMetadata::Fetch
                    | BrowserRequestMetadata::EventSource
                    | BrowserRequestMetadata::JsonModule
                    | BrowserRequestMetadata::TextModule
                    | BrowserRequestMetadata::Manifest
                    | BrowserRequestMetadata::StyleModule
                    | BrowserRequestMetadata::Xhr,
            )
        ) && request.transport_follows_redirects();
        let can_collect_image_body =
            parkable_image_manager.is_some() && request.transport_follows_redirects();
        if moli_trace::cdp_runtime_trace_enabled() {
            let requires_cors_redirect_checks = browser_request_needs_redirect_checks(&request);
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url = %request.url,
                method = %request.method,
                browser_request_metadata = ?request.browser_request_metadata(),
                request_mode = ?request.request_mode,
                redirect_handling = ?request.redirect_handling(),
                auth_requires_buffered_transport,
                requires_cors_redirect_checks,
                can_stream_subresource_body,
                can_collect_image_body,
                stage = "async_subresource_transport_selected",
            );
        }
        if !auth_requires_buffered_transport && can_collect_image_body {
            let result = fetch_browser_image_into_parkable(
                &loader,
                request,
                cancel_handle,
                preflight_request_headers,
                Some(&preflight_observer),
                parkable_image_manager
                    .expect("an image transport selection must retain its parkable manager"),
            )
            .await;
            let _ = completion_tx.send_async_subresource(AsyncSubresourceFetchCompletion {
                internal_id,
                request_url,
                request_method,
                request_headers,
                request_body,
                response_status_text: None,
                skip_fetch_security_validation: false,
                response_filter: None,
                network_error_text: None,
                result: crate::types::AsyncSubresourceFetchResult::from_image_result(result),
            });
            return;
        }
        // Integrity applies before response handover, including metadata that
        // the SRI parser later ignores. Never resolve fetch at the headers.
        let integrity_requires_full_body = request
            .subresource_request_metadata()
            .and_then(|metadata| metadata.integrity.as_deref())
            .is_some_and(|integrity| !integrity.is_empty());
        if auth_requires_buffered_transport
            || !can_stream_subresource_body
            || integrity_requires_full_body
        {
            let result = fetch_browser_subresource_with_preflight_headers_and_observer(
                loader,
                request,
                cancel_handle,
                preflight_request_headers,
                Some(&preflight_observer),
                redirect_owner.as_ref(),
            )
            .await
            .map(|observed| {
                let (response, request_observation) = observed.into_parts();
                crate::protocol_types::NavigationResponse::from(response)
                    .with_network_request_headers(
                        request_observation.map(|observation| observation.into_headers()),
                    )
            });
            let _ = completion_tx.send_async_subresource(AsyncSubresourceFetchCompletion {
                internal_id,
                request_url,
                request_method,
                request_headers,
                request_body,
                response_status_text: None,
                skip_fetch_security_validation: false,
                response_filter: (redirect_mode == RequestRedirectMode::Manual
                    && result.as_ref().is_ok_and(|response| {
                        matches!(response.status, 301 | 302 | 303 | 307 | 308)
                    }))
                .then_some(crate::types::FetchResponseType::OpaqueRedirect.into()),
                network_error_text: None,
                result: result.into(),
            });
            return;
        }

        fetch_browser_subresource_streaming_with_preflight_headers(
            completion_tx,
            loader,
            request,
            cancel_handle,
            preflight_request_headers,
            Some(&preflight_observer),
            redirect_owner.as_ref(),
            internal_id,
            request_url,
            request_method,
            request_headers,
            request_body,
        )
        .await;
    }));
}

async fn fetch_browser_image_into_parkable(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    manager: moli_parkable_image::ParkableImageManager,
) -> Result<(crate::protocol_types::NavigationResponse, EncodedImage), String> {
    let observed = fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
        loader,
        request,
        cancel_handle,
        preflight_request_headers,
        preflight_observer,
        None,
    )
    .await?;
    collect_image_response_into_parkable(observed, manager).await
}

pub(crate) async fn collect_image_response_into_parkable(
    observed: NetworkFetchResult<Resource<StreamingRawResponse>>,
    manager: moli_parkable_image::ParkableImageManager,
) -> Result<(crate::protocol_types::NavigationResponse, EncodedImage), String> {
    let (mut resource, request_observation) = observed.into_parts();
    let head = resource.payload.head();
    let mut encoded = Vec::new();
    while let Some(bytes) = resource.payload.next_chunk().await {
        // A materialized cache hit arrives as one chunk. Give it to the
        // parkable image directly instead of copying the whole body again.
        if encoded.is_empty() {
            encoded = bytes;
        } else {
            encoded.extend_from_slice(&bytes);
        }
    }
    resource
        .payload
        .finish()
        .await
        .map_err(format_network_error)?;
    let encoded = resource.map(|_| manager.from_frozen_bytes(encoded));
    let response = crate::protocol_types::NavigationResponse::from_head_and_body(
        head,
        String::new(),
        Vec::new(),
    )
    .with_network_request_headers(
        request_observation.map(|observation| observation.into_headers()),
    );
    Ok((response, encoded))
}

async fn fetch_browser_subresource_streaming_with_preflight_headers(
    completion_tx: RendererResourceCompletionSender,
    loader: ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
    preflight_request_headers: Vec<(String, String)>,
    preflight_observer: Option<&CorsPreflightNetworkObserver>,
    redirect_owner: Option<&RedirectOwner>,
    internal_id: u64,
    request_url: url::Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    request_body: Option<moli_fetch::RequestBody>,
) {
    let body_source_id = new_network_body_source_id();
    let is_xhr = matches!(
        request.browser_request_metadata(),
        Some(BrowserRequestMetadata::Xhr)
    );
    let observed = fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
        &loader,
        request,
        cancel_handle,
        preflight_request_headers,
        preflight_observer,
        redirect_owner,
    )
    .await;
    // A failure before headers and a streaming start are mutually exclusive.
    // Move the original request metadata into the one event we send.
    let observed = match observed {
        Ok(observed) => observed.map_response(Resource::into_inner),
        Err(error) => {
            let _ = completion_tx.send_async_subresource(AsyncSubresourceFetchCompletion {
                internal_id,
                request_url,
                request_method,
                request_headers,
                request_body,
                response_status_text: None,
                skip_fetch_security_validation: false,
                response_filter: None,
                network_error_text: None,
                result: crate::types::AsyncSubresourceFetchResult::Failure(error),
            });
            return;
        }
    };
    let (response, request_observation) = observed.into_parts();
    let head = response.head();
    let mut body = crate::network::ResourceInterceptionBody::new(response, loader.disk_pool());
    if is_xhr {
        body.prepare_xhr_delivery();
    }
    let started = completion_tx.send_async_subresource_event(
        AsyncSubresourceFetchEvent::StreamingStarted(Box::new(AsyncSubresourceStreamingStarted {
            capture: Some(body.clone()),
            skip_fetch_security_validation: false,
            response_filter: None,
            internal_id,
            request_url,
            request_method,
            request_headers,
            request_body,
            body_source_id,
            head,
            network_request_headers: request_observation
                .map(|observation| observation.into_headers()),
        })),
    );
    if started.is_err() {
        body.cancel();
        return;
    }

    let result = deliver_document_body(&completion_tx, body_source_id, &body, None).await;
    let _ = completion_tx.send_async_subresource_event(
        AsyncSubresourceFetchEvent::StreamingFinished(AsyncSubresourceStreamingFinished {
            internal_id,
            body_source_id,
            result,
        }),
    );
}

/// Read only after the Page's networking queue has room for another chunk.
/// The queued task holds the permit until the owner consumes or retires it.
pub(crate) async fn deliver_document_body(
    completion_tx: &RendererResourceCompletionSender,
    body_source_id: NetworkBodySourceId,
    body: &crate::network::ResourceInterceptionBody,
    request_cancel: Option<&FetchCancelHandle>,
) -> Result<(), String> {
    let body_cancel = body.cancellation_handle();
    // Keep each waiter registered while reading successive chunks. If the
    // body owns cancellation, the first branch already watches that token.
    let watch_body = request_cancel.is_some();
    let cancelled = request_cancel.unwrap_or(&body_cancel).cancelled();
    let body_cancelled = body_cancel.cancelled();
    tokio::pin!(cancelled, body_cancelled);
    let capacity = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
    let mut delivered = 0;
    loop {
        let (permit, bytes, eof) = tokio::select! {
            biased;
            () = &mut cancelled => {
                body.cancel();
                return Err(ABORTED_ERROR_TEXT.to_owned());
            }
            () = &mut body_cancelled, if watch_body => return Err(ABORTED_ERROR_TEXT.to_owned()),
            chunk = async {
                let permit = capacity
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("stream capacity stays open");
                let (bytes, eof) = body
                    .read_chunk(delivered, 64 * 1024)
                    .await
                    .map_err(format_network_error)?;
                Ok::<_, String>((permit, bytes, eof))
            } => chunk?,
        };
        if !bytes.is_empty() {
            delivered += bytes.len();
            if completion_tx
                .send_async_subresource_event(AsyncSubresourceFetchEvent::StreamingChunk(
                    AsyncSubresourceStreamingChunk {
                        capacity: Some(permit),
                        body_source_id,
                        bytes,
                    },
                ))
                .is_err()
            {
                body.cancel();
                return Err("body delivery owner is closed".to_owned());
            }
        }
        if eof {
            return Ok(());
        }
    }
}

async fn fetch_once(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<Response, String> {
    fetch_once_with_network_metadata(loader, request, cancel_handle)
        .await
        .map(NetworkFetchResult::into_response)
}

async fn fetch_once_with_network_metadata(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<NetworkFetchResult<Response>, String> {
    let redirect_mode = request.redirect_mode();
    let result =
        fetch_once_with_network_metadata_unvalidated(loader, request, cancel_handle).await?;
    let (response, request_observation) = result.into_parts();
    let response = validate_redirect_mode_response(response, redirect_mode)?;
    Ok(NetworkFetchResult::new(response, request_observation))
}

async fn fetch_once_with_network_metadata_unvalidated(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<NetworkFetchResult<Response>, String> {
    let result = match cancel_handle {
        Some(cancel_handle) => loader
            .fetch_text_stream_with_cancel_and_network_metadata(request, cancel_handle)
            .await
            .map_err(format_network_error),
        None => loader
            .fetch_text_stream_with_network_metadata(request)
            .await
            .map_err(format_network_error),
    }?;
    Ok(result)
}

async fn fetch_response_head_once(
    loader: &ResourceRequestClient,
    request: Request,
    cancel_handle: Option<FetchCancelHandle>,
) -> Result<ResponseHead, String> {
    let cancel_handle = cancel_handle.unwrap_or_default().child_for_subrequest();
    // Challenge-response auth retries are completed inside libcurl on the
    // buffered path. Preemptive Basic auth can still use the streaming head
    // path because credentials are already represented as request headers.
    if request.auth_requires_buffered_transport() {
        return fetch_once(loader, request, Some(cancel_handle))
            .await
            .map(|response| response.head());
    }

    let response = loader
        .fetch_raw_stream_with_cancel(request, cancel_handle)
        .await
        .map_err(format_network_error)?;
    // Authorization uses only the head. Retire completed IO without aborting a
    // reusable connection; an unfinished (possibly endless) body is cancelled.
    let head = response.head();
    response.discard_unused().await;
    Ok(head)
}

fn validate_redirect_mode_response(
    response: Response,
    redirect_mode: RequestRedirectMode,
) -> Result<Response, String> {
    validate_redirect_mode_parts(
        &response.final_url,
        response.status,
        &response.headers,
        redirect_mode,
    )?;
    Ok(response)
}

#[cfg(test)]
fn validate_redirect_mode_response_head(
    head: &ResponseHead,
    redirect_mode: RequestRedirectMode,
) -> Result<(), String> {
    validate_redirect_mode_parts(&head.final_url, head.status, &head.headers, redirect_mode)
}

fn validate_redirect_mode_parts(
    final_url: &url::Url,
    status: u16,
    headers: &[(String, Vec<u8>)],
    redirect_mode: RequestRedirectMode,
) -> Result<(), String> {
    if redirect_mode == RequestRedirectMode::Manual {
        return Ok(());
    }
    if redirect_mode == RequestRedirectMode::Error && is_redirect_status(status) {
        return Err(redirect_mode_error_message(final_url));
    }
    // Auto-following transports can return a redirect head when its Location
    // cannot be parsed. Manual mode never resolves that private URL.
    let _ = next_redirect_url(final_url, status, headers, 0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_task_queue::RendererResourceCompletionTestHarness;
    use anyhow::Result;
    use moli_fetch::FetchConfig;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use url::Url;

    async fn read_http_request_text(stream: &mut tokio::net::TcpStream) -> Result<String> {
        Ok(String::from_utf8(read_http_request_bytes(stream).await?)?)
    }

    async fn read_http_request_bytes(stream: &mut tokio::net::TcpStream) -> Result<Vec<u8>> {
        let mut request = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            let read = stream.read(&mut byte).await?;
            if read == 0 {
                anyhow::bail!("client closed before sending complete request");
            }
            request.push(byte[0]);
            if request.ends_with(b"\r\n\r\n") {
                return Ok(request);
            }
        }
    }

    #[test]
    fn redirect_location_preserves_raw_bytes_and_existing_escapes() {
        let base = Url::parse("https://redirect.test/start").unwrap();
        for (location, expected) in [
            (b"/final?utf8=\xe2\x98\x83".as_slice(), "utf8=%E2%98%83"),
            (b"/final?bad=\xff".as_slice(), "bad=%FF"),
            (
                b"/final?%e2%98%83\xe2\x98\x83".as_slice(),
                "%e2%98%83%E2%98%83",
            ),
        ] {
            let headers = vec![("Location".to_owned(), location.to_vec())];
            let target = next_redirect_url(&base, 302, &headers, 0).unwrap().unwrap();
            assert_eq!(target.query(), Some(expected));
            assert!(
                next_redirect_url(&base, 200, &headers, 0)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn manual_cors_redirect_state_rewrites_request_and_next_preflight_headers() -> Result<()> {
        let request_headers = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("X-Challenge".to_owned(), "yes".to_owned()),
        ];
        let request = Request::new(
            "POST",
            "https://origin.test/start",
            Some("payload".to_owned()),
            request_headers.clone(),
        )?
        .with_initiator_url(&Url::parse("https://origin.test/page")?)
        .with_request_origin(moli_url::WebOrigin::from_url(&Url::parse(
            "https://origin.test/page",
        )?))
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr);
        let mut redirects = ManualCorsRedirectState::new(request, request_headers);

        let transition = redirects
            .advance(
                ResponseHead {
                    status_text: None,
                    final_url: Url::parse("https://origin.test/start")?,
                    status: 303,
                    headers: vec![("Location".to_owned(), b"https://target.test/final".to_vec())],
                    request_cookie_report: None,
                    request_include_credentials: false,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                Some(NetworkResponseExtraInfo {
                    request_extra_info: moli_fetch::NetworkRequestExtraInfo {
                        headers: Vec::new(),
                        cookie_report: Default::default(),
                    },
                    status: 303,
                    headers: vec![("Location".to_owned(), b"https://target.test/final".to_vec())],
                    cookie_set_reports: Vec::new(),
                }),
                false,
            )
            .map_err(anyhow::Error::msg)?;

        assert_eq!(transition, SubresourceResponseTransition::FollowedRedirect);
        assert_eq!(
            redirects.request().url.as_str(),
            "https://target.test/final"
        );
        assert_eq!(redirects.request().method, "GET");
        assert!(redirects.request().body.is_none());
        assert_eq!(
            redirects.preflight_request_headers(),
            &[("X-Challenge".to_owned(), "yes".to_owned())]
        );
        assert_eq!(redirects.request().redirect_chain().len(), 1);
        assert_eq!(redirects.request().redirect_chain()[0].status, 303);
        assert!(redirects.request().redirect_chain()[0].network_extra_info_available);
        Ok(())
    }

    #[test]
    fn manual_cors_redirect_policy_blocks_before_next_hop_preflight() -> Result<()> {
        let current_url = Url::parse("https://origin.test/start")?;
        let request = Request::get(current_url.as_str())?
            .with_request_origin(moli_url::WebOrigin::from_url(&current_url))
            .with_redirect_policy(moli_fetch::RequestRedirectPolicy::new(|_, _| {
                anyhow::bail!("CSP denied next hop")
            }));
        let mut redirects = ManualCorsRedirectState::new(request, Vec::new());
        let error = redirects
            .advance(
                ResponseHead {
                    request_include_credentials: false,
                    final_url: current_url.clone(),
                    status: 302,
                    status_text: None,
                    headers: vec![("Location".to_owned(), b"https://target.test/final".to_vec())],
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    network_metadata: Default::default(),
                    preload_state: Default::default(),
                },
                None,
                false,
            )
            .unwrap_err();
        assert!(error.contains("CSP denied next hop"), "{error}");
        assert_eq!(redirects.request().url, current_url);
        assert!(redirects.request().redirect_chain().is_empty());
        Ok(())
    }

    #[test]
    fn follow_rejects_an_invalid_final_redirect_location_without_parsing_manual_redirects() {
        let url = Url::parse("https://origin.test/source").unwrap();
        let mut head = ResponseHead {
            request_include_credentials: false,

            final_url: url.clone(),
            status: 302,
            status_text: None,
            headers: vec![("Location".to_owned(), b"http://[".to_vec())],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            preload_state: Default::default(),
            negotiated_http_version: None,
        };
        for mode in [RequestRedirectMode::Follow, RequestRedirectMode::Error] {
            assert!(validate_redirect_mode_response_head(&head, mode).is_err());
        }
        assert!(validate_redirect_mode_response_head(&head, RequestRedirectMode::Manual).is_ok());
        head.status = 200;
        assert!(validate_redirect_mode_response_head(&head, RequestRedirectMode::Follow).is_ok());
    }

    #[test]
    fn single_hop_cors_redirects_preserve_follow_manual_and_error_policy() -> Result<()> {
        let current_url = Url::parse("https://origin.test/start")?;
        let next_url = current_url.join("/final")?;
        for mode in [
            RequestRedirectMode::Follow,
            RequestRedirectMode::Manual,
            RequestRedirectMode::Error,
        ] {
            let request = Request::get(current_url.as_str())?
                .with_request_origin(moli_url::WebOrigin::from_url(&current_url))
                .with_redirect_mode(mode);
            let mut redirects = ManualCorsRedirectState::new(request, Vec::new());
            let hop = redirects.single_hop_transport_request();
            assert!(!hop.transport_follows_redirects());
            assert_eq!(hop.redirect_mode(), mode);

            let transition = redirects.advance(
                ResponseHead {
                    final_url: current_url.clone(),
                    status: 307,
                    status_text: Some("Temporary Redirect".to_owned()),
                    headers: vec![("location".to_owned(), b"/final".to_vec())],
                    request_cookie_report: None,
                    request_include_credentials: false,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                None,
                false,
            );
            match mode {
                RequestRedirectMode::Follow => {
                    assert_eq!(
                        transition.map_err(anyhow::Error::msg)?,
                        SubresourceResponseTransition::FollowedRedirect
                    );
                    assert_eq!(redirects.request().url, next_url);
                }
                RequestRedirectMode::Manual => {
                    assert_eq!(
                        transition.map_err(anyhow::Error::msg)?,
                        SubresourceResponseTransition::ManualResponse {
                            response_url: current_url.clone(),
                        }
                    );
                    assert_eq!(redirects.request().url, current_url);
                }
                RequestRedirectMode::Error => {
                    assert!(transition.unwrap_err().contains("redirect mode error"));
                    assert_eq!(redirects.request().url, current_url);
                }
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cors_preflight_preserves_fetch_referrer_and_policy() -> Result<()> {
        let initiator = Url::parse("http://origin.test/context/page?x=1#fragment")?;
        for (referrer, policy, document_policy, expected) in [
            ("", Some("unsafe-url"), None, None),
            (
                "about:client",
                Some("unsafe-url"),
                None,
                Some("http://origin.test/context/page?x=1"),
            ),
            (
                "http://user:secret@origin.test/selected?q=1#private",
                Some("unsafe-url"),
                None,
                Some("http://origin.test/selected?q=1"),
            ),
            (
                "http://origin.test/selected",
                Some("origin"),
                None,
                Some("http://origin.test/"),
            ),
            (
                "http://origin.test/selected",
                None,
                Some("unsafe-url"),
                Some("http://origin.test/selected"),
            ),
            (
                "http://origin.test/selected",
                Some("no-referrer"),
                Some("unsafe-url"),
                None,
            ),
            (
                "http://origin.test/selected",
                None,
                Some("no-referrer"),
                None,
            ),
            (
                "http://origin.test/selected",
                None,
                None,
                Some("http://origin.test/"),
            ),
        ] {
            for streaming in [false, true] {
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let url = format!("http://{}/echo", listener.local_addr()?);
                let server = tokio::spawn(async move {
                    let mut requests = Vec::new();
                    for _ in 0..2 {
                        let (mut socket, _) = listener.accept().await?;
                        requests.push(read_http_request_text(&mut socket).await?);
                        socket.write_all(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: http://origin.test\r\nAccess-Control-Allow-Methods: GET\r\nAccess-Control-Allow-Headers: x-probe\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await?;
                    }
                    anyhow::Ok(requests)
                });
                let headers = vec![("X-Probe".to_owned(), "preflight".to_owned())];
                let request = Request::new_browser_bytes(
                    "GET",
                    &url,
                    None,
                    headers.clone(),
                    (&initiator).into(),
                )?
                .with_initiator_url(&initiator)
                .with_credentials_mode(RequestCredentialsMode::SameOrigin)
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch)
                .with_subresource_request_metadata(moli_fetch::SubresourceRequestMetadata {
                    referrer_policy: policy.map(str::to_owned),
                    document_referrer_policy: document_policy.map(str::to_owned),
                    ..Default::default()
                })
                .with_fetch_referrer(referrer)?;
                let mut config = FetchConfig::default();
                config.set_http_no_proxy(Some("*".to_owned()));
                let owner = ResourceRequestClient::new(&config)?;
                let loader = owner.handle();
                let (head, body) = if streaming {
                    fetch_browser_subresource_raw_stream_with_preflight_headers_and_network_metadata(&loader, request, None, headers)
                        .await.map_err(anyhow::Error::msg)?.into_response().into_body()
                } else {
                    fetch_browser_subresource_with_preflight_and_network_metadata(
                        loader, request, None,
                    )
                    .await
                    .map_err(anyhow::Error::msg)?
                    .into_response()
                    .into_body()
                };
                assert_eq!(head.status, 200);
                assert_eq!(body.into_materialized_bytes().await?, b"ok");
                let requests = tokio::time::timeout(Duration::from_secs(5), server).await???;
                for (request, method) in requests.iter().zip(["OPTIONS", "GET"]) {
                    assert!(request.starts_with(&format!("{method} /echo HTTP/1.1\r\n")));
                    let header = |wanted: &str| {
                        request
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
                            .map(|(_, value)| value.trim())
                    };
                    assert_eq!(
                        header("referer"),
                        expected,
                        "{method}, {referrer}, {policy:?}, {document_policy:?}, streaming={streaming}"
                    );
                    assert_eq!(header("origin"), Some("http://origin.test"));
                    assert_eq!(header("sec-fetch-site"), Some("cross-site"));
                }
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cors_preflight_uses_streaming_head_response_without_a_referrer_url() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut navigation, _) = listener.accept().await.unwrap();
            let initial = read_http_request_text(&mut navigation).await.unwrap();
            assert!(initial.starts_with("GET / HTTP/1.1"));
            assert!(
                initial
                    .to_ascii_lowercase()
                    .contains("\r\ncookie: session=literal\r\n")
            );
            navigation
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            drop(navigation);
            let (mut preflight, _) = listener.accept().await.unwrap();
            let preflight_request = read_http_request_text(&mut preflight).await.unwrap();
            assert!(preflight_request.starts_with("OPTIONS /resource HTTP/1.1"));
            assert!(
                preflight_request
                    .to_ascii_lowercase()
                    .contains("\r\norigin: http://origin.test\r\n")
            );
            assert!(
                !preflight_request
                    .to_ascii_lowercase()
                    .contains("\r\nreferer:")
            );
            assert!(
                !preflight_request
                    .to_ascii_lowercase()
                    .contains("\r\ncookie:"),
                "preflight must omit configured cookie literals: {preflight_request}"
            );
            assert!(
                preflight_request
                    .to_ascii_lowercase()
                    .contains("access-control-request-method: put")
            );
            let preflight_body = "preflight body is not needed by validation";
            let preflight_response = format!(
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Access-Control-Allow-Origin: http://origin.test\r\n",
                    "Access-Control-Allow-Credentials: true\r\n",
                    "Access-Control-Allow-Methods: PUT\r\n",
                    "Access-Control-Allow-Headers: x-test\r\n",
                    "Content-Length: {}\r\n",
                    "Connection: close\r\n",
                    "\r\n",
                    "{}"
                ),
                preflight_body.len(),
                preflight_body
            );
            preflight
                .write_all(preflight_response.as_bytes())
                .await
                .unwrap();

            let (mut actual, _) = listener.accept().await.unwrap();
            let actual_request = read_http_request_text(&mut actual).await.unwrap();
            assert!(actual_request.starts_with("PUT /resource HTTP/1.1"));
            assert!(
                actual_request
                    .to_ascii_lowercase()
                    .contains("\r\ncookie: session=literal\r\n"),
                "the credentialed request must retain the configured cookie: {actual_request}"
            );
            assert!(
                actual_request
                    .to_ascii_lowercase()
                    .contains("\r\norigin: http://origin.test\r\n")
            );
            let body = "ok";
            let response = format!(
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Access-Control-Allow-Origin: http://origin.test\r\n",
                    "Access-Control-Allow-Credentials: true\r\n",
                    "Content-Length: {}\r\n",
                    "Connection: close\r\n",
                    "\r\n",
                    "{}"
                ),
                body.len(),
                body
            );
            actual.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = FetchConfig::default();
        config.set_additional_cookies(Some("session=literal".to_owned()));
        let loader_owner = ResourceRequestClient::new(&config)?;
        let loader = loader_owner.handle();
        loader
            .fetch(
                Request::get(&format!("http://{addr}/"))?
                    .with_request_origin(moli_url::WebOrigin::Opaque),
            )
            .await?;
        let request = Request::new(
            "PUT",
            &format!("http://{addr}/resource"),
            None,
            vec![("X-Test".to_owned(), "yes".to_owned())],
        )?
        .with_request_origin(moli_url::WebOrigin::from_url(&Url::parse(
            "http://origin.test/page",
        )?))
        .with_credentials_mode(RequestCredentialsMode::Include)
        .with_browser_request_metadata(BrowserRequestMetadata::Fetch);

        let response = fetch_browser_subresource_with_preflight(loader, request, None)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(response.status, 200);
        assert_eq!(response.body_text(), "ok");

        server.await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn preflight_body_cancellation_does_not_commit_or_cancel_the_final_response() -> Result<()>
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (send_tail_tx, send_tail_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut preflight, _) = listener.accept().await?;
            assert!(
                read_http_request_text(&mut preflight)
                    .await?
                    .starts_with("OPTIONS ")
            );
            preflight
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Access-Control-Allow-Origin: http://origin.test\r\n",
                        "Access-Control-Allow-Methods: PUT\r\n",
                        "Access-Control-Allow-Headers: x-test\r\n",
                        "Content-Length: 100\r\n",
                        "Connection: close\r\n\r\n",
                    )
                    .as_bytes(),
                )
                .await?;

            // Keep the preflight body unfinished until the actual request is
            // received. Waiting for that body would deadlock this exchange.
            let (mut actual, _) = listener.accept().await?;
            assert!(
                read_http_request_text(&mut actual)
                    .await?
                    .starts_with("PUT ")
            );
            let mut byte = [0_u8; 1];
            assert_eq!(preflight.read(&mut byte).await?, 0);
            actual
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Access-Control-Allow-Origin: http://origin.test\r\n",
                        "Content-Length: 4\r\n",
                        "Connection: close\r\n\r\n",
                        "bo",
                    )
                    .as_bytes(),
                )
                .await?;
            send_tail_rx.await?;
            actual.write_all(b"dy").await?;
            Ok::<_, anyhow::Error>(())
        });

        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_headers = vec![("X-Test".to_owned(), "yes".to_owned())];
        let request = Request::new(
            "PUT",
            &format!("http://{addr}/resource"),
            None,
            request_headers.clone(),
        )?
        .with_request_origin(moli_url::WebOrigin::from_url(&Url::parse(
            "http://origin.test/page",
        )?))
        .with_credentials_mode(RequestCredentialsMode::SameOrigin)
        .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        let cancel = FetchCancelHandle::new();
        let observed = tokio::time::timeout(
            Duration::from_secs(5),
            fetch_browser_subresource_raw_stream_with_preflight_headers_and_network_metadata(
                &loader,
                request,
                Some(cancel.clone()),
                request_headers,
            ),
        )
        .await?
        .map_err(anyhow::Error::msg)?;
        let mut response = observed.into_response();
        assert_eq!(response.status, 200);
        assert!(!cancel.is_cancelled());
        assert!(!cancel.response_completion_is_committed());

        send_tail_tx.send(()).unwrap();
        let mut body = Vec::new();
        while let Some(chunk) = response.next_chunk().await {
            body.extend_from_slice(&chunk);
        }
        response.finish().await?;
        assert_eq!(body, b"body");
        assert!(cancel.response_completion_is_committed());
        assert!(!cancel.cancel_if_response_pending());
        assert!(!cancel.is_cancelled());
        server.await??;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn discarded_redirect_and_preflight_bodies_do_not_block_final_response_cancellation()
    -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let target = format!("http://localhost:{}/final", addr.port());
        let server_origin = origin.clone();
        let server_target = target.clone();
        let server = tokio::spawn(async move {
            let (mut redirect, _) = listener.accept().await?;
            assert!(
                read_http_request_text(&mut redirect)
                    .await?
                    .starts_with("GET /start ")
            );
            redirect
                .write_all(
                    format!(
                        concat!(
                            "HTTP/1.1 307 Temporary Redirect\r\n",
                            "Location: {}\r\n",
                            "Content-Length: 100\r\n",
                            "Connection: close\r\n\r\n",
                        ),
                        server_target
                    )
                    .as_bytes(),
                )
                .await?;

            let (mut preflight, _) = listener.accept().await?;
            assert!(
                read_http_request_text(&mut preflight)
                    .await?
                    .starts_with("OPTIONS /final ")
            );
            preflight
                .write_all(
                    format!(
                        concat!(
                            "HTTP/1.1 200 OK\r\n",
                            "Access-Control-Allow-Origin: {}\r\n",
                            "Access-Control-Allow-Methods: GET\r\n",
                            "Access-Control-Allow-Headers: x-test\r\n",
                            "Content-Length: 100\r\n",
                            "Connection: close\r\n\r\n",
                        ),
                        server_origin
                    )
                    .as_bytes(),
                )
                .await?;

            let (mut actual, _) = listener.accept().await?;
            assert!(
                read_http_request_text(&mut actual)
                    .await?
                    .starts_with("GET /final ")
            );
            let mut byte = [0_u8; 1];
            assert_eq!(redirect.read(&mut byte).await?, 0);
            assert_eq!(preflight.read(&mut byte).await?, 0);
            actual
                .write_all(
                    format!(
                        concat!(
                            "HTTP/1.1 200 OK\r\n",
                            "Access-Control-Allow-Origin: {}\r\n",
                            "Content-Length: 4\r\n",
                            "Connection: close\r\n\r\n",
                            "bo",
                        ),
                        server_origin
                    )
                    .as_bytes(),
                )
                .await?;
            assert_eq!(actual.read(&mut byte).await?, 0);
            Ok::<_, anyhow::Error>(())
        });

        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let document = Url::parse(&format!("{origin}/page"))?;
        let headers = vec![("X-Test".to_owned(), "yes".to_owned())];
        let request = Request::new("GET", &format!("{origin}/start"), None, headers.clone())?
            .with_initiator_url(&document)
            .with_request_origin(moli_url::WebOrigin::from_url(&document))
            .with_credentials_mode(RequestCredentialsMode::SameOrigin)
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        let cancel = FetchCancelHandle::new();
        let observed = tokio::time::timeout(
            Duration::from_secs(5),
            fetch_browser_subresource_raw_stream_with_cors_redirect_checks(
                &loader,
                request,
                Some(cancel.clone()),
                headers,
                None,
                None,
            ),
        )
        .await?
        .map_err(anyhow::Error::msg)?;
        let mut response = observed.into_response();
        assert_eq!(response.final_url.as_str(), target);
        assert_eq!(response.redirect_chain.len(), 1);
        assert!(!cancel.is_cancelled());
        assert!(!cancel.response_completion_is_committed());
        assert!(cancel.cancel_if_response_pending());
        assert!(response.cancellation_handle().is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_secs(5), response.finish())
                .await?
                .is_err()
        );
        assert!(!cancel.response_completion_is_committed());
        tokio::time::timeout(Duration::from_secs(5), server).await???;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn buffered_xhr_discards_unfinished_redirect_and_preflight_bodies() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let source_origin = format!("http://127.0.0.1:{}", addr.port());
        let target_url = format!("http://localhost:{}/final", addr.port());
        let target_url_for_server = target_url.clone();
        let source_origin_for_server = source_origin.clone();
        let server = tokio::spawn(async move {
            let (mut redirect, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut redirect).await.unwrap();
            assert!(request.starts_with("POST /start HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains("x-challenge: yes"));
            let mut request_body = [0_u8; 7];
            redirect.read_exact(&mut request_body).await.unwrap();
            assert_eq!(&request_body, b"payload");
            let redirect_response = format!(
                concat!(
                    "HTTP/1.1 307 Temporary Redirect\r\n",
                    "Location: {}\r\n",
                    "Content-Length: 100\r\n",
                    "Connection: close\r\n",
                    "\r\n"
                ),
                target_url_for_server
            );
            redirect
                .write_all(redirect_response.as_bytes())
                .await
                .unwrap();
            // Neither body is sent. The next requests must start from headers.

            let (mut preflight, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut preflight).await.unwrap();
            let request_lower = request.to_ascii_lowercase();
            assert!(request.starts_with("OPTIONS /final HTTP/1.1"));
            assert!(request_lower.contains("access-control-request-method: post"));
            assert!(request_lower.contains("access-control-request-headers: x-challenge"));
            let preflight_response = format!(
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Access-Control-Allow-Origin: {}\r\n",
                    "Access-Control-Allow-Methods: POST\r\n",
                    "Access-Control-Allow-Headers: x-challenge\r\n",
                    "Content-Length: 100\r\n",
                    "Connection: close\r\n",
                    "\r\n"
                ),
                source_origin_for_server
            );
            preflight
                .write_all(preflight_response.as_bytes())
                .await
                .unwrap();

            let (mut final_response, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut final_response).await.unwrap();
            assert!(request.starts_with("POST /final HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains("x-challenge: yes"));
            final_response.read_exact(&mut request_body).await.unwrap();
            assert_eq!(&request_body, b"payload");
            let mut byte = [0_u8; 1];
            assert_eq!(redirect.read(&mut byte).await.unwrap(), 0);
            assert_eq!(preflight.read(&mut byte).await.unwrap(), 0);
            let response = format!(
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Access-Control-Allow-Origin: {}\r\n",
                    "Content-Type: text/plain\r\n",
                    "Content-Length: 12\r\n",
                    "Connection: close\r\n",
                    "\r\n",
                    "buffered-xhr"
                ),
                source_origin_for_server
            );
            final_response.write_all(response.as_bytes()).await.unwrap();
        });

        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("{source_origin}/start"))?;
        let document_url = Url::parse(&format!("{source_origin}/page"))?;
        let request_headers = vec![("X-Challenge".to_owned(), "yes".to_owned())];
        let request = Request::new(
            "POST",
            request_url.as_str(),
            Some("payload".to_owned()),
            request_headers.clone(),
        )?
        .with_initiator_url(&document_url)
        .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
        .with_credentials_mode(RequestCredentialsMode::SameOrigin)
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr)
        // A later policy setter re-enables runtime following. The browser loop
        // must reapply single-hop handling at dispatch to preflight the next URL.
        .with_single_hop()
        .with_redirect_mode(RequestRedirectMode::Follow);
        assert!(request.transport_follows_redirects());

        let cancel = FetchCancelHandle::new();
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            fetch_browser_subresource_with_preflight_headers(
                loader,
                request,
                Some(cancel.clone()),
                request_headers,
            ),
        )
        .await?
        .map_err(anyhow::Error::msg)?;
        assert_eq!(response.final_url.as_str(), target_url);
        assert_eq!(response.body_text(), "buffered-xhr");
        assert!(response.redirected);
        assert_eq!(response.redirect_chain.len(), 1);
        assert_eq!(response.redirect_chain[0].from_url, request_url);
        assert_eq!(response.redirect_chain[0].to_url.as_str(), target_url);
        assert_eq!(response.redirect_chain[0].status, 307);
        assert!(cancel.response_completion_is_committed());
        assert!(!cancel.cancel_if_response_pending());
        assert!(!cancel.is_cancelled());

        tokio::time::timeout(Duration::from_secs(5), server).await??;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cors_preflight_emits_observed_record_before_actual_completion() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut preflight, _) = listener.accept().await.unwrap();
            let preflight_request = read_http_request_text(&mut preflight).await.unwrap();
            assert!(preflight_request.starts_with("OPTIONS /resource HTTP/1.1"));
            assert!(
                preflight_request
                    .to_ascii_lowercase()
                    .contains("access-control-request-method: get")
            );
            assert!(
                preflight_request
                    .to_ascii_lowercase()
                    .contains("access-control-request-headers: content-type")
            );
            preflight
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Access-Control-Allow-Origin: http://origin.test\r\n",
                        "Access-Control-Allow-Headers: content-type\r\n",
                        "Content-Length: 0\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();

            let (mut actual, _) = listener.accept().await.unwrap();
            let actual_request = read_http_request_text(&mut actual).await.unwrap();
            assert!(actual_request.starts_with("GET /resource HTTP/1.1"));
            actual
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Access-Control-Allow-Origin: http://origin.test\r\n",
                        "Content-Type: text/plain\r\n",
                        "Content-Length: 2\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "ok",
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("http://{addr}/resource"))?;
        let document_url = Url::parse("http://origin.test/page")?;
        let request_headers = vec![("Content-Type".to_owned(), "custom/type".to_owned())];
        let request = Request::new("GET", request_url.as_str(), None, request_headers.clone())?
            .with_initiator_url(&document_url)
            .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
            .with_credentials_mode(RequestCredentialsMode::SameOrigin)
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request,
            Some(FetchCancelHandle::new()),
            request_headers.clone(),
            73,
            AsyncSubresourceNetworkContext {
                frame_id: Some("FRAME-1".to_owned()),
                request_origin: moli_url::WebOrigin::from_url(&document_url),
                document_url: document_url.clone(),
                resource_type: SubresourceResourceType::Fetch,
                policy_context: Default::default(),
            },
            request_url.clone(),
            "GET".to_owned(),
            request_headers.into(),
            None,
        );

        match next_async_subresource_event(&mut queue).await? {
            AsyncSubresourceFetchEvent::ObservedNetworkRecord(record) => {
                assert_eq!(record.frame_id(), Some("FRAME-1"));
                assert_eq!(record.document_url(), &document_url);
                assert_eq!(record.url(), &request_url);
                assert_eq!(record.method(), "OPTIONS");
                assert_eq!(record.resource_type(), SubresourceResourceType::Fetch);
                assert!(matches!(
                    record.outcome(),
                    crate::types::SubresourceNetworkOutcome::Success { status: 200, .. }
                ));
            }
            other => anyhow::bail!("expected observed preflight record first, got {other:?}"),
        }

        let body_source_id = match next_async_subresource_event(&mut queue).await? {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 73);
                assert_eq!(started.head.status, 200);
                started.body_source_id
            }
            other => anyhow::bail!("expected actual streaming response second, got {other:?}"),
        };
        let mut body = Vec::new();
        loop {
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                    assert_eq!(chunk.body_source_id, body_source_id);
                    body.extend_from_slice(&chunk.bytes);
                }
                AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                    assert_eq!(finished.internal_id, 73);
                    assert_eq!(finished.body_source_id, body_source_id);
                    assert!(finished.result.is_ok());
                    break;
                }
                other => anyhow::bail!("unexpected actual fetch event: {other:?}"),
            }
        }
        assert_eq!(body, b"ok");

        server.await?;
        Ok(())
    }

    async fn next_async_subresource_event(
        queue: &mut RendererResourceCompletionTestHarness,
    ) -> Result<AsyncSubresourceFetchEvent> {
        for _ in 0..100 {
            if let Some(event) = queue.pop_next_async_subresource_event() {
                return Ok(event);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::bail!("timed out waiting for async subresource event")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn image_body_is_received_directly_into_one_parkable_image() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request_bytes(&mut stream).await.unwrap();
            assert!(request.starts_with(b"GET /image.png HTTP/1.1"));
            let header = b"\r\nX-Image-Bytes: \xff\xe9\xc3\xa9\r\n";
            assert!(request.windows(header.len()).any(|bytes| bytes == header));
            stream
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: image/png\r\n",
                        "Content-Length: 9\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "first"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            tokio::task::yield_now().await;
            stream.write_all(b"tail").await.unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("http://{addr}/image.png"))?;
        let document_url = Url::parse(&format!("http://{addr}/page"))?;
        let request_headers = moli_fetch::RequestHeaders::from_bytes(vec![(
            "X-Image-Bytes".to_owned(),
            vec![0xff, 0xe9, 0xc3, 0xa9],
        )]);
        let request = Request::new("GET", request_url.as_str(), None, request_headers.clone())?
            .with_initiator_url(&document_url)
            .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
            .with_request_mode(RequestMode::NoCors)
            .with_redirect_mode(RequestRedirectMode::Follow)
            .with_browser_request_metadata(BrowserRequestMetadata::Image);

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request,
            Some(FetchCancelHandle::new()),
            Vec::new(),
            75,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(&document_url),
                document_url,
                resource_type: SubresourceResourceType::Image,
                policy_context: Default::default(),
            },
            request_url,
            "GET".to_owned(),
            request_headers.clone(),
            None,
        );

        let AsyncSubresourceFetchEvent::Completion(completion) =
            next_async_subresource_event(&mut queue).await?
        else {
            anyhow::bail!("image transport must emit one buffered terminal completion");
        };
        assert_eq!(completion.internal_id, 75);
        assert_eq!(completion.request_headers, request_headers);
        let response = completion
            .result
            .as_ref()
            .map_err(|error| anyhow::anyhow!(error.clone()))?;
        assert_eq!(response.status, 200);
        assert!(response.body_bytes().is_empty());
        let encoded = completion
            .result
            .encoded()
            .expect("image completion must carry its encoded backing");
        assert_eq!(encoded.snapshot()?.as_ref(), b"firsttail");

        server.await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn service_worker_redirect_chain_prefixes_streaming_network_fallback() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut stream).await.unwrap();
            assert!(request.starts_with("GET /target HTTP/1.1"));
            stream
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/plain\r\n",
                        "Content-Length: 6\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "target",
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let target_url = Url::parse(&format!("http://{addr}/target"))?;
        let source_url = Url::parse(&format!("http://{addr}/synthetic"))?;
        let request = Request::get(target_url.as_str())?
            .with_initiator_url(&Url::parse(&format!("http://{addr}/page"))?)
            .with_request_origin(moli_url::WebOrigin::from_url(&Url::parse(&format!(
                "http://{addr}/page"
            ))?))
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        let initial_redirect_chain = vec![RedirectInfo {
            source: moli_fetch::RedirectSource::ServiceWorker,
            from_url: source_url.clone(),
            to_url: target_url.clone(),
            status: 302,
            headers: vec![(
                "Location".to_owned(),
                target_url.as_str().as_bytes().to_vec(),
            )],
            network_extra_info_available: false,
            request_extra_info: None,
            dispatched_request: None,
            response_extra_info: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            network_metadata: Default::default(),
        }];

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request.with_redirect_chain(initial_redirect_chain),
            Some(FetchCancelHandle::new()),
            Vec::new(),
            74,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(
                    &(Url::parse(&format!("http://{addr}/page"))?),
                ),
                document_url: Url::parse(&format!("http://{addr}/page"))?,
                resource_type: SubresourceResourceType::Fetch,
                policy_context: Default::default(),
            },
            target_url.clone(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
        );

        let body_source_id = match next_async_subresource_event(&mut queue).await? {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 74);
                assert_eq!(started.head.final_url, target_url);
                assert!(started.head.redirected);
                assert_eq!(started.head.redirect_chain.len(), 1);
                let synthetic_redirect = &started.head.redirect_chain[0];
                assert_eq!(synthetic_redirect.from_url, source_url);
                assert_eq!(synthetic_redirect.to_url, target_url);
                assert!(synthetic_redirect.request_extra_info.is_none());
                assert!(synthetic_redirect.response_extra_info.is_none());
                assert!(!synthetic_redirect.redirect_has_extra_info);
                assert!(
                    synthetic_redirect
                        .network_metadata
                        .negotiated_http_version
                        .is_none()
                );
                started.body_source_id
            }
            other => anyhow::bail!("expected prefixed streaming response, got {other:?}"),
        };
        loop {
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                    assert_eq!(chunk.body_source_id, body_source_id);
                }
                AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                    assert_eq!(finished.internal_id, 74);
                    assert!(finished.result.is_ok());
                    break;
                }
                other => anyhow::bail!("unexpected async subresource event: {other:?}"),
            }
        }

        server.await?;
        Ok(())
    }

    #[tokio::test]
    async fn streaming_cancellation_wakes_delivery_at_the_page_capacity_limit() -> Result<()> {
        // Direct loads only have a body token. Intercepted loads can also
        // be aborted by the request owner independently of the transport.
        for (separate_request, cancel_request) in [(false, false), (true, false), (true, true)] {
            let mut queue = RendererResourceCompletionTestHarness::new();
            let sender = queue.sender();
            let source = new_network_body_source_id();
            let (tx, rx) = tokio::sync::mpsc::channel(9);
            let (_done, completion) = tokio::sync::oneshot::channel();
            let request = separate_request.then(FetchCancelHandle::new);
            let transport = FetchCancelHandle::new();
            let body = crate::network::ResourceInterceptionBody::from_pipe(
                rx,
                completion,
                transport.clone(),
                None,
            );
            for byte in 0..9 {
                tx.try_send(vec![byte])?;
            }
            let delivery = deliver_document_body(&sender, source, &body, request.as_ref());
            tokio::pin!(delivery);
            tokio::task::yield_now().await;
            assert!(futures_util::poll!(&mut delivery).is_pending());

            // Keep the first eight permits alive, so delivery blocks before
            // the ninth read. Cancellation must interrupt that wait.
            let mut held = Vec::new();
            for byte in 0..8 {
                let Some(AsyncSubresourceFetchEvent::StreamingChunk(chunk)) =
                    queue.pop_next_async_subresource_event()
                else {
                    anyhow::bail!("expected a queued streaming chunk");
                };
                assert_eq!(chunk.body_source_id, source);
                assert_eq!(chunk.bytes, [byte]);
                held.push(chunk);
            }
            assert_eq!(tx.capacity(), 8);
            if cancel_request {
                request.as_ref().unwrap().cancel();
            } else {
                transport.cancel();
            }
            let result = tokio::time::timeout(Duration::from_secs(2), &mut delivery).await?;
            assert_eq!(result.unwrap_err(), ABORTED_ERROR_TEXT);
            assert!(transport.is_cancelled());
            assert_eq!(body.captured_len(), 8);
            assert!(queue.pop_next_async_subresource_event().is_none());
            drop(held);
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streaming_fetch_failure_before_headers_preserves_request_metadata() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = Url::parse(&format!("http://{}/upload", listener.local_addr()?))?;
        let server = async move {
            let (mut stream, _) = listener.accept().await?;
            let request = read_http_request_bytes(&mut stream).await?;
            assert!(request.starts_with(b"POST /upload HTTP/1.1"));
            let mut upload = [0; 3];
            stream.read_exact(&mut upload).await?;
            assert_eq!(&upload, b"a\xffz");
            // Close the connection without writing a response.
            anyhow::Ok(())
        };

        let owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let mut queue = RendererResourceCompletionTestHarness::new();
        let origin = moli_url::WebOrigin::from_url(&url);
        let headers =
            moli_fetch::RequestHeaders::from(vec![("X-Upload".to_owned(), "once".to_owned())]);
        let request = Request::new_browser(
            "POST",
            url.clone(),
            Some(bytes::Bytes::from_static(b"a\xffz")),
            headers.clone(),
            origin.clone(),
        )
        .with_request_mode(RequestMode::Cors)
        .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            owner.handle(),
            request,
            Some(FetchCancelHandle::new()),
            Vec::new(),
            77,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: origin,
                document_url: url.join("/")?,
                resource_type: SubresourceResourceType::Fetch,
                policy_context: Default::default(),
            },
            url.clone(),
            "POST".to_owned(),
            headers.clone(),
            None,
        );

        tokio::time::timeout(Duration::from_secs(5), server).await??;
        let event = next_async_subresource_event(&mut queue).await?;
        let AsyncSubresourceFetchEvent::Completion(failed) = event else {
            anyhow::bail!("expected fetch failure before headers, got {event:?}");
        };
        assert!(matches!(
            failed.result,
            crate::types::AsyncSubresourceFetchResult::Failure(_)
        ));
        assert_eq!(failed.internal_id, 77);
        assert_eq!(failed.request_url, url);
        assert_eq!(failed.request_method, "POST");
        assert_eq!(failed.request_headers, headers);
        let upload = failed.request_body.expect("preserved upload");
        assert_eq!(upload.as_ref(), b"a\xffz");
        assert_eq!(upload.text(), "a\u{fffd}z");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fetch_integrity_waits_for_complete_network_body() -> Result<()> {
        for truncated in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                read_http_request_text(&mut stream).await.unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\nhello",
                    )
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(25)).await;
                if !truncated {
                    stream.write_all(b" integrity").await.unwrap();
                }
            });
            let mut queue = RendererResourceCompletionTestHarness::new();
            let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
            let url = Url::parse(&format!("http://{addr}/integrity"))?;
            let request = Request::get(url.as_str())?
                .with_request_origin(moli_url::WebOrigin::from_url(&url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch)
                .with_script_fetch_metadata(moli_fetch::ScriptFetchRequestMetadata {
                    integrity: Some("sha1-ignored".to_owned()),
                    ..Default::default()
                });
            spawn_async_subresource_fetch(
                crate::network::RendererResourceTaskRunner::from_current_tokio()?,
                queue.sender(),
                loader_owner.handle(),
                request,
                Some(FetchCancelHandle::new()),
                Vec::new(),
                42,
                AsyncSubresourceNetworkContext {
                    frame_id: None,
                    request_origin: moli_url::WebOrigin::from_url(&url),
                    document_url: url.clone(),
                    resource_type: SubresourceResourceType::Fetch,
                    policy_context: Default::default(),
                },
                url,
                "GET".to_owned(),
                Default::default(),
                None,
            );
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::Completion(completion) => {
                    if truncated {
                        assert!(completion.result.as_ref().is_err());
                    } else {
                        assert_eq!(
                            completion
                                .result
                                .expect("completed integrity response")
                                .body_bytes(),
                            b"hello integrity"
                        );
                    }
                }
                other => anyhow::bail!("integrity fetch exposed an incomplete body: {other:?}"),
            }
            server.await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn xhr_subresource_uses_streaming_events_until_body_finish() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut stream).await.unwrap();
            assert!(request.starts_with("GET /xhr HTTP/1.1"));
            stream
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/plain\r\n",
                        "Content-Length: 9\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "hello"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            stream.write_all(b"-xhr").await.unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("http://{addr}/xhr"))?;
        let request = Request::get(request_url.as_str())?
            .with_request_origin(moli_url::WebOrigin::from_url(&request_url))
            .with_browser_request_metadata(BrowserRequestMetadata::Xhr);

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request,
            Some(FetchCancelHandle::new()),
            Vec::new(),
            41,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(
                    &(Url::parse("http://origin.test/page")?),
                ),
                document_url: Url::parse("http://origin.test/page")?,
                resource_type: SubresourceResourceType::Xhr,
                policy_context: Default::default(),
            },
            request_url,
            "GET".to_owned(),
            Vec::new().into(),
            None,
        );

        let event = next_async_subresource_event(&mut queue).await?;
        let body_source_id = match event {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 41);
                assert_eq!(started.head.status, 200);
                started.body_source_id
            }
            other => anyhow::bail!("expected streaming start for XHR, got {other:?}"),
        };

        let mut body = Vec::new();
        loop {
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                    assert_eq!(chunk.body_source_id, body_source_id);
                    body.extend_from_slice(&chunk.bytes);
                }
                AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                    assert_eq!(finished.internal_id, 41);
                    assert_eq!(finished.body_source_id, body_source_id);
                    assert!(
                        finished.result.is_ok(),
                        "streaming XHR finish failed: {:?}",
                        finished.result
                    );
                    break;
                }
                other => anyhow::bail!("unexpected async subresource event: {other:?}"),
            }
        }

        assert_eq!(body, b"hello-xhr");
        server.await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn same_origin_unsafe_xhr_streams_while_redirect_preflight_is_armed() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (head_sent_tx, head_sent_rx) = tokio::sync::oneshot::channel();
        let (send_tail_tx, send_tail_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut stream).await.unwrap();
            assert!(request.starts_with("POST /xhr HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains("x-challenge: yes"));
            stream
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/plain\r\n",
                        "Content-Length: 9\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "hello"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let _ = head_sent_tx.send(());
            send_tail_rx
                .await
                .expect("test should release the final response bytes");
            stream.write_all(b"-xhr").await.unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("http://{addr}/xhr"))?;
        let document_url = Url::parse(&format!("http://{addr}/page"))?;
        let request_headers = vec![("X-Challenge".to_owned(), "yes".to_owned())];
        let request = Request::new(
            "POST",
            request_url.as_str(),
            Some("payload".to_owned()),
            request_headers.clone(),
        )?
        .with_initiator_url(&document_url)
        .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr);
        assert!(browser_request_needs_redirect_checks(&request));

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request,
            Some(FetchCancelHandle::new()),
            request_headers.clone(),
            42,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(&document_url),
                document_url,
                resource_type: SubresourceResourceType::Xhr,
                policy_context: Default::default(),
            },
            request_url.clone(),
            "POST".to_owned(),
            request_headers.clone().into(),
            None,
        );

        head_sent_rx
            .await
            .expect("server should publish the response head and first bytes");
        expect_upload_completion(&mut queue, 42).await?;
        let body_source_id = match tokio::time::timeout(
            Duration::from_secs(2),
            next_async_subresource_event(&mut queue),
        )
        .await
        .map_err(|_| anyhow::anyhow!("XHR response head waited for the complete response body"))??
        {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 42);
                assert_eq!(started.request_url, request_url);
                assert_eq!(started.request_method, "POST");
                assert_eq!(
                    started.request_headers,
                    moli_fetch::RequestHeaders::from(request_headers)
                );
                assert_eq!(started.request_body.as_deref(), Some(&b"payload"[..]));
                assert_eq!(started.head.status, 200);
                started.body_source_id
            }
            other => anyhow::bail!("expected headers-first XHR stream, got {other:?}"),
        };

        send_tail_tx
            .send(())
            .expect("server should still be waiting for final response bytes");
        let mut body = Vec::new();
        loop {
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                    assert_eq!(chunk.body_source_id, body_source_id);
                    body.extend_from_slice(&chunk.bytes);
                }
                AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                    assert_eq!(finished.internal_id, 42);
                    assert_eq!(finished.body_source_id, body_source_id);
                    assert!(finished.result.is_ok());
                    break;
                }
                other => anyhow::bail!("unexpected async subresource event: {other:?}"),
            }
        }

        assert_eq!(body, b"hello-xhr");
        server.await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unsafe_xhr_redirect_preflights_next_origin_then_streams_final_response() -> Result<()>
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let source_origin = format!("http://127.0.0.1:{}", addr.port());
        let target_url = format!("http://localhost:{}/final", addr.port());
        let target_url_for_server = target_url.clone();
        let source_origin_for_server = source_origin.clone();
        let (head_sent_tx, head_sent_rx) = tokio::sync::oneshot::channel();
        let (send_tail_tx, send_tail_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut redirect, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut redirect).await.unwrap();
            assert!(request.starts_with("POST /start HTTP/1.1"));
            let redirect_response = format!(
                concat!(
                    "HTTP/1.1 307 Temporary Redirect\r\n",
                    "Location: {}\r\n",
                    "Content-Length: 0\r\n",
                    "Connection: close\r\n",
                    "\r\n"
                ),
                target_url_for_server
            );
            redirect
                .write_all(redirect_response.as_bytes())
                .await
                .unwrap();
            drop(redirect);

            let (mut preflight, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut preflight).await.unwrap();
            let request_lower = request.to_ascii_lowercase();
            assert!(request.starts_with("OPTIONS /final HTTP/1.1"));
            assert!(request_lower.contains("access-control-request-method: post"));
            assert!(request_lower.contains("access-control-request-headers: x-challenge"));
            let preflight_response = format!(
                concat!(
                    "HTTP/1.1 204 No Content\r\n",
                    "Access-Control-Allow-Origin: {}\r\n",
                    "Access-Control-Allow-Methods: POST\r\n",
                    "Access-Control-Allow-Headers: x-challenge\r\n",
                    "Content-Length: 0\r\n",
                    "Connection: close\r\n",
                    "\r\n"
                ),
                source_origin_for_server
            );
            preflight
                .write_all(preflight_response.as_bytes())
                .await
                .unwrap();
            drop(preflight);

            let (mut final_response, _) = listener.accept().await.unwrap();
            let request = read_http_request_text(&mut final_response).await.unwrap();
            assert!(request.starts_with("POST /final HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains("x-challenge: yes"));
            let response_head = format!(
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Access-Control-Allow-Origin: {}\r\n",
                    "Content-Type: text/plain\r\n",
                    "Content-Length: 9\r\n",
                    "Connection: close\r\n",
                    "\r\n",
                    "hello"
                ),
                source_origin_for_server
            );
            final_response
                .write_all(response_head.as_bytes())
                .await
                .unwrap();
            let _ = head_sent_tx.send(());
            send_tail_rx
                .await
                .expect("test should release the redirected response tail");
            final_response.write_all(b"-xhr").await.unwrap();
        });

        let mut queue = RendererResourceCompletionTestHarness::new();
        let loader_owner = ResourceRequestClient::new(&FetchConfig::default())?;
        let loader = loader_owner.handle();
        let request_url = Url::parse(&format!("{source_origin}/start"))?;
        let document_url = Url::parse(&format!("{source_origin}/page"))?;
        let request_headers = vec![("X-Challenge".to_owned(), "yes".to_owned())];
        let request = Request::new(
            "POST",
            request_url.as_str(),
            Some("payload".to_owned()),
            request_headers.clone(),
        )?
        .with_initiator_url(&document_url)
        .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
        .with_credentials_mode(RequestCredentialsMode::SameOrigin)
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr);

        spawn_async_subresource_fetch(
            crate::network::RendererResourceTaskRunner::from_current_tokio()?,
            queue.sender(),
            loader,
            request,
            Some(FetchCancelHandle::new()),
            request_headers.clone(),
            43,
            AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(&document_url),
                document_url: document_url.clone(),
                resource_type: SubresourceResourceType::Xhr,
                policy_context: Default::default(),
            },
            request_url.clone(),
            "POST".to_owned(),
            request_headers.into(),
            None,
        );

        head_sent_rx
            .await
            .expect("server should publish the redirected final response head");
        expect_upload_completion(&mut queue, 43).await?;
        match next_async_subresource_event(&mut queue).await? {
            AsyncSubresourceFetchEvent::ObservedNetworkRecord(record) => {
                assert_eq!(record.document_url(), &document_url);
                assert_eq!(record.url().as_str(), target_url);
                assert_eq!(record.method(), "OPTIONS");
                assert!(matches!(
                    record.outcome(),
                    crate::types::SubresourceNetworkOutcome::Success { status: 204, .. }
                ));
            }
            other => anyhow::bail!("expected redirected-hop preflight first, got {other:?}"),
        }
        let body_source_id = match next_async_subresource_event(&mut queue).await? {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 43);
                assert_eq!(started.head.final_url.as_str(), target_url);
                assert!(started.head.redirected);
                assert_eq!(started.head.redirect_chain.len(), 1);
                assert_eq!(started.head.redirect_chain[0].from_url, request_url);
                assert_eq!(started.head.redirect_chain[0].to_url.as_str(), target_url);
                assert_eq!(started.head.redirect_chain[0].status, 307);
                started.body_source_id
            }
            other => anyhow::bail!("expected redirected final response stream, got {other:?}"),
        };

        send_tail_tx
            .send(())
            .expect("server should still be waiting for redirected response bytes");
        let mut body = Vec::new();
        loop {
            match next_async_subresource_event(&mut queue).await? {
                AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                    assert_eq!(chunk.body_source_id, body_source_id);
                    body.extend_from_slice(&chunk.bytes);
                }
                AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                    assert_eq!(finished.internal_id, 43);
                    assert!(finished.result.is_ok());
                    break;
                }
                other => anyhow::bail!("unexpected async subresource event: {other:?}"),
            }
        }

        assert_eq!(body, b"hello-xhr");
        server.await?;
        Ok(())
    }
    #[tokio::test]
    async fn cors_redirect_location_bytes_preserve_escapes_and_invalid_octets() -> Result<()> {
        for (mode, manual) in [
            (RequestMode::Cors, false),
            (RequestMode::NoCors, false),
            (RequestMode::Cors, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let url = Url::parse(&format!("http://{}/start", listener.local_addr()?))?;
            let server = tokio::spawn(async move {
                let mut requests = Vec::new();
                for response in [
                    b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: /final?utf8=\xe2\x98\x83&bad=\xff&escaped=%e2%98%83\r\n\r\n".as_slice(),
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".as_slice(),
                ] {
                    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await??;
                    requests.push(read_http_request_text(&mut socket).await?);
                    socket.write_all(response).await?;
                }
                anyhow::Ok(requests)
            });
            let owner = ResourceRequestClient::new(&FetchConfig::default())?;
            let loader = owner.handle();
            let request = Request::new_browser(
                "GET",
                url.clone(),
                None,
                Vec::new(),
                moli_url::WebOrigin::from_url(&url),
            )
            .with_initiator_url(&url)
            .with_request_mode(mode)
            .with_use_cors_preflight(manual)
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let expected_query = Some("utf8=%E2%98%83&bad=%FF&escaped=%e2%98%83");
            if manual {
                let response =
                    fetch_browser_subresource_with_preflight(loader.clone(), request, None)
                        .await
                        .map_err(anyhow::Error::msg)?;
                assert_eq!(response.status, 200);
                assert_eq!(response.final_url.query(), expected_query);
                assert_eq!(response.body_text(), "ok");
            } else {
                let mut response = fetch_browser_subresource_raw_stream_with_preflight_headers_and_network_metadata(
                    &loader, request, None, Vec::new(),
                )
                .await.map_err(anyhow::Error::msg)?.into_response();
                assert_eq!(response.status, 200);
                assert_eq!(response.final_url.query(), expected_query);
                let mut body = Vec::new();
                while let Some(chunk) = response.next_chunk().await {
                    body.extend_from_slice(&chunk);
                }
                response.finish().await?;
                assert_eq!(body, b"ok");
            }
            let requests = server.await??;
            assert_eq!(requests.len(), 2);
            assert!(
                requests[1].starts_with(
                    "GET /final?utf8=%E2%98%83&bad=%FF&escaped=%e2%98%83 HTTP/1.1\r\n"
                ),
                "mode={mode:?}, manual={manual}: {}",
                requests[1]
            );
        }
        Ok(())
    }

    async fn expect_upload_completion(
        queue: &mut RendererResourceCompletionTestHarness,
        expected_id: u64,
    ) -> anyhow::Result<()> {
        loop {
            match next_async_subresource_event(queue).await? {
                AsyncSubresourceFetchEvent::Upload {
                    internal_id,
                    report,
                } => {
                    assert_eq!(internal_id, expected_id);
                    match report.event {
                        moli_fetch::UploadEvent::Progress { loaded, total } => {
                            assert_eq!(total, 7);
                            assert!(loaded > 0 && loaded <= total);
                        }
                        moli_fetch::UploadEvent::Complete { loaded, total } => {
                            assert_eq!((loaded, total), (7, 7));
                            return Ok(());
                        }
                    }
                }
                other => anyhow::bail!("expected upload before response headers: {other:?}"),
            }
        }
    }
}
