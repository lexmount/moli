use super::*;
use crate::service_worker_runtime::{
    ServiceWorkerDirectFetchResponse, ServiceWorkerFetchRequest, ServiceWorkerRequestDestination,
    service_worker_fetch_request_metadata,
};
use crate::types::{
    AsyncSubresourceFetchEvent, AsyncSubresourceFetchResponseFilter,
    AsyncSubresourceStreamingFinished, AsyncSubresourceStreamingStarted,
};

const MAX_SERVICE_WORKER_SYNTHETIC_REDIRECTS: usize = 20;

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn service_worker_redirect_target(
    job: &ServiceWorkerFetchJob,
    response: &ServiceWorkerFetchResponse,
) -> Result<Option<Url>, String> {
    if !is_redirect_status(response.head.status) {
        return Ok(None);
    }
    let Some(location) = response
        .head
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
        .map(|(_, value)| moli_fetch::encode_redirect_location(value))
    else {
        return Ok(None);
    };
    if job.request.redirect_count() >= MAX_SERVICE_WORKER_SYNTHETIC_REDIRECTS {
        return Err(format!(
            "redirect limit exceeded for {}",
            response
                .head
                .metadata
                .final_url()
                .unwrap_or(&job.request.url)
        ));
    }
    if let Ok(url) = Url::parse(&location) {
        return Ok(Some(url));
    }
    let Some(base_url) = response.head.metadata.final_url() else {
        return Err(format!(
            "failed to resolve redirect location `{location}` for a generated response without a response URL"
        ));
    };
    base_url.join(&location).map(Some).map_err(|error| {
        format!("failed to resolve redirect location `{location}` from {base_url}: {error}")
    })
}

fn fetch_request_for_job(job: &ServiceWorkerFetchJob) -> ServiceWorkerFetchRequest {
    ServiceWorkerFetchRequest {
        body_stream: job.body_stream.clone(),
        client_id: job.client_id,
        resulting_client_id: job.resulting_client_id,
        url: job.request.url.clone(),
        method: job.request.method.clone(),
        headers: job.request.request_headers.to_byte_strings(),
        body: job.request.body.clone(),
        destination: job.destination,
        request_mode: job.request.request_mode,
        credentials_mode: job.request.credentials_mode,
        redirect_mode: job.request.redirect_mode(),
        priority: job.request.priority_hints.fetch_priority,
        is_reload: job.is_reload,
        metadata: job.metadata.clone(),
    }
}

pub(super) fn service_worker_network_fallback_request_for_job(
    job: &ServiceWorkerFetchJob,
) -> moli_fetch::Request {
    // A worker may serve a response while offline or blocked. Enforce Page
    // policy on the captured request only when falling back to the network.
    let mut request = job
        .request
        .clone()
        .with_page_network_policy()
        .with_credentials_mode(
            job.network_context
                .policy_context
                .network_credentials_mode(job.request.request_mode, job.request.credentials_mode),
        )
        .with_use_cors_preflight(
            job.metadata.use_cors_preflight || job.request.body_source_is_null(),
        )
        .with_browser_request_metadata(service_worker_fetch_browser_metadata(
            job.network_context.resource_type,
            job.destination,
        ))
        .with_subframe_context(job.network_context.frame_id.is_some());
    if job.network_context.resource_type == crate::types::SubresourceResourceType::EventSource {
        request = request
            .with_cache_mode(moli_fetch::RequestCacheMode::NoStore)
            .without_request_timeout();
    }
    request
}

fn service_worker_fetch_stream_response_head(
    job: &ServiceWorkerFetchJob,
    response_head: &MaterializedServiceWorkerFetchResponseHead,
) -> moli_fetch::ResponseHead {
    moli_fetch::ResponseHead {
        status_text: Some(response_head.status_text.clone()),
        final_url: response_head
            .metadata
            .final_url()
            .cloned()
            .unwrap_or_else(|| job.request.url.clone()),
        status: response_head.status,
        headers: response_head.headers.clone(),
        request_cookie_report: job.request_cookie_report.clone(),
        request_include_credentials: response_head.metadata.request_include_credentials,
        cookie_set_reports: Vec::new(),
        redirected: response_head.metadata.redirected || !job.request.redirect_chain().is_empty(),
        redirect_chain: job.request.redirect_chain().to_vec(),
        from_cache: false,
        cache_state: Default::default(),
        preload_state: Default::default(),
        negotiated_http_version: None,
    }
}

fn service_worker_fetch_can_forward_stream(
    job: &ServiceWorkerFetchJob,
    response_head: &MaterializedServiceWorkerFetchResponseHead,
) -> Result<bool, String> {
    if let Some(message) = service_worker_fetch_response_head_rejection(job, response_head) {
        return Err(message);
    }
    if job.router_race_request_cancel_handle.is_some() {
        // Admit the handler candidate at its response head. The winning delivery
        // job applies the full receiving-client policy before exposing bytes.
        return Ok(true);
    }
    let final_url = response_head
        .metadata
        .final_url()
        .unwrap_or(&job.request.url);
    validate_service_worker_fetch_response_head_security_policy(
        job,
        final_url,
        &response_head.headers,
    )?;
    Ok(job
        .direct_completion_tx
        .as_ref()
        .is_none_or(|completion| completion.stream_response)
        && job.metadata.integrity.is_empty()
        && !matches!(
            job.network_context.resource_type,
            crate::types::SubresourceResourceType::Audio
                | crate::types::SubresourceResourceType::Font
                | crate::types::SubresourceResourceType::Image
                | crate::types::SubresourceResourceType::Media
                | crate::types::SubresourceResourceType::TextTrack
                | crate::types::SubresourceResourceType::Video
        )
        && !is_redirect_status(response_head.status)
        && matches!(
            response_head.metadata.response_type.as_str(),
            "default" | "basic" | "cors"
        )
        && !service_worker_fetch_response_requires_body_security_policy(job))
}

fn apply_service_worker_synthetic_redirect(
    job: &mut ServiceWorkerFetchJob,
    response: ServiceWorkerFetchResponse,
    next_url: Url,
) -> Result<(), String> {
    if response.head.status != 303 && job.request.body_source_is_null() {
        return Err("Cannot replay a streaming request body after a redirect".to_owned());
    }
    let from_url = response
        .head
        .metadata
        .final_url()
        .cloned()
        .unwrap_or_else(|| job.request.url.clone());
    job.request
        .follow_redirect_with_web_security(
            moli_fetch::RedirectInfo {
                source: moli_fetch::RedirectSource::ServiceWorker,
                from_url,
                to_url: next_url.clone(),
                status: response.head.status,
                headers: response.head.headers,
                network_extra_info_available: false,
                request_extra_info: None,
                dispatched_request: None,
                response_extra_info: None,
                redirect_has_extra_info: false,
                request_cookie_report: job.request_cookie_report.take(),
                cookie_set_reports: Vec::new(),
                from_cache: false,
                negotiated_http_version: None,
            },
            job.request_client.web_security_disabled(),
        )
        .map_err(|error| error.to_string())?;
    if response.head.status == 303 {
        job.body_stream = None;
        job.metadata.body_source_is_null = job.request.body_source_is_null();
    }
    job.cors_preflight_request_headers = job.request.request_headers.to_byte_strings();
    Ok(())
}

// Keep transport-internal redirects (for example an HTTPS upgrade) as well
// as the caller-followed hops. A transport can echo the request's existing
// prefix; use the enriched caller records once rather than duplicating it.
fn prepend_worker_main_redirects(
    response: &mut crate::protocol_types::NavigationResponse,
    redirects: Vec<moli_fetch::RedirectInfo>,
) {
    let existing = std::mem::take(&mut response.redirect_chain);
    let has_prefix = existing.len() >= redirects.len()
        && existing.iter().zip(&redirects).all(|(a, b)| {
            a.source == b.source
                && a.from_url == b.from_url
                && a.to_url == b.to_url
                && a.status == b.status
        });
    let skip = if has_prefix { redirects.len() } else { 0 };
    response.redirect_chain = redirects
        .into_iter()
        .map(Into::into)
        .chain(existing.into_iter().skip(skip))
        .collect();
    response.redirected |= !response.redirect_chain.is_empty();
}

// Resource-task cancellation may drop the future before it polls its signal.
// Retire the exact dispatched event in that case as well.
struct PendingWorkerMainFetch<'a> {
    runtime: &'a ServiceWorkerRuntimeService,
    event_id: Option<ServiceWorkerEventId>,
}

impl Drop for PendingWorkerMainFetch<'_> {
    fn drop(&mut self) {
        if let Some(event_id) = self.event_id {
            self.runtime
                .abort_controlled_fetch_event_with_reason(event_id, None);
        }
    }
}

impl ServiceWorkerRuntimeService {
    pub(crate) async fn fetch_subresource_for_client(
        &self,
        client_id: ServiceWorkerClientId,
        document_url: Url,
        request: &moli_fetch::Request,
        request_client: &ResourceRequestClient,
        resource_task_runner: crate::network::RendererResourceTaskRunner,
        destination: ServiceWorkerRequestDestination,
        resource_type: crate::types::SubresourceResourceType,
        policy_context: crate::types::SubresourcePolicyContext,
        cors_preflight_request_headers: Vec<(String, String)>,
        cancel_handle: moli_fetch::FetchCancelHandle,
    ) -> Result<Option<ServiceWorkerDirectFetchResponse>, String> {
        if !matches!(request.url.scheme(), "http" | "https")
            || self
                .matching_controller_for_client_fetch(client_id, &request.url)
                .is_none()
        {
            return Ok(None);
        }
        let (direct_completion_tx, direct_completion_rx) = tokio::sync::oneshot::channel();
        let redirect_request = request.clone();
        let dispatch = ServiceWorkerFetchDispatch {
            request_body_owner: None,
            redirect_check: Some(moli_fetch::RequestRedirectCheck::new(move |next_url| {
                redirect_request.check_redirect_target(next_url)
            })),
            internal_id: 0,
            request: ServiceWorkerFetchRequest {
                body_stream: None,
                client_id: Some(client_id),
                resulting_client_id: None,
                url: request.url.clone(),
                method: request.method.clone(),
                headers: request.request_headers.to_byte_strings(),
                body: request.body.clone(),
                destination,
                request_mode: request.request_mode,
                credentials_mode: request.credentials_mode,
                redirect_mode: request.redirect_mode(),
                priority: request.priority_hints.fetch_priority,
                is_reload: false,
                metadata: service_worker_fetch_request_metadata(request),
            },
            cors_preflight_request_headers,
            request_cookie_report: None,
            network_context: crate::types::AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: request
                    .browser_origin()
                    .map_err(|error| error.to_string())?
                    .clone(),
                document_url,
                resource_type,
                policy_context,
            },
            completion_tx:
                crate::page_task_queue::RendererResourceCompletionSender::direct_completion_only(),
            request_client: request_client.clone(),
            resource_task_runner,
            cancel_handle,
            direct_completion_tx: Some(
                crate::service_worker_runtime::ServiceWorkerDirectFetchCompletion::buffered(
                    direct_completion_tx,
                ),
            ),
        };
        if !self.dispatch_controlled_fetch(dispatch) {
            return Ok(None);
        }
        match direct_completion_rx.await {
            Ok(
                ServiceWorkerDirectFetchResult::FallbackStream(_)
                | ServiceWorkerDirectFetchResult::NetworkFallback { .. }
                | ServiceWorkerDirectFetchResult::Stream(_),
            ) => Err("native subresource requests cannot contain an author stream".to_owned()),
            Ok(ServiceWorkerDirectFetchResult::Fallback) => Ok(None),
            Ok(ServiceWorkerDirectFetchResult::Response(response)) => Ok(Some(response)),
            Ok(ServiceWorkerDirectFetchResult::Failure(message)) => Err(message),
            Err(_) => Err("service worker subresource fetch completion channel closed".to_owned()),
        }
    }

    pub(crate) async fn await_synchronous_fetch<T>(
        &self,
        fetch: impl std::future::Future<Output = Result<T, String>>,
        cancel_handle: moli_fetch::FetchCancelHandle,
    ) -> Result<T, String> {
        let (wake_tx, mut wake_rx) =
            crate::service_worker_runtime::service_worker_owner_wake_channel();
        self.add_owner_wake_sender(wake_tx);
        tokio::pin!(fetch);
        loop {
            tokio::select! {
                biased;
                _ = cancel_handle.cancelled() => {
                    return Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned());
                }
                result = &mut fetch => return result,
                Some(crate::service_worker_runtime::ServiceWorkerRuntimeOwnerWake::ServiceLane) = wake_rx.recv() => {
                    // The requesting realm is blocked. Process native Service
                    // Worker replies without entering that realm's task queue.
                    self.drain_service_lane();
                }
            }
        }
    }

    pub(crate) async fn fetch_main_resource_for_worker_client(
        &self,
        client_id: ServiceWorkerClientId,
        creator_client_id: Option<ServiceWorkerClientId>,
        request: &moli_fetch::Request,
        request_client: &ResourceRequestClient,
        resource_task_runner: crate::network::RendererResourceTaskRunner,
        destination: ServiceWorkerRequestDestination,
        cancel_handle: moli_fetch::FetchCancelHandle,
    ) -> Result<Option<crate::protocol_types::NavigationResponse>, String> {
        use crate::network_host::{ManualCorsRedirectState, SubresourceResponseTransition};
        if !matches!(request.url.scheme(), "http" | "https") {
            return Ok(None);
        }
        let mut redirects = ManualCorsRedirectState::new(request.clone(), Vec::new());
        loop {
            if cancel_handle.is_cancelled() {
                return Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned());
            }
            let hop_cancel = cancel_handle.child_for_fetch_hop();
            redirects
                .run_current_hop_preflight_unobserved(request_client, hop_cancel.clone())
                .await?;
            if !self.retarget_reserved_worker_client(client_id, redirects.request().url.clone()) {
                return Err("worker client retired during main script loading".to_owned());
            }
            if let Some(mut response) = self
                .fetch_worker_main_resource_hop(
                    client_id,
                    creator_client_id,
                    redirects.request(),
                    request_client,
                    resource_task_runner.clone(),
                    destination,
                    cancel_handle.clone(),
                )
                .await?
            {
                match redirects.advance_service_worker_response(
                    response.head(),
                    request_client.web_security_disabled(),
                )? {
                    SubresourceResponseTransition::FollowedRedirect => continue,
                    SubresourceResponseTransition::FinalResponse
                    | SubresourceResponseTransition::ManualResponse { .. } => {
                        prepend_worker_main_redirects(
                            &mut response,
                            redirects.into_redirect_chain(),
                        );
                        if !self.update_reserved_worker_client_creation_url(
                            client_id,
                            response.final_url.clone(),
                        ) {
                            return Err(
                                "worker client retired before main script completion".to_owned()
                            );
                        }
                        return Ok(Some(response));
                    }
                }
            }
            let observed = request_client
                .fetch_raw_stream_with_cancel_and_network_metadata(
                    redirects.single_hop_transport_request(),
                    hop_cancel.clone(),
                )
                .await
                .map_err(|error| error.to_string())?;
            let (response, journal) = observed.into_parts_with_observation_journal();
            let head = response.head();
            let extra_info = crate::network_host::network_response_extra_info(&head, &journal);
            match redirects.advance(head, extra_info, request_client.web_security_disabled())? {
                SubresourceResponseTransition::FollowedRedirect => response.discard_unused().await,
                SubresourceResponseTransition::FinalResponse
                | SubresourceResponseTransition::ManualResponse { .. } => {
                    let text = response
                        .into_lossy_materialized_text_response()
                        .await
                        .map_err(|error| error.to_string())?;
                    cancel_handle.adopt_response_progress(&hop_cancel);
                    let mut response = crate::protocol_types::NavigationResponse::from(text)
                        .with_network_request_headers(
                            journal
                                .final_request_observation()
                                .map(|request| request.headers().to_vec()),
                        );
                    prepend_worker_main_redirects(&mut response, redirects.into_redirect_chain());
                    if !self.update_reserved_worker_client_creation_url(
                        client_id,
                        response.final_url.clone(),
                    ) {
                        return Err(
                            "worker client retired before main script completion".to_owned()
                        );
                    }
                    return Ok(Some(response));
                }
            }
        }
    }

    async fn fetch_worker_main_resource_hop(
        &self,
        client_id: ServiceWorkerClientId,
        creator_client_id: Option<ServiceWorkerClientId>,
        request: &moli_fetch::Request,
        request_client: &ResourceRequestClient,
        resource_task_runner: crate::network::RendererResourceTaskRunner,
        destination: ServiceWorkerRequestDestination,
        cancel_handle: moli_fetch::FetchCancelHandle,
    ) -> Result<Option<crate::protocol_types::NavigationResponse>, String> {
        if !matches!(request.url.scheme(), "http" | "https") {
            return Ok(None);
        }
        if request_client.bypass_service_worker() {
            return Ok(None);
        }
        tokio::select! {
            biased;
            () = cancel_handle.cancelled() => return Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()),
            () = self.prepare_reserved_worker_controller(client_id, &request.url) => {}
        }
        if self
            .matching_controller_for_client_fetch(client_id, &request.url)
            .is_none()
        {
            return Ok(None);
        }

        let completion_tx =
            crate::page_task_queue::RendererResourceCompletionSender::direct_completion_only();
        let (direct_completion_tx, direct_completion_rx) = tokio::sync::oneshot::channel();
        let dispatch = ServiceWorkerFetchDispatch {
            request_body_owner: None,
            redirect_check: None,
            internal_id: 0,
            request: ServiceWorkerFetchRequest {
                body_stream: None,
                client_id: creator_client_id,
                resulting_client_id: Some(client_id),
                url: request.url.clone(),
                method: request.method.clone(),
                headers: request.request_headers.to_byte_strings(),
                body: request.body.clone(),
                destination,
                request_mode: request.request_mode,
                credentials_mode: request.credentials_mode,
                redirect_mode: request.redirect_mode(),
                priority: request.priority_hints.fetch_priority,
                is_reload: false,
                metadata: service_worker_fetch_request_metadata(request),
            },
            cors_preflight_request_headers: Vec::new(),
            request_cookie_report: None,
            network_context: crate::types::AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: request
                    .browser_origin()
                    .map_err(|error| error.to_string())?
                    .clone(),
                document_url: request.url.clone(),
                resource_type: crate::types::SubresourceResourceType::Script,
                policy_context: Default::default(),
            },
            completion_tx,
            request_client: request_client.clone(),
            resource_task_runner,
            cancel_handle: cancel_handle.clone(),
            direct_completion_tx: Some(
                crate::service_worker_runtime::ServiceWorkerDirectFetchCompletion::buffered_with_caller_redirects(
                    direct_completion_tx,
                ),
            ),
        };

        let Some(receipt) = self.dispatch_controlled_fetch_with_event_id(dispatch) else {
            return Ok(None);
        };
        let _pending_fetch = PendingWorkerMainFetch {
            runtime: self,
            event_id: receipt.event_id,
        };
        let result = tokio::select! {
            biased;
            _ = cancel_handle.cancelled() => {
                return Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned());
            }
            result = direct_completion_rx => result,
        };
        match result {
            Ok(
                ServiceWorkerDirectFetchResult::FallbackStream(_)
                | ServiceWorkerDirectFetchResult::Stream(_),
            ) => Err("worker script requests cannot contain an author stream".to_owned()),
            Ok(
                ServiceWorkerDirectFetchResult::Fallback
                | ServiceWorkerDirectFetchResult::NetworkFallback { .. },
            ) => Ok(None),
            Ok(ServiceWorkerDirectFetchResult::Response(response)) => Ok(Some(*response.response)),
            Ok(ServiceWorkerDirectFetchResult::Failure(message)) => Err(message),
            Err(_) => Err(
                "service worker worker main resource fetch completion channel closed".to_owned(),
            ),
        }
    }

    pub(super) fn dispatch_fetch_fallback(&self, mut job: ServiceWorkerFetchJob) {
        self.close_job_router_race(&job);
        job.cancel_pending_navigation_preload();
        if let Some(stream) = job.body_stream.take() {
            // Startup failure can select network fallback before a FetchEvent
            // ever acquires its receiver. Return that pipe to the exact client
            // script owner; IO retains only the bounded native upload.
            let Some(owner) = job.request_body_owner.as_ref() else {
                self.complete_fetch_with_failure(
                    job,
                    "Missing request body owner for fallback".to_owned(),
                );
                return;
            };
            let (sender, body) = moli_fetch::UploadBody::channel();
            owner(stream, sender, job.cancel_handle.clone());
            job.request = job.request.with_upload_body(body);
        }
        if let Some(completion_tx) = job.direct_completion_tx.take() {
            if job.request.redirect_count() > job.initial_redirect_count {
                if completion_tx.defer_network_fallback {
                    let request = service_worker_network_fallback_request_for_job(&job);
                    let _ = completion_tx.send(ServiceWorkerDirectFetchResult::NetworkFallback {
                        request: Box::new(request),
                        preflight_headers: job.cors_preflight_request_headers,
                    });
                    return;
                }
                self.dispatch_direct_fetch_network_fallback(job, completion_tx);
                return;
            }
            let result = job.request.upload_body().cloned().map_or(
                ServiceWorkerDirectFetchResult::Fallback,
                ServiceWorkerDirectFetchResult::FallbackStream,
            );
            let _ = completion_tx.send(result);
            return;
        }
        let request_client = job.request_client.clone();
        let request = service_worker_network_fallback_request_for_job(&job);
        crate::network_host::spawn_async_subresource_fetch(
            job.resource_task_runner.clone(),
            job.completion_tx,
            request_client,
            request,
            Some(job.cancel_handle),
            job.cors_preflight_request_headers,
            job.internal_id,
            job.network_context,
            job.request.url,
            job.request.method,
            job.request.request_headers.clone(),
            request_body_text(&job.request.body),
            None,
        );
    }

    fn dispatch_direct_fetch_network_fallback(
        &self,
        job: ServiceWorkerFetchJob,
        completion_tx: crate::service_worker_runtime::ServiceWorkerDirectFetchCompletion,
    ) {
        let request_client = job.request_client.clone();
        let web_security_disabled = request_client.web_security_disabled();
        let request = service_worker_network_fallback_request_for_job(&job);
        let cancel_handle = job.cancel_handle.clone();
        let request_origin = match request.browser_origin() {
            Ok(origin) => origin.clone(),
            Err(error) => {
                let _ =
                    completion_tx.send(ServiceWorkerDirectFetchResult::Failure(error.to_string()));
                return;
            }
        };
        let request_mode = job.request.request_mode;
        let credentials_mode = job.request.credentials_mode;
        let redirect_mode = job.request.redirect_mode();
        let preflight_headers = job.cors_preflight_request_headers;
        job.resource_task_runner.spawn(async move {
            let result = crate::network_host::fetch_browser_subresource_with_preflight_headers(
                request_client,
                request,
                Some(cancel_handle),
                preflight_headers,
            )
            .await;
            let result = match result {
                Ok(response) => {
                    let head = response.head();
                    // This is a network response after a synthetic redirect,
                    // not a worker-produced readable Response. Authorize CORS
                    // before the direct consumer can trust an absent filter.
                    if request_mode == moli_fetch::RequestMode::Cors
                        && let Err(message) = crate::network_host::validate_cors_response_chain(
                            &request_origin,
                            &head,
                            credentials_mode,
                            web_security_disabled,
                        )
                    {
                        let _ =
                            completion_tx.send(ServiceWorkerDirectFetchResult::Failure(message));
                        return;
                    }
                    let response_filter = crate::network_host::network_response_filter(
                        &request_origin,
                        &head,
                        request_mode,
                        redirect_mode,
                        web_security_disabled,
                    );
                    let body = response.clone_body_bytes();
                    let navigation_response =
                        crate::protocol_types::NavigationResponse::from_head_and_body(
                            head,
                            String::from_utf8_lossy(&body).into_owned(),
                            body,
                        );
                    ServiceWorkerDirectFetchResult::Response(ServiceWorkerDirectFetchResponse {
                        service_worker_response_head: None,
                        service_worker_body_is_null: None,
                        response_url: Some(navigation_response.final_url.clone()),
                        response: Box::new(navigation_response),
                        response_filter,
                        from_network_fallback: true,
                    })
                }
                Err(error) => ServiceWorkerDirectFetchResult::Failure(error),
            };
            let _ = completion_tx.send(result);
        });
    }

    pub(super) fn start_detached_service_worker_stream(
        &self,
        job: &mut ServiceWorkerFetchJob,
        response_head: &MaterializedServiceWorkerFetchResponseHead,
        body_source_id: crate::types::NetworkBodySourceId,
    ) -> Result<bool, String> {
        if !service_worker_fetch_can_forward_stream(job, response_head)? {
            return Ok(false);
        }
        let head = service_worker_fetch_stream_response_head(job, response_head);
        let response_filter =
            service_worker_fetch_response_filter(response_head, job.request.redirect_mode());
        job.streaming_body_source_id = Some(body_source_id);
        job.request_client
            .observe_service_worker_response_links(&job.request, &head);
        if let Some(completion) = job.direct_completion_tx.take() {
            let (sender, events) = tokio::sync::mpsc::unbounded_channel();
            job.direct_streaming_tx = Some(sender);
            let _ = completion.send(ServiceWorkerDirectFetchResult::Stream(Box::new(
                super::super::events::ServiceWorkerDirectFetchStream {
                    service_worker_response_head: None,
                    body_source_id,
                    head,
                    response_filter,
                    events,
                },
            )));
        } else {
            let _ = job.completion_tx.send_async_subresource_event(
                AsyncSubresourceFetchEvent::StreamingStarted(Box::new(
                    AsyncSubresourceStreamingStarted {
                        skip_fetch_security_validation: true,
                        response_filter,
                        internal_id: job.internal_id,
                        request_url: job.request.url.clone(),
                        request_method: job.request.method.clone(),
                        request_headers: job.request.request_headers.clone(),
                        request_body: request_body_text(&job.request.body),
                        body_source_id,
                        head,
                        network_request_headers: None,
                    },
                )),
            );
        }
        Ok(true)
    }

    pub(super) fn finish_fetch_stream_started(&self, started: ServiceWorkerFetchStreamStarted) {
        let forward = {
            let state = self.inner.state.lock();
            let Some(job) = state.pending_fetch_jobs.get(&started.event_id) else {
                return;
            };
            if !job.is_bound_to_owner(&started.owner) || job.body_transfer.is_some() {
                return;
            }
            service_worker_fetch_can_forward_stream(job, &started.response_head).and_then(
                |forward| {
                    // Buffered responses still use the navigation and redirect
                    // admission in complete_fetch_with_service_worker_response.
                    if forward
                        && let Some(message) =
                            service_worker_fetch_response_head_rejection(job, &started.response_head)
                    {
                        return Err(message);
                    }
                    Ok(forward)
                },
            )
        };
        let forward = match forward {
            Ok(forward) => forward,
            Err(message) => {
                self.reject_fetch_stream_started(started, message);
                return;
            }
        };
        let (finished, completion) = tokio::sync::oneshot::channel();
        let (runner, cancel, completion_tx, request_client, request, streaming_started, direct) = {
            let mut state = self.inner.state.lock();
            let Some(job) = state.pending_fetch_jobs.get_mut(&started.event_id) else {
                return;
            };
            if !job.is_bound_to_owner(&started.owner) || job.body_transfer.is_some() {
                return;
            }
            if forward {
                self.mark_fetch_event_router_source(job);
            }
            let streaming_started = forward.then(|| AsyncSubresourceStreamingStarted {
                        capture: Some(started.body.clone()),
                        skip_fetch_security_validation: true,
                        response_filter: service_worker_response_type_filter(
                            &started.response_head.metadata,
                        ),
                        internal_id: job.internal_id,
                        request_url: job.request.url.clone(),
                        request_method: job.request.method.clone(),
                        request_headers: job.request.request_headers.clone(),
                        request_body: request_body_text(&job.request.body),
                        body_source_id: started.body_source_id,
                        network_request_headers: None,
                        head: service_worker_fetch_stream_response_head(
                            job,
                            &started.response_head,
                        ),
            });
            let direct = forward.then(|| job.direct_completion_tx.take()).flatten().map(|completion| {
                let (sender, events) = tokio::sync::mpsc::unbounded_channel();
                job.direct_streaming_tx = Some(sender.clone());
                let service_worker_response_head = completion
                    .router_race_event_id
                    .map(|_| Box::new(started.response_head.clone()));
                (
                    completion,
                    sender,
                    super::super::events::ServiceWorkerDirectFetchStream {
                        service_worker_response_head,
                        body_source_id: started.body_source_id,
                        head: service_worker_fetch_stream_response_head(
                            job,
                            &started.response_head,
                        ),
                        response_filter: service_worker_fetch_response_filter(
                            &started.response_head,
                            job.request.redirect_mode(),
                        ),
                        events,
                    },
                )
            });
            job.body_transfer = Some(super::super::state::ServiceWorkerFetchBodyTransfer {
                source_id: started.body_source_id,
                forwarded: forward,
                completion,
            });
            (
                job.resource_task_runner.clone(),
                job.cancel_handle.clone(),
                job.completion_tx.clone(),
                job.request_client.clone(),
                job.request.clone(),
                streaming_started,
                direct,
            )
        };
        let direct_sender = direct.map(|(completion, sender, stream)| {
            if completion.router_race_event_id.is_none() {
                request_client.observe_service_worker_response_links(&request, &stream.head);
            }
            if completion.send(ServiceWorkerDirectFetchResult::Stream(Box::new(stream))).is_err() {
                cancel.cancel();
            }
            sender
        });
        if direct_sender.is_none() && let Some(streaming_started) = streaming_started {
            request_client.observe_service_worker_response_links(&request, &streaming_started.head);
            let event = AsyncSubresourceFetchEvent::StreamingStarted(Box::new(streaming_started));
            if completion_tx.send_async_subresource_event(event).is_err() {
                cancel.cancel();
            }
        }
        runner.spawn(async move {
            let result = if let Some(sender) = direct_sender {
                deliver_direct_service_worker_body(&started.body, &cancel, &sender).await.map(|()| None)
            } else if forward {
                crate::network_host::deliver_document_body(
                    &completion_tx, started.body_source_id, &started.body, Some(&cancel),
                ).await.map(|()| None)
            } else {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        started.body.cancel();
                        Err(crate::network_host::ABORTED_ERROR_TEXT.to_owned())
                    }
                    body = started.body.capture(usize::MAX) => body.map(Some).map_err(|error| error.to_string()),
                }
            };
            if let Some(drained) = started.drained {
                let result = result.as_ref()
                    .map(|body| body.as_ref().map_or_else(|| started.body.captured_len(), |body| body.len()))
                    .map_err(Clone::clone);
                let _ = drained.send(result);
            }
            let _ = finished.send(result);
        });
    }

    pub(super) fn complete_fetch_with_streamed_response(
        &self,
        mut job: ServiceWorkerFetchJob,
        head: MaterializedServiceWorkerFetchResponseHead,
    ) {
        let Some(transfer) = job.body_transfer.take() else {
            self.complete_fetch_with_failure(
                job,
                "Service Worker response body was not transferred".to_owned(),
            );
            return;
        };
        let runner = job.resource_task_runner.clone();
        let service = self.clone();
        runner.spawn(async move {
            let result = transfer
                .completion
                .await
                .unwrap_or_else(|_| Err("Service Worker response body reader closed".to_owned()));
            if transfer.forwarded {
                finish_forwarded_service_worker_body(&job, transfer.source_id, result.map(|_| ()));
                return;
            }
            let result = match result {
                Ok(Some(body)) => tokio::task::spawn_blocking(move || body.materialize_bytes())
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.to_string())),
                Ok(None) => Err("Service Worker response body was not captured".to_owned()),
                Err(error) => Err(error),
            };
            match result {
                Ok(body) => {
                    service.complete_fetch_with_service_worker_response(job, head.with_body(body))
                }
                Err(error) => service.complete_fetch_with_failure(job, error),
            }
        });
    }

    fn reject_fetch_stream_started(
        &self,
        started: ServiceWorkerFetchStreamStarted,
        message: String,
    ) {
        let rejected = {
            let mut state = self.inner.state.lock();
            {
                let Some(version) = state.versions.get(&started.owner.version_id()) else {
                    return;
                };
                if &version.run != started.owner.run_identity() {
                    return;
                }
            }
            let Some(job) = state.pending_fetch_jobs.remove(&started.event_id) else {
                return;
            };
            if !job.is_bound_to_owner(&started.owner) {
                return;
            }
            let stream_cancel = state.versions.get(&job.version_id()).and_then(|version| {
                if version.run_owner() != *job.owner() {
                    return None;
                }
                let ServiceWorkerVersionRunningState::Running { host } = &version.running_state
                else {
                    return None;
                };
                (host.run_owner() == *job.owner()).then_some((
                    host.clone(),
                    started.event_id,
                    started.body_source_id,
                ))
            });
            if let Some(version) = state.versions.get_mut(&started.owner.version_id()) {
                version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            }
            job.cancel_handle.cancel();
            started.body.cancel();
            let unregistration_progress = self.unregistration_progress_for_version_if_ready_locked(
                &mut state,
                started.owner.version_id(),
            );
            let activation_progress = if unregistration_progress.is_empty() {
                self.activation_progress_for_active_version_if_ready_locked(
                    &mut state,
                    started.owner.version_id(),
                )
            } else {
                Vec::new()
            };
            let idle_timeout =
                self.maybe_schedule_idle_timeout_locked(&mut state, started.owner.version_id());
            let mut lifecycle_progress = unregistration_progress;
            lifecycle_progress.extend(activation_progress);
            Some((job, idle_timeout, lifecycle_progress, stream_cancel))
        };
        let Some((job, idle_timeout, lifecycle_progress, stream_cancel)) = rejected else {
            return;
        };
        if let Some((host, event_id, body_source_id)) = stream_cancel {
            host.cancel_fetch_stream(event_id, body_source_id);
        }
        let result = ServiceWorkerFetchResult::Failure(message.clone());
        let diagnostic =
            super::event_completion::service_worker_fetch_diagnostic_from_job_result(&job, &result);
        self.enqueue_target_fetch_diagnostic(
            started.owner.version_id(),
            started.owner.cloned_run_identity(),
            diagnostic,
        );
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
        self.complete_fetch_with_failure(job, message);
    }

    pub(super) fn complete_fetch_with_service_worker_response(
        &self,
        mut job: ServiceWorkerFetchJob,
        response: ServiceWorkerFetchResponse,
    ) {
        self.close_job_router_race(&job);
        job.cancel_pending_navigation_preload();
        let internal_race = job.router_race_request_cancel_handle.is_some();
        let service_worker_response_head = internal_race.then(|| Box::new(response.head.clone()));
        let service_worker_body_is_null = Some(response.head.body_is_null);
        // Navigation FetchEvents use manual redirects. The navigation owner
        // consumes the underlying response and admits the next request.
        if let Some(message) = service_worker_fetch_response_head_rejection(&job, &response.head) {
            self.complete_fetch_with_network_failure(
                job,
                message,
                crate::network_host::FAILED_ERROR_TEXT.to_owned(),
            );
            return;
        }
        let response_url = response.head.metadata.final_url().cloned();
        let final_url = response_url
            .clone()
            .unwrap_or_else(|| job.request.url.clone());
        if let Err(message) = validate_service_worker_fetch_response_head_security_policy(
            &job,
            &final_url,
            &response.head.headers,
        ) {
            self.complete_fetch_with_failure(job, message);
            return;
        }
        if job.response_delivery == super::super::state::ServiceWorkerFetchResponseDelivery::Client
            && is_redirect_status(response.head.status)
            && response
                .head
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("location"))
            && job.request.redirect_mode() == moli_fetch::RequestRedirectMode::Error
            && !internal_race
        {
            self.complete_fetch_with_network_failure(
                job,
                "FetchEvent.respondWith rejected a redirect Response for a request whose redirect mode is error".to_owned(),
                crate::network_host::FAILED_ERROR_TEXT.to_owned(),
            );
            return;
        }
        if job.response_delivery == super::super::state::ServiceWorkerFetchResponseDelivery::Client
            && is_redirect_status(response.head.status)
            && job.request.redirect_mode() == moli_fetch::RequestRedirectMode::Follow
            && !job
                .direct_completion_tx
                .as_ref()
                .is_some_and(|completion| completion.defer_redirects)
        {
            match service_worker_redirect_target(&job, &response) {
                Ok(Some(next_url)) => {
                    if let Err(error) =
                        apply_service_worker_synthetic_redirect(&mut job, response, next_url)
                    {
                        self.complete_fetch_with_failure(job, error);
                        return;
                    }
                    let request = fetch_request_for_job(&job);
                    if let Err(job) = self.dispatch_controlled_fetch_job(job, request) {
                        self.dispatch_fetch_fallback(*job);
                    }
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    self.complete_fetch_with_network_failure(
                        job,
                        error,
                        crate::network_host::FAILED_ERROR_TEXT.to_owned(),
                    );
                    return;
                }
            }
        }
        if !internal_race
            && let Err(message) = validate_service_worker_fetch_response_body_security_policy(
                &job, &response, &final_url,
            )
        {
            self.complete_fetch_with_failure(job, message);
            return;
        }
        if !internal_race && response.head.body_is_null && !job.metadata.integrity.is_empty() {
            self.complete_fetch_with_failure(
                job,
                "fetch: integrity metadata requires a non-null response body".to_owned(),
            );
            return;
        }
        let response_filter =
            service_worker_fetch_response_filter(&response.head, job.request.redirect_mode());
        let navigation_response = crate::protocol_types::NavigationResponse::from_head_and_body(
            moli_fetch::ResponseHead {
                status_text: Some(response.head.status_text.clone()),
                final_url,
                status: response.head.status,
                headers: response.head.headers,
                request_cookie_report: job.request_cookie_report,
                request_include_credentials: response.head.metadata.request_include_credentials,
                cookie_set_reports: Vec::new(),
                redirected: response.head.metadata.redirected
                    || !job.request.redirect_chain().is_empty(),
                redirect_chain: job.request.redirect_chain().to_vec(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                negotiated_http_version: None,
            },
            String::from_utf8_lossy(&response.body).into_owned(),
            response.body,
        )
        .with_redirect_source(moli_fetch::RedirectSource::ServiceWorker);
        if !internal_race && job.streaming_body_source_id.is_none() {
            job.request_client
                .observe_service_worker_response_links(&job.request, &navigation_response.head());
        }
        if let Some(direct) = job.direct_streaming_tx.take() {
            let _ = direct
                .send(super::super::events::ServiceWorkerDirectFetchStreamEvent::Finished(Ok(())));
            return;
        }
        if let Some(completion_tx) = job.direct_completion_tx.take() {
            let _ = completion_tx.send(ServiceWorkerDirectFetchResult::Response(
                ServiceWorkerDirectFetchResponse {
                    service_worker_response_head,
                    service_worker_body_is_null,
                    response_url,
                    response: Box::new(navigation_response),
                    response_filter,
                    from_network_fallback: false,
                },
            ));
            return;
        }
        let _ = job
            .completion_tx
            .send_async_subresource(AsyncSubresourceFetchCompletion {
                body_is_null: Some(response.head.body_is_null),
                internal_id: job.internal_id,
                request_url: job.request.url,
                request_method: job.request.method,
                request_headers: job.request.request_headers.clone(),
                request_body: request_body_text(&job.request.body),
                response_status_text: Some(response.head.status_text),
                skip_fetch_security_validation: true,
                response_filter,
                network_error_text: None,
                result: Ok(navigation_response).into(),
            });
    }

    pub(super) fn complete_fetch_with_failure(&self, job: ServiceWorkerFetchJob, message: String) {
        self.complete_fetch_with_failure_inner(job, message, None);
    }

    fn complete_fetch_with_network_failure(
        &self,
        job: ServiceWorkerFetchJob,
        message: String,
        network_error_text: String,
    ) {
        self.complete_fetch_with_failure_inner(job, message, Some(network_error_text));
    }

    fn complete_fetch_with_failure_inner(
        &self,
        mut job: ServiceWorkerFetchJob,
        message: String,
        mut network_error_text: Option<String>,
    ) {
        self.close_job_router_race(&job);
        job.cancel_pending_navigation_preload();
        if network_error_text.is_none() {
            network_error_text = service_worker_fetch_failure_network_error_text(&message);
        }
        if let Some(transfer) = job.body_transfer.take() {
            if transfer.forwarded {
                job.resource_task_runner.clone().spawn(async move {
                    let _ = transfer.completion.await;
                    finish_forwarded_service_worker_body(&job, transfer.source_id, Err(message));
                });
                return;
            }
            job.cancel_handle.cancel();
        }
        if let Some(completion_tx) = job.direct_completion_tx.take() {
            let _ = completion_tx.send(ServiceWorkerDirectFetchResult::Failure(message));
            return;
        }
        let _ = job
            .completion_tx
            .send_async_subresource(AsyncSubresourceFetchCompletion {
                body_is_null: None,
                internal_id: job.internal_id,
                request_url: job.request.url,
                request_method: job.request.method,
                request_headers: job.request.request_headers.clone(),
                request_body: request_body_text(&job.request.body),
                response_status_text: None,
                skip_fetch_security_validation: false,
                response_filter: None,
                network_error_text,
                result: Err(message).into(),
            });
    }
}

async fn deliver_direct_service_worker_body(
    body: &crate::network::ResourceInterceptionBody,
    cancel: &moli_fetch::FetchCancelHandle,
    sender: &tokio::sync::mpsc::UnboundedSender<super::super::events::ServiceWorkerDirectFetchStreamEvent>,
) -> Result<(), String> {
    use super::super::events::ServiceWorkerDirectFetchStreamEvent;

    let mut offset = 0;
    loop {
        let (bytes, eof) = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                body.cancel();
                return Err(crate::network_host::ABORTED_ERROR_TEXT.to_owned());
            }
            () = sender.closed() => {
                body.cancel();
                return Err("service worker response body channel closed".to_owned());
            }
            chunk = body.read_chunk(offset, 64 * 1024) => chunk.map_err(|error| error.to_string())?,
        };
        if !bytes.is_empty() {
            offset += bytes.len();
            if sender.send(ServiceWorkerDirectFetchStreamEvent::Chunk(bytes)).is_err() {
                body.cancel();
                return Err("service worker response body channel closed".to_owned());
            }
        }
        if eof {
            return Ok(());
        }
    }
}

fn finish_forwarded_service_worker_body(
    job: &ServiceWorkerFetchJob,
    body_source_id: crate::types::NetworkBodySourceId,
    result: Result<(), String>,
) {
    if let Some(direct) = job.direct_streaming_tx.as_ref() {
        let _ = direct.send(super::super::events::ServiceWorkerDirectFetchStreamEvent::Finished(result));
        return;
    }
    let _ = job.completion_tx.send_async_subresource_event(
        AsyncSubresourceFetchEvent::StreamingFinished(AsyncSubresourceStreamingFinished {
            internal_id: job.internal_id,
            body_source_id,
            result,
        }),
    );
}

fn service_worker_fetch_failure_network_error_text(message: &str) -> Option<String> {
    if matches_service_worker_respond_with_fetch_failure(message) {
        Some(crate::network_host::FAILED_ERROR_TEXT.to_owned())
    } else {
        None
    }
}

fn matches_service_worker_respond_with_fetch_failure(message: &str) -> bool {
    message.starts_with("FetchEvent.respondWith promise rejected:")
        || message == "FetchEvent.respondWith failed to attach promise reactions"
        || message == "FetchEvent.respondWith failed to attach response body reactions"
        || message.starts_with("FetchEvent.respondWith failed to materialize Response body:")
        || message.starts_with("FetchEvent.respondWith rejected ")
        || message.starts_with("FetchEvent.respondWith requires ")
        || message == "FetchEvent.respondWith Response has an invalid URL."
        || message == "FetchEvent.respondWith failed to materialize Response body bytes."
        || message == "FetchEvent.respondWith ReadableStream body chunks must be Uint8Array."
        || message.starts_with("failed to resolve redirect location `")
}

pub(super) fn service_worker_fetch_browser_metadata(
    resource_type: crate::types::SubresourceResourceType,
    destination: ServiceWorkerRequestDestination,
) -> moli_fetch::BrowserRequestMetadata {
    use crate::types::SubresourceResourceType as Resource;
    use moli_fetch::BrowserRequestMetadata as Metadata;
    match (destination, resource_type) {
        (ServiceWorkerRequestDestination::AudioWorklet, _) => Metadata::AudioWorklet,
        (ServiceWorkerRequestDestination::Worker, _) => Metadata::Worker,
        (ServiceWorkerRequestDestination::SharedWorker, _) => Metadata::SharedWorker,
        (ServiceWorkerRequestDestination::Json, _) => Metadata::JsonModule,
        (ServiceWorkerRequestDestination::Text, _) => Metadata::TextModule,
        (_, Resource::Audio) => Metadata::Audio,
        (_, Resource::Image) => Metadata::Image,
        (_, Resource::Font) => Metadata::Font,
        (_, Resource::TextTrack) => Metadata::TextTrack,
        (_, Resource::Video) => Metadata::Video,
        (_, Resource::EventSource) => Metadata::EventSource,
        (_, Resource::Manifest) => Metadata::Manifest,
        (_, Resource::Xhr) => Metadata::Xhr,
        (_, Resource::Script) => Metadata::Script,
        (_, Resource::Stylesheet) => Metadata::Style,
        _ => Metadata::Fetch,
    }
}

fn service_worker_fetch_response_requires_body_security_policy(
    job: &ServiceWorkerFetchJob,
) -> bool {
    !job.request_client.web_security_disabled()
        && job.request.request_mode == moli_fetch::RequestMode::NoCors
        && matches!(
            job.network_context.resource_type,
            crate::types::SubresourceResourceType::Fetch
                | crate::types::SubresourceResourceType::Xhr
        )
}

fn validate_service_worker_fetch_response_body_security_policy(
    job: &ServiceWorkerFetchJob,
    response: &ServiceWorkerFetchResponse,
    final_url: &Url,
) -> Result<(), String> {
    if !service_worker_fetch_response_requires_body_security_policy(job) {
        return Ok(());
    }

    crate::network_host::validate_opaque_response_blocking_with_body(
        job.request
            .browser_origin()
            .map_err(|error| error.to_string())?,
        final_url,
        &response.head.headers,
        &response.body,
    )
}

fn validate_service_worker_fetch_response_head_security_policy(
    job: &ServiceWorkerFetchJob,
    final_url: &Url,
    headers: &[(String, Vec<u8>)],
) -> Result<(), String> {
    if job.request.request_mode != moli_fetch::RequestMode::NoCors
        || matches!(
            job.network_context.resource_type,
            crate::types::SubresourceResourceType::WebSocket
        )
    {
        return Ok(());
    }

    let origin = job
        .request
        .browser_origin()
        .map_err(|error| error.to_string())?;
    crate::network_host::validate_cross_origin_resource_policy(origin, final_url, headers)?;
    crate::network_host::validate_cross_origin_embedder_and_document_isolation_policy(
        origin,
        final_url,
        headers,
        job.request.request_mode,
        job.request.credentials_mode,
        job.network_context
            .policy_context
            .cross_origin_embedder_policy,
        job.network_context.policy_context.document_isolation_policy,
    )
}

fn service_worker_fetch_response_head_rejection(
    job: &ServiceWorkerFetchJob,
    head: &MaterializedServiceWorkerFetchResponseHead,
) -> Option<String> {
    match head.metadata.response_type.as_str() {
        "error" => {
            return Some("FetchEvent.respondWith rejected an error Response".to_owned());
        }
        "cors" if job.request.request_mode == moli_fetch::RequestMode::SameOrigin => {
            return Some(
                "FetchEvent.respondWith rejected a cors Response for a same-origin request"
                    .to_owned(),
            );
        }
        "opaque" => {
            if let Some(message) =
                crate::service_worker_runtime::service_worker_opaque_response_rejection(
                    job.request.request_mode,
                    job.destination,
                )
            {
                return Some(message);
            }
        }
        "opaqueredirect"
            if job.request.redirect_mode() != moli_fetch::RequestRedirectMode::Manual =>
        {
            return Some(
                "FetchEvent.respondWith rejected an opaqueredirect Response for a request whose redirect mode is not manual"
                    .to_owned(),
            );
        }
        _ => {}
    }
    if head.metadata.redirected
        && job.request.redirect_mode() != moli_fetch::RequestRedirectMode::Follow
    {
        return Some(
            "FetchEvent.respondWith rejected a redirected Response for a request whose redirect mode is not follow"
                .to_owned(),
        );
    }
    None
}

fn service_worker_fetch_response_filter(
    response: &moli_fetch_types::FetchResponseHead,
    redirect_mode: moli_fetch::RequestRedirectMode,
) -> Option<AsyncSubresourceFetchResponseFilter> {
    let mut metadata = response.metadata.clone();
    if redirect_mode == moli_fetch::RequestRedirectMode::Manual
        && is_redirect_status(response.status)
        && metadata.response_type.is_readable()
    {
        metadata.response_type = crate::types::FetchResponseType::OpaqueRedirect;
    }
    service_worker_response_type_filter(&metadata)
}

fn service_worker_response_type_filter(
    metadata: &moli_fetch_types::FetchResponseMetadata,
) -> Option<AsyncSubresourceFetchResponseFilter> {
    (metadata.response_type != crate::types::FetchResponseType::Error)
        .then(|| AsyncSubresourceFetchResponseFilter::service_worker(metadata.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_task_queue::RendererResourceCompletionSender;
    use std::collections::{HashMap, HashSet, VecDeque};
    use url::Url;

    fn test_request_client(service: &ServiceWorkerRuntimeServiceOwner) -> ResourceRequestClient {
        service.request_client()
    }

    fn test_resource_task_runner() -> crate::network::RendererResourceTaskRunner {
        crate::network::RendererResourceTaskRunner::for_test()
    }

    fn expect_direct_fetch_fallback(
        receiver: &mut tokio::sync::oneshot::Receiver<ServiceWorkerDirectFetchResult>,
    ) {
        assert!(matches!(
            receiver.try_recv(),
            Ok(ServiceWorkerDirectFetchResult::Fallback)
        ));
    }

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    fn test_launch_config(
        service: &ServiceWorkerRuntimeServiceOwner,
        scope_url: &Url,
    ) -> ServiceWorkerVersionLaunchConfig {
        let browser_context_runtime = service.browser_context_runtime();
        ServiceWorkerVersionLaunchConfig::restored(
            scope_url.clone(),
            browser_context_runtime.worker_context_runtime(),
            service.inner.browser_resource_runtime.clone(),
        )
    }

    fn insert_active_fetch_job(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
    ) -> Url {
        insert_active_fetch_job_with_redirect_mode(
            service,
            event_id,
            version_id,
            run,
            internal_id,
            completion_tx,
            moli_fetch::RequestRedirectMode::Follow,
        )
    }

    fn insert_active_fetch_job_with_redirect_mode(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
        redirect_mode: moli_fetch::RequestRedirectMode,
    ) -> Url {
        insert_active_fetch_job_with_modes(
            service,
            event_id,
            version_id,
            run,
            internal_id,
            completion_tx,
            moli_fetch::RequestMode::Cors,
            redirect_mode,
        )
    }

    fn insert_active_fetch_job_with_modes(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
        request_mode: moli_fetch::RequestMode,
        redirect_mode: moli_fetch::RequestRedirectMode,
    ) -> Url {
        insert_active_fetch_job_with_modes_and_destination(
            service,
            event_id,
            version_id,
            run,
            internal_id,
            completion_tx,
            request_mode,
            redirect_mode,
            ServiceWorkerRequestDestination::Empty,
        )
    }

    fn insert_active_fetch_job_with_modes_and_resource_type(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
        request_mode: moli_fetch::RequestMode,
        redirect_mode: moli_fetch::RequestRedirectMode,
        resource_type: crate::types::SubresourceResourceType,
    ) -> Url {
        insert_active_fetch_job_with_modes_destination_and_resource_type(
            service,
            event_id,
            version_id,
            run,
            internal_id,
            completion_tx,
            request_mode,
            redirect_mode,
            ServiceWorkerRequestDestination::Empty,
            resource_type,
        )
    }

    fn insert_active_fetch_job_with_modes_and_destination(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
        request_mode: moli_fetch::RequestMode,
        redirect_mode: moli_fetch::RequestRedirectMode,
        destination: ServiceWorkerRequestDestination,
    ) -> Url {
        insert_active_fetch_job_with_modes_destination_and_resource_type(
            service,
            event_id,
            version_id,
            run,
            internal_id,
            completion_tx,
            request_mode,
            redirect_mode,
            destination,
            crate::types::SubresourceResourceType::Fetch,
        )
    }

    fn insert_active_fetch_job_with_modes_destination_and_resource_type(
        service: &ServiceWorkerRuntimeServiceOwner,
        event_id: ServiceWorkerEventId,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
        internal_id: u64,
        completion_tx: RendererResourceCompletionSender,
        request_mode: moli_fetch::RequestMode,
        redirect_mode: moli_fetch::RequestRedirectMode,
        destination: ServiceWorkerRequestDestination,
        resource_type: crate::types::SubresourceResourceType,
    ) -> Url {
        let registration_id = ServiceWorkerRegistrationId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/sw.js");
        let document_url = url("https://example.test/app/page.html");
        let request_url = url("https://example.test/app/data.txt");
        let client_id = ServiceWorkerClientId::from_u64_for_test(7);
        let mut state = service.inner.state.lock();
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: script_url.clone(),
                installing_version_id: None,
                waiting_version_id: None,
                active_version_id: Some(version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::from([client_id]),
            },
        );
        state.live_clients.insert(
            client_id,
            ServiceWorkerClient {
                id: client_id,
                exposed_id: service_worker_exposed_client_id(client_id),
                creation_url: document_url.clone(),
                document_url: document_url.clone(),
                client_type: ServiceWorkerClientType::Window,
                frame_type: ServiceWorkerClientFrameType::TopLevel,
                visibility_state: ServiceWorkerClientVisibilityState::Visible,
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                secure_context: true,
                execution_ready: true,
                discarded_or_frozen: false,
                window_document: Some(ServiceWorkerClientDocument::new(
                    crate::native_bridge::WindowDocumentOwner::for_test(0),
                )),
                window_subscription: None,
                endpoint: ServiceWorkerClientEndpoint::Page(
                    crate::page_task_queue::RendererPageServiceWorkerTestHarness::new().sender(),
                ),
                focused: false,
            },
        );
        state.versions.insert(
            version_id,
            ServiceWorkerVersion {
                router_rules: Vec::new(),
                id: version_id,
                registration_id,
                script_url: script_url.clone(),
                final_script_url: Some(script_url.clone()),
                main_script_resource: None,
                imported_script_resources: Default::default(),
                allow_identical_script_update: true,
                should_pause_on_start_for_devtools: false,
                script_kind: WorkerScriptKind::Classic,
                fetch_handler_existence: ServiceWorkerFetchHandlerExistence::Unknown,
                fetch_handler_type: ServiceWorkerFetchHandlerType::NoHandler,
                launch_config: test_launch_config(service, &scope_url),
                lifecycle_state: ServiceWorkerVersionLifecycleState::Activated,
                running_state: ServiceWorkerVersionRunningState::Stopped,
                pending_start_events: VecDeque::new(),
                pending_activation_fetch_events: VecDeque::new(),
                in_flight_event_count: 1,
                run: run.clone(),
                idle_timeout_token: None,
                skip_waiting_requested: false,
                last_start_error: None,
            },
        );
        state.pending_fetch_jobs.insert(
            event_id,
            ServiceWorkerFetchJob {
                response_delivery: Default::default(),
                initial_redirect_count: 0,
                direct_streaming_tx: None,
                request_body_owner: None,
                body_stream: None,
                request: {
                    let origin = moli_url::WebOrigin::from_url(&document_url);
                    let initiator = (document_url).clone();
                    moli_fetch::Request::new_browser(
                        "GET",
                        request_url.clone(),
                        None,
                        vec![("accept".to_owned(), "text/plain".to_owned())],
                        origin,
                    )
                    .with_initiator_url(&initiator)
                    .with_request_mode(request_mode)
                    .with_credentials_mode(moli_fetch::RequestCredentialsMode::SameOrigin)
                    .with_redirect_mode(redirect_mode)
                    .with_fetch_priority_hint(None)
                },
                internal_id,
                owner: Some(ServiceWorkerRunOwner::new(version_id, run.clone())),
                cors_preflight_request_headers: Vec::new(),
                client_id: Some(client_id),
                resulting_client_id: None,
                destination,
                is_reload: false,
                metadata: Default::default(),
                request_cookie_report: None,
                network_context: AsyncSubresourceNetworkContext {
                    frame_id: None,
                    request_origin: moli_url::WebOrigin::from_url(&document_url),
                    document_url,
                    resource_type,
                    policy_context: Default::default(),
                },
                completion_tx,
                request_client: test_request_client(service),
                resource_task_runner: test_resource_task_runner(),
                cancel_handle: moli_fetch::FetchCancelHandle::new(),
                navigation_preload_cancel_handle: None,
                router_race_request_cancel_handle: None,
                body_transfer: None,
                direct_completion_tx: None,
            },
        );
        request_url
    }

    fn pop_async_subresource_completion(
        queue: &mut crate::page_task_queue::RendererResourceCompletionTestHarness,
    ) -> AsyncSubresourceFetchCompletion {
        match queue.pop_next_async_subresource_event() {
            Some(crate::types::AsyncSubresourceFetchEvent::Completion(completion)) => *completion,
            other => panic!("expected async subresource completion, got {other:?}"),
        }
    }

    fn pop_async_subresource_event(
        queue: &mut crate::page_task_queue::RendererResourceCompletionTestHarness,
    ) -> AsyncSubresourceFetchEvent {
        match queue.pop_next_async_subresource_event() {
            Some(event) => event,
            other => panic!("expected async subresource event, got {other:?}"),
        }
    }

    #[test]
    fn credentialless_network_fallback_preserves_fetch_event_credentials() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(212);
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            ServiceWorkerVersionId(1),
            &RendererServiceWorkerRunIdentity::fresh(),
            312,
            completion_queue.sender(),
        );
        let mut job = service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .remove(&event_id)
            .unwrap();
        job.request.credentials_mode = moli_fetch::RequestCredentialsMode::Include;
        job.network_context
            .policy_context
            .cross_origin_embedder_policy =
            crate::cross_origin_isolation::CrossOriginEmbedderPolicy::Credentialless;
        let same_origin_url = job.request.url.clone();
        let cross_origin_url = url("https://other.test/data");
        for mode in [
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestMode::SameOrigin,
            moli_fetch::RequestMode::Navigate,
        ] {
            job.request.request_mode = mode;
            let fallback = service_worker_network_fallback_request_for_job(&job);
            assert!(fallback.allows_credentials_for_url(&same_origin_url));
            assert_eq!(
                fallback.allows_credentials_for_url(&cross_origin_url),
                mode != moli_fetch::RequestMode::NoCors,
            );
            assert_eq!(
                fetch_request_for_job(&job).credentials_mode,
                moli_fetch::RequestCredentialsMode::Include,
            );
            assert_eq!(
                job.request.credentials_mode,
                moli_fetch::RequestCredentialsMode::Include,
            );
        }
    }

    #[test]
    fn event_source_network_fallback_preserves_long_lived_request_metadata() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(30);
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            ServiceWorkerVersionId(1),
            &RendererServiceWorkerRunIdentity::fresh(),
            310,
            completion_queue.sender(),
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::EventSource,
        );
        let job = service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .remove(&event_id)
            .expect("EventSource service worker fetch job");

        let request = service_worker_network_fallback_request_for_job(&job);
        assert_eq!(
            request.browser_request_metadata(),
            Some(moli_fetch::BrowserRequestMetadata::EventSource)
        );
        assert_eq!(request.cache_mode(), moli_fetch::RequestCacheMode::NoStore);
    }

    #[test]
    fn response_completion_projects_service_worker_response_to_subresource_queue() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(21);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let request_url = insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            301,
            completion_queue.sender(),
        );
        let final_url = url("https://example.test/app/final.txt");

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(final_url.clone())).into_iter().collect(),
                        redirected: false,
                    },
                    status: 202,
                    status_text: "Accepted".to_owned(),
                    headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                },
                body: b"service-worker-body".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 301);
        assert_eq!(completion.request_url, request_url);
        assert_eq!(completion.request_method, "GET");
        assert_eq!(completion.response_status_text.as_deref(), Some("Accepted"));
        assert!(completion.skip_fetch_security_validation);
        assert_eq!(
            completion.response_filter.as_ref().map(|filter| (
                filter.response_type(),
                filter
                    .service_worker_metadata()
                    .expect("SW response metadata")
                    .timing_allow_passed,
            )),
            Some((crate::types::FetchResponseType::Basic, true))
        );
        let response = completion
            .result
            .expect("service worker response should resolve");
        assert_eq!(response.final_url, final_url);
        assert_eq!(response.status, 202);
        assert!(!response.redirected);
        assert_eq!(
            response.headers,
            vec![("content-type".to_owned(), b"text/plain".to_vec())]
        );
        assert_eq!(response.body_text(), "service-worker-body");
    }

    #[test]
    fn fetch_integrity_rejects_synthetic_null_bodies_but_preserves_empty_bodies() {
        for integrity in ["", "sha1-ignored", " "] {
            for body_is_null in [false, true] {
                let service = new_service_worker_runtime_service();
                let event_id = ServiceWorkerEventId(21);
                let version_id = ServiceWorkerVersionId(1);
                let run = RendererServiceWorkerRunIdentity::fresh();
                let mut queue =
                    crate::page_task_queue::RendererResourceCompletionTestHarness::new();
                let final_url = insert_active_fetch_job(
                    &service,
                    event_id,
                    version_id,
                    &run,
                    301,
                    queue.sender(),
                );
                service
                    .inner
                    .state
                    .lock()
                    .pending_fetch_jobs
                    .get_mut(&event_id)
                    .unwrap()
                    .metadata
                    .integrity = integrity.to_owned();
                service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
                    event_id,
                    owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                        version_id, run,
                    ),
                    result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                        head: moli_fetch_types::FetchResponseHead {
                            body_is_null,

                            metadata: moli_fetch_types::FetchResponseMetadata {
                                cors_exposed_header_names: None,

                                request_include_credentials: false,

                                response_type: moli_fetch_types::FetchResponseType::Default,
                                timing_allow_passed: true,
                                url_list: (Some(final_url)).into_iter().collect(),
                                redirected: false,
                            },
                            status: 200,
                            status_text: "OK".to_owned(),
                            headers: Vec::new(),
                        },
                        body: Vec::new(),
                    }),
                });
                let completion = pop_async_subresource_completion(&mut queue);
                assert_eq!(
                    completion.result.is_ok(),
                    integrity.is_empty() || !body_is_null,
                    "integrity={integrity:?}, body_is_null={body_is_null}"
                );
            }
        }
    }

    #[test]
    fn fetch_integrity_defers_service_worker_stream_handover() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(21);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let final_url =
            insert_active_fetch_job(&service, event_id, version_id, &run, 301, queue.sender());
        service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .get_mut(&event_id)
            .unwrap()
            .metadata
            .integrity = "sha1-ignored".to_owned();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                version_id,
                run.clone(),
            ),
            body_source_id: 77,
            response_head: MaterializedServiceWorkerFetchResponseHead {
                body_is_null: false,
                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(final_url.clone())).into_iter().collect(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
        });
        assert!(queue.pop_next_async_subresource_event().is_none());
        service.finish_fetch_stream_chunk(ServiceWorkerFetchStreamChunk {
            event_id,
            body_source_id: 77,
            bytes: b"hello".to_vec(),
        });
        assert!(queue.pop_next_async_subresource_event().is_none());
        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(final_url)).into_iter().collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                },
                body: b"hello integrity".to_vec(),
            }),
        });
        let completion = pop_async_subresource_completion(&mut queue);
        assert_eq!(
            completion
                .result
                .expect("completed integrity response")
                .body_bytes(),
            b"hello integrity"
        );
        assert!(queue.pop_next_async_subresource_event().is_none());
    }

    #[test]
    fn xhr_upload_listener_preflight_survives_service_worker_network_fallback() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(211);
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            ServiceWorkerVersionId(1),
            &RendererServiceWorkerRunIdentity::fresh(),
            311,
            completion_queue.sender(),
        );
        let mut job = service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .remove(&event_id)
            .unwrap();
        job.network_context.resource_type = crate::types::SubresourceResourceType::Xhr;
        job.metadata.use_cors_preflight = true;
        let request = service_worker_network_fallback_request_for_job(&job);
        assert!(request.use_cors_preflight());
        let request_origin = moli_url::WebOrigin::from_url(&job.network_context.document_url);
        let request_url = url("https://other.test/upload");
        let preflight_headers = crate::network_host::cors_preflight_request_headers(
            !request_origin.same_origin_url(&request_url),
            &request_url,
            "POST",
            &[],
            request.use_cors_preflight(),
        )
        .expect("upload listener should force the fallback's simple POST through OPTIONS");
        assert_eq!(
            preflight_headers,
            vec![(
                "Access-Control-Request-Method".to_owned(),
                "POST".to_owned()
            )]
        );
    }

    fn test_body_pipe() -> (
        crate::network::ResourceInterceptionBody,
        tokio::sync::mpsc::Sender<Vec<u8>>,
        tokio::sync::oneshot::Sender<anyhow::Result<()>>,
    ) {
        let (send, receive) = tokio::sync::mpsc::channel(1);
        let (finish, completion) = tokio::sync::oneshot::channel();
        (
            crate::network::ResourceInterceptionBody::from_pipe(
                receive,
                completion,
                moli_fetch::FetchCancelHandle::new(),
                None,
            ),
            send,
            finish,
        )
    }

    async fn wait_for_stream_event(
        queue: &mut crate::page_task_queue::RendererResourceCompletionTestHarness,
    ) -> AsyncSubresourceFetchEvent {
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                queue.wait_for_arrival_without_timeout()
            )
            .await
            .unwrap()
        );
        pop_async_subresource_event(queue)
    }

    #[tokio::test]
    async fn streaming_fetch_events_project_to_subresource_stream_queue() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(211);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let body_source_id = 77;
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let request_url = insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            301,
            completion_queue.sender(),
        );
        let final_url = url("https://example.test/app/final.txt");

        let (body, chunks, finish) = test_body_pipe();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            body,
            drained: None,
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                version_id,
                run.clone(),
            ),
            body_source_id,
            response_head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(final_url.clone())).into_iter().collect(),
                    redirected: false,
                },
                status: 202,
                status_text: "Accepted".to_owned(),
                headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
            },
        });

        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 301);
                assert_eq!(started.request_url, request_url);
                assert_eq!(started.body_source_id, body_source_id);
                assert_eq!(started.head.final_url, final_url);
                assert_eq!(started.head.status, 202);
            }
            other => panic!("expected streaming start, got {other:?}"),
        }

        chunks.send(b"AB".to_vec()).await.unwrap();

        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                assert_eq!(chunk.body_source_id, body_source_id);
                assert_eq!(chunk.bytes, b"AB".to_vec());
            }
            other => panic!("expected streaming chunk, got {other:?}"),
        }

        drop(chunks);
        finish.send(Ok(())).unwrap();
        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Streamed {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(final_url)).into_iter().collect(),
                        redirected: false,
                    },
                    status: 202,
                    status_text: "Accepted".to_owned(),
                    headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                },
                body_len: 2,
            },
        });

        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                assert_eq!(finished.internal_id, 301);
                assert_eq!(finished.body_source_id, body_source_id);
                assert_eq!(finished.result, Ok(()));
            }
            other => panic!("expected streaming finish, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn streaming_fetch_failure_projects_to_subresource_stream_error() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(212);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let body_source_id = 78;
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            302,
            completion_queue.sender(),
        );
        let final_url = url("https://example.test/app/stream.txt");

        let (body, chunks, finish) = test_body_pipe();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            body,
            drained: None,
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                version_id,
                run.clone(),
            ),
            body_source_id,
            response_head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(final_url)).into_iter().collect(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
            },
        });
        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingStarted(started) => {
                assert_eq!(started.internal_id, 302);
                assert_eq!(started.body_source_id, body_source_id);
            }
            other => panic!("expected streaming start, got {other:?}"),
        }

        chunks.send(b"partial".to_vec()).await.unwrap();
        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingChunk(chunk) => {
                assert_eq!(chunk.body_source_id, body_source_id);
                assert_eq!(chunk.bytes, b"partial".to_vec());
            }
            other => panic!("expected streaming chunk, got {other:?}"),
        }

        drop(chunks);
        finish
            .send(Err(anyhow::anyhow!(
                "FetchEvent.respondWith stream aborted"
            )))
            .unwrap();
        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Failure(
                "FetchEvent.respondWith stream aborted".to_owned(),
            ),
        });

        match wait_for_stream_event(&mut completion_queue).await {
            AsyncSubresourceFetchEvent::StreamingFinished(finished) => {
                assert_eq!(finished.internal_id, 302);
                assert_eq!(finished.body_source_id, body_source_id);
                assert_eq!(
                    finished.result,
                    Err("FetchEvent.respondWith stream aborted".to_owned())
                );
            }
            other => panic!("expected streaming finish error, got {other:?}"),
        }
    }

    #[test]
    fn redirect_filter_service_worker_responses_without_location_preserve_request_mode() {
        use moli_fetch::RequestRedirectMode::{Error, Follow, Manual};
        for status in [301, 302, 303, 307, 308] {
            for mode in [Follow, Manual, Error] {
                let service = new_service_worker_runtime_service();
                let event_id = ServiceWorkerEventId(1);
                let version_id = ServiceWorkerVersionId(1);
                let run = RendererServiceWorkerRunIdentity::fresh();
                let mut completion_queue =
                    crate::page_task_queue::RendererResourceCompletionTestHarness::new();
                let request_url = insert_active_fetch_job_with_redirect_mode(
                    &service,
                    event_id,
                    version_id,
                    &run,
                    1,
                    completion_queue.sender(),
                    mode,
                );
                let headers = vec![("X-Visible".to_owned(), b"present".to_vec())];
                service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
                    event_id,
                    owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                        version_id, run,
                    ),
                    result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                        head: moli_fetch_types::FetchResponseHead {
                            body_is_null: false,

                            metadata: moli_fetch_types::FetchResponseMetadata {
                                cors_exposed_header_names: None,

                                request_include_credentials: false,

                                response_type: moli_fetch_types::FetchResponseType::Default,
                                timing_allow_passed: true,
                                url_list: (None).into_iter().collect(),
                                redirected: false,
                            },
                            status,
                            status_text: "No Location".to_owned(),
                            headers: headers.clone(),
                        },
                        body: b"redirect body".to_vec(),
                    }),
                });
                let completion = pop_async_subresource_completion(&mut completion_queue);
                assert_eq!(
                    completion.response_filter,
                    Some(
                        crate::types::AsyncSubresourceFetchResponseFilter::service_worker(
                            moli_fetch_types::FetchResponseMetadata {
                                response_type: if mode == Manual {
                                    crate::types::FetchResponseType::OpaqueRedirect
                                } else {
                                    crate::types::FetchResponseType::Default
                                },
                                ..Default::default()
                            },
                        )
                    )
                );
                assert!(completion.network_error_text.is_none());
                let response = completion.result.expect("redirect response");
                assert_eq!(response.status, status);
                assert_eq!(response.final_url, request_url);
                assert_eq!(response.headers, headers);
                assert_eq!(response.body_text(), "redirect body");
                assert!(!response.redirected);
            }
        }
    }

    #[test]
    fn response_completion_projects_opaque_response_filter_to_subresource_queue() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(35);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            315,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Opaque,
                        timing_allow_passed: false,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 315);
        assert_eq!(
            completion.response_filter.as_ref().map(|filter| (
                filter.response_type(),
                filter
                    .service_worker_metadata()
                    .expect("SW response metadata")
                    .timing_allow_passed,
            )),
            Some((crate::types::FetchResponseType::Opaque, false))
        );
        let response = completion
            .result
            .expect("no-cors opaque response should resolve");
        assert_eq!(response.status, 0);
    }

    #[test]
    fn response_completion_projects_opaqueredirect_response_filter_to_subresource_queue() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(36);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            316,
            completion_queue.sender(),
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestRedirectMode::Manual,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::OpaqueRedirect,
                        timing_allow_passed: false,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 316);
        assert_eq!(
            completion.response_filter.as_ref().map(|filter| (
                filter.response_type(),
                filter
                    .service_worker_metadata()
                    .expect("SW response metadata")
                    .timing_allow_passed,
            )),
            Some((crate::types::FetchResponseType::OpaqueRedirect, false))
        );
        let response = completion
            .result
            .expect("manual opaqueredirect response should resolve");
        assert_eq!(response.status, 0);
    }

    #[test]
    fn response_completion_projects_redirected_service_worker_response() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(24);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            304,
            completion_queue.sender(),
        );
        let final_url = url("https://example.test/app/redirect-final.txt");

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(final_url.clone())).into_iter().collect(),
                        redirected: true,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                },
                body: b"redirected-body".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 304);
        let response = completion
            .result
            .expect("follow redirect mode should accept redirected response");
        assert_eq!(response.final_url, final_url);
        assert!(response.redirected);
        assert!(response.redirect_chain.is_empty());
        assert_eq!(response.body_text(), "redirected-body");
    }

    #[test]
    fn response_completion_rejects_redirected_response_for_non_follow_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(25);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_redirect_mode(
            &service,
            event_id,
            version_id,
            &run,
            305,
            completion_queue.sender(),
            moli_fetch::RequestRedirectMode::Manual,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://example.test/app/manual-final.txt")))
                            .into_iter()
                            .collect(),
                        redirected: true,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                },
                body: b"manual-redirected-body".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 305);
        assert_eq!(completion.response_status_text, None);
        assert!(!completion.skip_fetch_security_validation);
        assert_eq!(
            completion.result.err().as_deref(),
            Some(
                "FetchEvent.respondWith rejected a redirected Response for a request whose redirect mode is not follow"
            )
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
    }

    #[test]
    fn response_completion_rejects_redirect_response_for_error_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(30);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_redirect_mode(
            &service,
            event_id,
            version_id,
            &run,
            310,
            completion_queue.sender(),
            moli_fetch::RequestRedirectMode::Error,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 302,
                    status_text: "Found".to_owned(),
                    headers: vec![(
                        "location".to_owned(),
                        b"https://example.test/redirected.txt".to_vec(),
                    )],
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 310);
        assert_eq!(
            completion.result.err().as_deref(),
            Some(
                "FetchEvent.respondWith rejected a redirect Response for a request whose redirect mode is error"
            )
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_maps_respond_with_promise_rejection_to_failed_network_error() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(33);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            313,
            completion_queue.sender(),
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Failure(
                "FetchEvent.respondWith promise rejected: Error: fetch-boom".to_owned(),
            ),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 313);
        assert_eq!(
            completion.result.err().as_deref(),
            Some("FetchEvent.respondWith promise rejected: Error: fetch-boom")
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_leaves_generic_fetch_failure_network_error_unspecified() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(34);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            314,
            completion_queue.sender(),
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Failure(
                "service worker fetch dispatch failed: worker is not running".to_owned(),
            ),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 314);
        assert_eq!(
            completion.result.err().as_deref(),
            Some("service worker fetch dispatch failed: worker is not running")
        );
        assert_eq!(completion.network_error_text, None);
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_preserves_redirect_response_for_manual_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(31);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let request_url = insert_active_fetch_job_with_redirect_mode(
            &service,
            event_id,
            version_id,
            &run,
            311,
            completion_queue.sender(),
            moli_fetch::RequestRedirectMode::Manual,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 302,
                    status_text: "Found".to_owned(),
                    headers: vec![("location".to_owned(), b"/manual-target.txt".to_vec())],
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 311);
        assert!(completion.skip_fetch_security_validation);
        assert_eq!(
            completion.response_filter.as_ref().map(|filter| (
                filter.response_type(),
                filter
                    .service_worker_metadata()
                    .expect("SW response metadata")
                    .timing_allow_passed,
            )),
            Some((crate::types::FetchResponseType::OpaqueRedirect, true))
        );
        let response = completion
            .result
            .expect("manual redirect response should be delivered");
        assert_eq!(response.final_url, request_url);
        assert_eq!(response.status, 302);
        assert!(!response.redirected);
        assert!(response.redirect_chain.is_empty());
        assert_eq!(
            response.headers,
            vec![("location".to_owned(), b"/manual-target.txt".to_vec())]
        );
    }

    #[test]
    fn response_completion_follows_redirect_response_by_dispatching_next_fetch_event() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(32);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            312,
            completion_queue.sender(),
        );
        {
            let mut state = service.inner.state.lock();
            let version = state.versions.get_mut(&version_id).unwrap();
            version.running_state = ServiceWorkerVersionRunningState::Starting {
                host: RendererServiceWorkerHost::new_loading(&ServiceWorkerRunOwner::new(
                    version_id,
                    run.clone(),
                )),
            };
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 302,
                    status_text: "Found".to_owned(),
                    headers: vec![(
                        "Location".to_owned(),
                        b"https://example.test/app/next.txt".to_vec(),
                    )],
                },
                body: Vec::new(),
            }),
        });

        assert!(
            !completion_queue.has_ready_completion(),
            "follow redirect should not complete the original fetch yet"
        );
        let state = service.inner.state.lock();
        let version = state.versions.get(&version_id).unwrap();
        assert_eq!(version.pending_start_events.len(), 1);
        let ServiceWorkerPendingStartEvent::Fetch(event) = &version.pending_start_events[0] else {
            panic!("expected redirected fetch event");
        };
        assert_eq!(event.request.url, url("https://example.test/app/next.txt"));
        let redirected_job = state
            .pending_fetch_jobs
            .get(&event.event_id)
            .expect("redirected fetch job should be pending");
        assert_eq!(redirected_job.internal_id, 312);
        assert_eq!(
            redirected_job.request.url,
            url("https://example.test/app/next.txt")
        );
        assert_eq!(redirected_job.request.redirect_count(), 1);
        assert_eq!(redirected_job.request.redirect_chain().len(), 1);
        assert_eq!(
            redirected_job.request.redirect_chain()[0].source,
            moli_fetch::RedirectSource::ServiceWorker
        );
        assert_eq!(
            redirected_job.request.redirect_chain()[0].from_url,
            url("https://example.test/app/data.txt")
        );
        assert_eq!(
            redirected_job.request.redirect_chain()[0].to_url,
            url("https://example.test/app/next.txt")
        );
    }

    #[test]
    fn synthetic_redirect_checks_policy_and_retains_it_for_network_fallback() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(31);
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            ServiceWorkerVersionId(1),
            &RendererServiceWorkerRunIdentity::fresh(),
            313,
            completion_queue.sender(),
        );
        let mut job = service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .remove(&event_id)
            .unwrap();
        let checked = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let observed = checked.clone();
        job.request = job
            .request
            .with_redirect_check(moli_fetch::RequestRedirectCheck::new(move |next_url| {
                observed.lock().push(next_url.clone());
                if next_url.host_str() == Some("blocked.test") {
                    Err("blocked by redirect policy".to_owned())
                } else {
                    Ok(())
                }
            }));
        let redirect = || ServiceWorkerFetchResponse {
            head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (None).into_iter().collect(),
                    redirected: false,
                },
                status: 302,
                status_text: "Found".to_owned(),
                headers: Vec::new(),
            },
            body: Vec::new(),
        };
        let allowed = url("https://example.test/app/allowed");
        let blocked = url("https://blocked.test/target");
        apply_service_worker_synthetic_redirect(&mut job, redirect(), allowed.clone()).unwrap();
        let fallback = service_worker_network_fallback_request_for_job(&job);
        assert_eq!(
            fallback.check_redirect_target(&blocked).unwrap_err(),
            "blocked by redirect policy",
        );
        assert_eq!(
            apply_service_worker_synthetic_redirect(&mut job, redirect(), blocked.clone())
                .unwrap_err(),
            "blocked by redirect policy",
        );
        assert_eq!(job.request.url, allowed);
        assert_eq!(job.request.redirect_count(), 1);
        assert_eq!(*checked.lock(), vec![allowed, blocked.clone(), blocked]);
    }

    #[test]
    fn synthetic_redirect_follow_rewrites_job_and_records_redirect_chain() {
        let service = new_service_worker_runtime_service();
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let request_url = url("https://example.test/app/post");
        let mut job = ServiceWorkerFetchJob {
            response_delivery: Default::default(),
            initial_redirect_count: 0,
            direct_streaming_tx: None,
            request_body_owner: None,
            body_stream: None,
            request: {
                let origin = moli_url::WebOrigin::from_url(&request_url);
                let initiator = request_url.clone();
                moli_fetch::Request::new_browser(
                    "POST",
                    request_url.clone(),
                    Some(bytes::Bytes::from_static(b"payload")),
                    vec![
                        ("content-type".to_owned(), "text/plain".to_owned()),
                        ("x-keep".to_owned(), "yes".to_owned()),
                    ],
                    origin,
                )
                .with_initiator_url(&initiator)
                .with_request_mode(moli_fetch::RequestMode::Cors)
                .with_credentials_mode(moli_fetch::RequestCredentialsMode::SameOrigin)
                .with_redirect_mode(moli_fetch::RequestRedirectMode::Follow)
                .with_fetch_priority_hint(None)
            },
            internal_id: 312,
            owner: Some(ServiceWorkerRunOwner::fresh(ServiceWorkerVersionId(1))),
            cors_preflight_request_headers: Vec::new(),
            client_id: Some(ServiceWorkerClientId::from_u64_for_test(0)),
            resulting_client_id: None,
            destination: ServiceWorkerRequestDestination::Empty,
            is_reload: false,
            metadata: Default::default(),
            request_cookie_report: None,
            network_context: AsyncSubresourceNetworkContext {
                frame_id: None,
                request_origin: moli_url::WebOrigin::from_url(&request_url),
                document_url: request_url.clone(),
                resource_type: crate::types::SubresourceResourceType::Fetch,
                policy_context: Default::default(),
            },
            completion_tx: completion_queue.sender(),
            request_client: test_request_client(&service),
            resource_task_runner: test_resource_task_runner(),
            cancel_handle: moli_fetch::FetchCancelHandle::new(),
            navigation_preload_cancel_handle: None,
            router_race_request_cancel_handle: None,
            body_transfer: None,
            direct_completion_tx: None,
        };
        let origin = moli_url::WebOrigin::from_url(&url("https://initiator.test/"));
        job.request = job
            .request
            .with_request_origin(origin.clone())
            .with_cache_mode(moli_fetch::RequestCacheMode::Validate)
            .with_network_partition_key(Some("partition".to_owned()))
            .without_inferred_referrer()
            .with_fetch_priority_hint(Some(moli_fetch::FetchPriorityHint::High));
        let response = ServiceWorkerFetchResponse {
            head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(request_url.clone())).into_iter().collect(),
                    redirected: false,
                },
                status: 303,
                status_text: "See Other".to_owned(),
                headers: vec![("Location".to_owned(), b"next".to_vec())],
            },
            body: Vec::new(),
        };
        for (location, expected) in [
            (
                b"next?utf8=\xe2\x98\x83".as_slice(),
                "https://example.test/app/next?utf8=%E2%98%83",
            ),
            (
                b"next?bad=\xff".as_slice(),
                "https://example.test/app/next?bad=%FF",
            ),
            (
                b"next?%e2%98%83\xe2\x98\x83".as_slice(),
                "https://example.test/app/next?%e2%98%83%E2%98%83",
            ),
        ] {
            let raw_response = ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    headers: vec![("Location".to_owned(), location.to_vec())],
                    ..response.head.clone()
                },
                ..response.clone()
            };
            assert_eq!(
                service_worker_redirect_target(&job, &raw_response).unwrap(),
                Some(url(expected))
            );
        }
        let next_url = service_worker_redirect_target(&job, &response)
            .expect("redirect target should resolve")
            .expect("redirect target should be present");

        apply_service_worker_synthetic_redirect(&mut job, response, next_url.clone())
            .expect("synthetic redirect should apply");

        assert_eq!(next_url, url("https://example.test/app/next"));
        assert_eq!(job.request.url, next_url);
        assert_eq!(job.request.method, "GET");
        assert_eq!(request_body_text(&job.request.body), None);
        assert_eq!(job.request.body, None);
        assert_eq!(
            job.request.request_headers.clone(),
            vec![("x-keep".to_owned(), "yes".to_owned())].into()
        );
        assert_eq!(
            job.cors_preflight_request_headers,
            job.request.request_headers.to_byte_strings()
        );
        assert_eq!(job.request.redirect_count(), 1);
        assert_eq!(job.request.redirect_chain().len(), 1);
        assert_eq!(job.request.redirect_chain()[0].from_url, request_url);
        assert_eq!(job.request.redirect_chain()[0].to_url, next_url);
        assert_eq!(job.request.redirect_chain()[0].status, 303);

        let fallback = service_worker_network_fallback_request_for_job(&job);
        assert_eq!(fallback.url, next_url);
        assert_eq!(fallback.method, "GET");
        assert_eq!(fallback.body, None);
        assert_eq!(fallback.request_headers, job.request.request_headers);
        assert!(fallback.browser_origin().unwrap().same_origin(&origin));
        assert_eq!(
            fallback.cache_mode(),
            moli_fetch::RequestCacheMode::Validate
        );
        assert_eq!(fallback.network_partition_key(), Some("partition"));
        assert!(fallback.referrer_header_value(&fallback.url).is_none());
        assert_eq!(
            fallback.priority_hints.fetch_priority,
            Some(moli_fetch::FetchPriorityHint::High)
        );
        assert_eq!(fallback.redirect_count(), 1);
    }

    #[test]
    fn response_completion_rejects_generated_relative_redirect_for_follow_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(33);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            333,
            completion_queue.sender(),
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 302,
                    status_text: "Found".to_owned(),
                    headers: vec![("Location".to_owned(), b"relative-target.txt".to_vec())],
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 333);
        assert_eq!(
            completion.result.err().as_deref(),
            Some(
                "failed to resolve redirect location `relative-target.txt` for a generated response without a response URL"
            )
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_resolves_relative_redirect_against_fetched_response_url() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(37);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        let request_url = insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            337,
            completion_queue.sender(),
        );
        let response_url = url("https://redirect-source.test/resources/redirect.py");

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(response_url.clone())).into_iter().collect(),
                        redirected: false,
                    },
                    status: 302,
                    status_text: "Found".to_owned(),
                    headers: vec![("Location".to_owned(), b"blank.html".to_vec())],
                },
                body: Vec::new(),
            }),
        });

        assert_eq!(request_url.as_str(), "https://example.test/app/data.txt");
        assert!(
            !completion_queue.has_ready_completion(),
            "follow redirect should not complete the original fetch yet"
        );
        let state = service.inner.state.lock();
        let version = state.versions.get(&version_id).unwrap();
        assert_eq!(version.pending_start_events.len(), 1);
        let ServiceWorkerPendingStartEvent::Fetch(event) = &version.pending_start_events[0] else {
            panic!("expected redirected fetch event");
        };
        assert_eq!(
            event.request.url,
            url("https://redirect-source.test/resources/blank.html")
        );
        let redirected_job = state
            .pending_fetch_jobs
            .get(&event.event_id)
            .expect("redirected fetch job should be pending");
        assert_eq!(redirected_job.internal_id, 337);
        assert_eq!(
            redirected_job.request.url,
            url("https://redirect-source.test/resources/blank.html")
        );
        assert_eq!(redirected_job.request.redirect_count(), 1);
        assert_eq!(redirected_job.request.redirect_chain().len(), 1);
        assert_eq!(
            redirected_job.request.redirect_chain()[0].from_url,
            response_url
        );
        assert_eq!(
            redirected_job.request.redirect_chain()[0].to_url,
            url("https://redirect-source.test/resources/blank.html")
        );
    }

    #[test]
    fn response_completion_rejects_error_response() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(26);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            306,
            completion_queue.sender(),
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Error,
                        timing_allow_passed: false,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 306);
        assert_eq!(completion.response_status_text, None);
        assert!(!completion.skip_fetch_security_validation);
        assert_eq!(
            completion.result.err().as_deref(),
            Some("FetchEvent.respondWith rejected an error Response")
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
    }

    #[test]
    fn response_completion_rejects_cors_response_for_same_origin_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(27);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            307,
            completion_queue.sender(),
            moli_fetch::RequestMode::SameOrigin,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Cors,
                        timing_allow_passed: false,
                        url_list: (Some(url("https://cross-origin.test/data.txt")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 307);
        assert_eq!(
            completion.result.err().as_deref(),
            Some("FetchEvent.respondWith rejected a cors Response for a same-origin request")
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_rejects_opaque_response_for_non_no_cors_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(28);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            308,
            completion_queue.sender(),
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Opaque,
                        timing_allow_passed: false,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 308);
        assert_eq!(
            completion.result.err().as_deref(),
            Some(
                "FetchEvent.respondWith rejected an opaque Response for a request whose mode is not no-cors"
            )
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn response_completion_rejects_opaque_response_for_client_request() {
        let service = new_service_worker_runtime_service();
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();

        for (index, destination) in [
            ServiceWorkerRequestDestination::Document,
            ServiceWorkerRequestDestination::Iframe,
            ServiceWorkerRequestDestination::Worker,
            ServiceWorkerRequestDestination::SharedWorker,
        ]
        .into_iter()
        .enumerate()
        {
            let event_id = ServiceWorkerEventId(40 + index as u64);
            let mut completion_queue =
                crate::page_task_queue::RendererResourceCompletionTestHarness::new();
            insert_active_fetch_job_with_modes_and_destination(
                &service,
                event_id,
                version_id,
                &run,
                320 + index as u64,
                completion_queue.sender(),
                moli_fetch::RequestMode::NoCors,
                moli_fetch::RequestRedirectMode::Follow,
                destination,
            );

            service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
                event_id,
                owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(
                    version_id,
                    run.clone(),
                ),
                result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                    head: moli_fetch_types::FetchResponseHead {
                        body_is_null: false,

                        metadata: moli_fetch_types::FetchResponseMetadata {
                            cors_exposed_header_names: None,

                            request_include_credentials: false,

                            response_type: moli_fetch_types::FetchResponseType::Opaque,
                            timing_allow_passed: false,
                            url_list: (None).into_iter().collect(),
                            redirected: false,
                        },
                        status: 0,
                        status_text: String::new(),
                        headers: Vec::new(),
                    },
                    body: Vec::new(),
                }),
            });

            let completion = pop_async_subresource_completion(&mut completion_queue);
            assert_eq!(completion.internal_id, 320 + index as u64);
            assert_eq!(
                completion.result.err().as_deref(),
                Some("FetchEvent.respondWith rejected an opaque Response for a client request")
            );
            assert_eq!(
                completion.network_error_text.as_deref(),
                Some(crate::network_host::FAILED_ERROR_TEXT)
            );
            assert!(!completion.skip_fetch_security_validation);
        }
    }

    #[test]
    fn response_completion_rejects_no_cors_service_worker_response_blocked_by_corp() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(50);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            330,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/image.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("content-type".to_owned(), b"image/png".to_vec()),
                        (
                            "cross-origin-resource-policy".to_owned(),
                            b"same-origin".to_vec(),
                        ),
                    ],
                },
                body: b"blocked".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 330);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("CORP should reject")
                .contains("Cross-Origin-Resource-Policy")
        );
    }

    #[test]
    fn response_completion_rejects_no_cors_image_service_worker_response_blocked_by_corp() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(58);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            338,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/image.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("content-type".to_owned(), b"image/png".to_vec()),
                        (
                            "cross-origin-resource-policy".to_owned(),
                            b"same-origin".to_vec(),
                        ),
                    ],
                },
                body: b"blocked".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 338);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("image CORP should reject")
                .contains("Cross-Origin-Resource-Policy")
        );
    }

    #[test]
    fn response_completion_rejects_no_cors_service_worker_response_blocked_by_coep_require_corp() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(53);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            333,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::RequireCorp;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 333);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("COEP require-corp should reject")
                .contains("Cross-Origin-Embedder-Policy")
        );
    }

    #[test]
    fn response_completion_rejects_no_cors_image_service_worker_response_blocked_by_coep_require_corp()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(55);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            335,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::RequireCorp;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 335);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("COEP require-corp should reject image responses")
                .contains("Cross-Origin-Embedder-Policy")
        );
    }

    #[test]
    fn response_completion_allows_no_cors_service_worker_response_with_coep_require_corp_and_corp_cross_origin()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(54);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            334,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::RequireCorp;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("content-type".to_owned(), b"image/png".to_vec()),
                        (
                            "cross-origin-resource-policy".to_owned(),
                            b"cross-origin".to_vec(),
                        ),
                    ],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 334);
        assert!(completion.skip_fetch_security_validation);
        assert!(completion.result.is_ok());
    }

    #[test]
    fn response_completion_allows_no_cors_image_service_worker_response_with_coep_require_corp_and_corp_cross_origin()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(56);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            336,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::RequireCorp;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("content-type".to_owned(), b"image/png".to_vec()),
                        (
                            "cross-origin-resource-policy".to_owned(),
                            b"cross-origin".to_vec(),
                        ),
                    ],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 336);
        assert!(completion.skip_fetch_security_validation);
        assert!(completion.result.is_ok());
    }

    #[test]
    fn response_completion_allows_no_cors_service_worker_response_with_coep_credentialless_without_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(59);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            339,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::Credentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::SameOrigin;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 339);
        assert!(completion.skip_fetch_security_validation);
        assert!(completion.result.is_ok());
    }

    #[test]
    fn response_completion_rejects_no_cors_service_worker_response_with_coep_credentialless_and_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(60);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            340,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::Credentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::Include;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 340);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        let error = completion
            .result
            .expect_err("COEP credentialless should reject credentialed no-cors responses");
        assert!(error.contains("Cross-Origin-Embedder-Policy"));
        assert!(error.contains("credentialless"));
    }

    #[test]
    fn response_completion_rejects_no_cors_image_service_worker_response_blocked_by_dip_require_corp()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(70);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            370,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .document_isolation_policy =
                crate::cross_origin_isolation::DocumentIsolationPolicy::IsolateAndRequireCorp;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 370);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        let error = completion
            .result
            .expect_err("DIP isolate-and-require-corp should reject image responses");
        assert!(error.contains("Document-Isolation-Policy"));
        assert!(error.contains("isolate-and-require-corp"));
    }

    #[test]
    fn response_completion_allows_no_cors_service_worker_response_with_dip_credentialless_without_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(71);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            371,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context.policy_context.document_isolation_policy =
                crate::cross_origin_isolation::DocumentIsolationPolicy::IsolateAndCredentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::SameOrigin;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 371);
        assert!(completion.skip_fetch_security_validation);
        assert!(completion.result.is_ok());
    }

    #[test]
    fn response_completion_rejects_no_cors_service_worker_response_with_dip_credentialless_and_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(72);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            372,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context.policy_context.document_isolation_policy =
                crate::cross_origin_isolation::DocumentIsolationPolicy::IsolateAndCredentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::Include;
        }

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
                },
                body: b"png".to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 372);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        let error = completion
            .result
            .expect_err("DIP isolate-and-credentialless should reject credentialed responses");
        assert!(error.contains("Document-Isolation-Policy"));
        assert!(error.contains("isolate-and-credentialless"));
    }

    #[test]
    fn stream_start_rejects_no_cors_service_worker_response_blocked_by_coep_require_corp() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(57);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let body_source_id = 107;
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            337,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist")
                .network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::RequireCorp;
        }

        let (body, chunks, finish) = test_body_pipe();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            body,
            drained: None,
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            body_source_id,
            response_head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                        .into_iter()
                        .collect(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
            },
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 337);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("COEP require-corp should reject before stream chunks")
                .contains("Cross-Origin-Embedder-Policy")
        );

        assert!(chunks.is_closed());
        drop(finish);
        assert!(!completion_queue.has_ready_completion());
    }

    #[test]
    fn stream_start_rejects_no_cors_service_worker_response_blocked_by_coep_credentialless_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(61);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let body_source_id = 108;
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            341,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context
                .policy_context
                .cross_origin_embedder_policy =
                crate::cross_origin_isolation::CrossOriginEmbedderPolicy::Credentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::Include;
        }

        let (body, chunks, finish) = test_body_pipe();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            body,
            drained: None,
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            body_source_id,
            response_head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                        .into_iter()
                        .collect(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
            },
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 341);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        let error = completion
            .result
            .expect_err("COEP credentialless should reject before stream chunks");
        assert!(error.contains("Cross-Origin-Embedder-Policy"));
        assert!(error.contains("credentialless"));

        assert!(chunks.is_closed());
        drop(finish);
        assert!(!completion_queue.has_ready_completion());
    }

    #[test]
    fn stream_start_rejects_no_cors_service_worker_response_blocked_by_dip_credentialless_credentials()
     {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(73);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let body_source_id = 109;
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes_and_resource_type(
            &service,
            event_id,
            version_id,
            &run,
            373,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
            crate::types::SubresourceResourceType::Image,
        );
        {
            let mut state = service.inner.state.lock();
            let job = state
                .pending_fetch_jobs
                .get_mut(&event_id)
                .expect("pending fetch job should exist");
            job.network_context.policy_context.document_isolation_policy =
                crate::cross_origin_isolation::DocumentIsolationPolicy::IsolateAndCredentialless;
            job.request.credentials_mode = moli_fetch::RequestCredentialsMode::Include;
        }

        let (body, chunks, finish) = test_body_pipe();
        service.finish_fetch_stream_started(ServiceWorkerFetchStreamStarted {
            body,
            drained: None,
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            body_source_id,
            response_head: moli_fetch_types::FetchResponseHead {
                body_is_null: false,

                metadata: moli_fetch_types::FetchResponseMetadata {
                    cors_exposed_header_names: None,

                    request_include_credentials: false,

                    response_type: moli_fetch_types::FetchResponseType::Default,
                    timing_allow_passed: true,
                    url_list: (Some(url("https://cdn.example.test/app/pixel.png")))
                        .into_iter()
                        .collect(),
                    redirected: false,
                },
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("content-type".to_owned(), b"image/png".to_vec())],
            },
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 373);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        let error = completion
            .result
            .expect_err("DIP isolate-and-credentialless should reject before stream chunks");
        assert!(error.contains("Document-Isolation-Policy"));
        assert!(error.contains("isolate-and-credentialless"));

        assert!(chunks.is_closed());
        drop(finish);
        assert!(!completion_queue.has_ready_completion());
    }

    #[test]
    fn response_completion_rejects_no_cors_service_worker_response_blocked_by_orb() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(51);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            331,
            completion_queue.sender(),
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/data.json")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
                },
                body: br#"{"secret":true}"#.to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 331);
        assert_eq!(completion.response_status_text, None);
        assert_eq!(completion.response_filter, None);
        assert!(!completion.skip_fetch_security_validation);
        assert!(
            completion
                .result
                .expect_err("ORB should reject")
                .contains("OpaqueResponseBlocking")
        );
    }

    #[test]
    fn response_completion_does_not_reapply_cors_to_service_worker_response() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(52);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            332,
            completion_queue.sender(),
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::Default,
                        timing_allow_passed: true,
                        url_list: (Some(url("https://cdn.example.test/app/data.json")))
                            .into_iter()
                            .collect(),
                        redirected: false,
                    },
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
                },
                body: br#"{"visible":true}"#.to_vec(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 332);
        assert!(completion.skip_fetch_security_validation);
        assert_eq!(
            completion.response_filter.as_ref().map(|filter| (
                filter.response_type(),
                filter
                    .service_worker_metadata()
                    .expect("SW response metadata")
                    .timing_allow_passed,
            )),
            Some((crate::types::FetchResponseType::Basic, true))
        );
        let response = completion
            .result
            .expect("Service Worker response should not need ACAO");
        assert_eq!(response.status, 200);
        assert_eq!(response.body_text(), r#"{"visible":true}"#);
    }

    #[test]
    fn response_completion_rejects_opaqueredirect_response_for_non_manual_request() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(29);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job_with_modes(
            &service,
            event_id,
            version_id,
            &run,
            309,
            completion_queue.sender(),
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestRedirectMode::Follow,
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Response(ServiceWorkerFetchResponse {
                head: moli_fetch_types::FetchResponseHead {
                    body_is_null: false,

                    metadata: moli_fetch_types::FetchResponseMetadata {
                        cors_exposed_header_names: None,

                        request_include_credentials: false,

                        response_type: moli_fetch_types::FetchResponseType::OpaqueRedirect,
                        timing_allow_passed: false,
                        url_list: (None).into_iter().collect(),
                        redirected: false,
                    },
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                body: Vec::new(),
            }),
        });

        let completion = pop_async_subresource_completion(&mut completion_queue);
        assert_eq!(completion.internal_id, 309);
        assert_eq!(
            completion.result.err().as_deref(),
            Some(
                "FetchEvent.respondWith rejected an opaqueredirect Response for a request whose redirect mode is not manual"
            )
        );
        assert_eq!(
            completion.network_error_text.as_deref(),
            Some(crate::network_host::FAILED_ERROR_TEXT)
        );
        assert!(!completion.skip_fetch_security_validation);
    }

    #[test]
    fn direct_fallback_does_not_start_a_second_resource_dispatch() {
        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(22);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let mut completion_queue =
            crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            302,
            completion_queue.sender(),
        );
        let (direct_completion_tx, mut direct_completion_rx) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .get_mut(&event_id)
            .expect("active fetch job")
            .direct_completion_tx = Some(
            crate::service_worker_runtime::ServiceWorkerDirectFetchCompletion::buffered(
                direct_completion_tx,
            ),
        );

        service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
            event_id,
            owner: crate::service_worker_runtime::ServiceWorkerRunOwner::new(version_id, run),
            result: ServiceWorkerFetchResult::Fallback,
        });

        expect_direct_fetch_fallback(&mut direct_completion_rx);
        assert!(!completion_queue.has_ready_completion());
    }

    #[test]
    fn network_fallback_uses_the_captured_runner_without_an_ambient_runtime() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fallback server");
        let address = listener.local_addr().expect("fallback server address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept fallback request");
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).expect("read fallback request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nfallback",
                )
                .expect("write fallback response");
        });

        let service = new_service_worker_runtime_service();
        let event_id = ServiceWorkerEventId(22);
        let version_id = ServiceWorkerVersionId(1);
        let run = RendererServiceWorkerRunIdentity::fresh();
        let completion_queue = crate::page_task_queue::RendererResourceCompletionTestHarness::new();
        insert_active_fetch_job(
            &service,
            event_id,
            version_id,
            &run,
            302,
            completion_queue.sender(),
        );
        let (direct_completion_tx, direct_completion_rx) = tokio::sync::oneshot::channel();
        let mut job = service
            .inner
            .state
            .lock()
            .pending_fetch_jobs
            .remove(&event_id)
            .expect("active fetch job");
        job.request.url =
            Url::parse(&format!("http://{address}/fallback")).expect("fallback request URL");
        job.network_context.document_url =
            Url::parse(&format!("http://{address}/page")).expect("fallback document URL");
        job.network_context.request_origin = (&job.network_context.document_url).into();
        job.request = job
            .request
            .with_initiator_url(&job.network_context.document_url)
            .with_request_origin(job.network_context.request_origin.clone());
        job.request.record_redirect(moli_fetch::RedirectInfo {
            source: moli_fetch::RedirectSource::ServiceWorker,
            from_url: job.network_context.document_url.clone(),
            to_url: job.request.url.clone(),
            status: 302,
            headers: Vec::new(),
            network_extra_info_available: false,
            request_extra_info: None,
            dispatched_request: None,
            response_extra_info: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            negotiated_http_version: None,
        });
        job.direct_completion_tx = Some(
            crate::service_worker_runtime::ServiceWorkerDirectFetchCompletion::buffered(
                direct_completion_tx,
            ),
        );

        // This test intentionally calls from a plain test thread. The
        // fallback must use the runner captured by the original resource
        // authority rather than trying to discover an ambient Tokio runtime.
        service.dispatch_fetch_fallback(job);

        let result = direct_completion_rx
            .blocking_recv()
            .expect("network fallback completion");
        let ServiceWorkerDirectFetchResult::Response(response) = result else {
            panic!("expected network fallback response, got {result:?}");
        };
        assert_eq!(response.response.status, 200);
        assert_eq!(response.response.body_text(), "fallback");
        server.join().expect("fallback server should finish");
    }
}
