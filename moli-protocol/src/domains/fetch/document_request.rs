use anyhow::{Context, Result};

use crate::conn::{
    BackgroundNavigationClaimError, CdpConnection, DocumentNavigationToken,
    NavigationDispatchState, NavigationLoadOutcome, PendingFetchNavigation,
    PreparedCapturedNavigationResponse, ProtocolWorkflowDriver,
};
use crate::domains::{
    command_output::CommandOutputBuffer, command_output::CommandOutputPlan, network,
};
use moli_core::network::NavigationInterception;
use moli_core::page::SubresourceAuthCredentials;
use moli_fetch::{
    NetworkFetchResult, NetworkObservationJournal, RawResponse, RedirectSource,
    StreamingRawResponse,
};

use super::{
    helpers::{extract_auth_challenge, populate_auth_challenge_origin},
    navigation,
};

/// The paused navigation's request and retry budget leave shared state
/// together. Network headers, Digest replay and challenge bodies are ordinary
/// awaits; only interpreting the accepted response needs another state turn.
pub(crate) struct PreparedInterceptedNavigationRequest {
    pending: PendingFetchNavigation,
    request: Option<Result<NavigationInterception>>,
    renderer_runtime: Option<moli_core::runtime::RendererBrowserContextRuntime>,
    buffered: bool,
    handle_auth: bool,
    prior_journal: Option<NetworkObservationJournal>,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Fetch response-stage interception after {0:?} authentication is not supported for navigation without buffering"
)]
struct UnsupportedNavigationAuthInterception(moli_core::page::SubresourceAuthScheme);

pub(crate) enum FetchNavigationResponse {
    Streaming(NetworkFetchResult<StreamingRawResponse>),
    Captured(NetworkFetchResult<RawResponse>),
}

pub(crate) enum PreparedFetchNavigationResponse {
    Captured(Result<Box<PreparedCapturedNavigationResponse>>),
    Streaming(Box<crate::conn::PreparedStreamingNavigationResponse>),
    Result(Result<NavigationLoadOutcome>),
    Transferred(CommandOutputPlan),
    Superseded,
}

impl PreparedFetchNavigationResponse {
    pub(crate) fn prepare_streaming(
        conn: &mut CdpConnection,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        response: NetworkFetchResult<StreamingRawResponse>,
        progress: network::MainDocumentBodyProgressSource,
        response_code: Option<u16>,
        response_headers: Option<Vec<(String, Vec<u8>)>>,
        service_worker_client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    ) -> Self {
        let Some(token) = token else {
            return Self::Superseded;
        };
        match conn.prepare_streaming_navigation_response(
            token,
            navigation,
            response,
            progress,
            response_code,
            response_headers,
        ) {
            Ok(response) => Self::Streaming(Box::new(
                response.with_service_worker_client(service_worker_client),
            )),
            Err(BackgroundNavigationClaimError::AlreadyClaimed) => {
                Self::Transferred(CommandOutputPlan::default())
            }
            Err(BackgroundNavigationClaimError::Stale) => Self::Superseded,
        }
    }
}

impl PreparedInterceptedNavigationRequest {
    pub(crate) fn new(
        conn: &mut CdpConnection,
        mut pending: PendingFetchNavigation,
        auth: Option<SubresourceAuthCredentials>,
        prior_journal: Option<NetworkObservationJournal>,
    ) -> Self {
        let handle_auth = conn.target_fetch_matches_auth_required_for_owner(
            &pending.navigation.protocol_scope(),
            &pending.navigation.requested_url,
        );
        let buffered = !navigation::navigation_response_stage_auth_can_stream(auth.as_ref());
        let renderer_runtime = conn
            .browser_context_by_id(pending.navigation.target_owner.browser_context_id())
            .map(|context| context.renderer_runtime());
        let request = if auth.is_some() && !pending.auth_retry_budget.try_restart() {
            None
        } else if handle_auth
            && buffered
            && (pending.intercept_response
                || navigation::navigation_response_handlers(
                    conn,
                    &pending,
                    &pending.navigation.requested_url,
                )
                .is_some())
        {
            // Keep the existing protocol limitation; do not expose libcurl's
            // intermediate Digest challenge as a final streaming response.
            Some(Err(UnsupportedNavigationAuthInterception(
                auth.as_ref().expect("buffered authentication").scheme,
            )
            .into()))
        } else {
            network::record_main_document_request_body(conn, &pending.navigation);
            let prepared = prepare_request_executor(conn, &mut pending, auth);
            Some(prepared.map(|mut prepared| {
                let intercept = conn
                    .target_fetch_subresource_interception_snapshot_for_owner(
                        &pending.navigation.protocol_scope(),
                    )
                    .is_some_and(|snapshot| {
                        snapshot.has_request_stage_candidate(
                            crate::automation::DevToolsNetworkResourceType::Document,
                        )
                    });
                prepared.set_manual_redirects(intercept);
                prepared
            }))
        };
        Self {
            pending,
            request,
            renderer_runtime,
            buffered,
            handle_auth,
            prior_journal,
        }
    }

    pub(crate) async fn prepare(
        mut self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> PreparedFetchNavigationResponse {
        let Some(request) = self.request.take() else {
            return PreparedFetchNavigationResponse::Result(Ok(
                NavigationLoadOutcome::network_failure(
                    moli_fetch::AuthRetryBudget::ERROR_TEXT.to_owned(),
                ),
            ));
        };
        let mut request = match request {
            Ok(request) => request,
            Err(error) => return PreparedFetchNavigationResponse::Result(Err(error)),
        };
        let response = loop {
            let service_worker_response = if let Some(runtime) = &self.renderer_runtime {
                match runtime
                    .fetch_service_worker_main_resource_for_navigation(
                        request.request(),
                        request.resource_loader(),
                    )
                    .await
                {
                    Ok(fetch) => {
                        self.pending.reserved_service_worker_client = fetch.reserved_client;
                        fetch.response
                    }
                    Err(error) => break Err(error),
                }
            } else {
                None
            };
            let redirect_source = service_worker_response
                .as_ref()
                .map_or(RedirectSource::Network, |response| {
                    response.redirect_source()
                });
            let response = if self.buffered && service_worker_response.is_none() {
                request
                    .fetch_buffered()
                    .await
                    .with_context(|| format!("failed to fetch page `{}`", request.request().url))
                    .map(FetchNavigationResponse::Captured)
            } else {
                let response = if let Some(response) = service_worker_response {
                    request
                        .resource_loader()
                        .note_service_worker_response_ready()
                        .and_then(|()| {
                            moli_core::runtime::streaming_raw_response_from_navigation_response(
                                response,
                            )
                        })
                        .map(NetworkFetchResult::without_request_observation)
                } else {
                    request.fetch_raw_stream().await
                };
                match response
                    .with_context(|| format!("failed to fetch page `{}`", request.request().url))
                {
                    Ok(response)
                        if moli_web_mime::response_headers_indicate_attachment_download(
                            &response.response().headers,
                        ) || (self.handle_auth
                            && matches!(response.response().status, 401 | 407)
                            && extract_auth_challenge(&response.response().headers).is_some()) =>
                    {
                        let (response, journal) = response.into_parts_with_observation_journal();
                        response
                            .into_materialized_raw_response()
                            .await
                            .map(|response| {
                                FetchNavigationResponse::Captured(
                                    NetworkFetchResult::with_observation_journal(response, journal),
                                )
                            })
                            .map_err(|error| error.context("failed to read page body from stream"))
                    }
                    response => response.map(FetchNavigationResponse::Streaming),
                }
            };
            let head = match &response {
                Ok(FetchNavigationResponse::Streaming(response)) => {
                    Some((response.response().head(), response.observation_journal()))
                }
                Ok(FetchNavigationResponse::Captured(response)) => {
                    Some((response.response().head(), response.observation_journal()))
                }
                Err(_) => None,
            };
            match head.map(|(head, journal)| {
                let has_extra_info = !head.from_cache
                    && journal.has_response_observation_for_redirect_hop(head.redirect_chain.len());
                request.follow_redirect(&head, redirect_source, has_extra_info)
            }) {
                Some(Ok(Some(_))) => {}
                Some(Err(error)) => break Err(error),
                _ => break response,
            }
            let journal = match response.expect("redirect has a response") {
                FetchNavigationResponse::Streaming(response) => {
                    response.into_parts_with_observation_journal().1
                }
                FetchNavigationResponse::Captured(response) => {
                    response.into_parts_with_observation_journal().1
                }
            };
            let mut completed_observations = self.prior_journal.take().unwrap_or_default();
            completed_observations.append(journal);
            let pending = self.pending;
            let redirected = driver.with_state(move |state| {
                state.prepare_fetch_navigation_redirect(pending, request, completed_observations)
            });
            match redirected {
                Ok(RedirectNavigation::Continue(next)) => {
                    let (pending, executor) = *next;
                    self.pending = pending;
                    request = executor;
                }
                Ok(RedirectNavigation::Paused(plan)) => {
                    return PreparedFetchNavigationResponse::Transferred(*plan);
                }
                Ok(RedirectNavigation::Superseded) => {
                    return PreparedFetchNavigationResponse::Superseded;
                }
                Err(error) => return PreparedFetchNavigationResponse::Result(Err(error)),
            }
        };
        let result = driver.with_state(move |state| {
            state.accept_fetch_navigation_response(
                self.pending,
                response,
                self.handle_auth,
                self.prior_journal,
            )
        });
        result.unwrap_or_else(|error| PreparedFetchNavigationResponse::Result(Err(error)))
    }
}

pub(crate) fn accept_navigation_response(
    conn: &mut CdpConnection,
    mut pending: PendingFetchNavigation,
    response: Result<FetchNavigationResponse>,
    handle_auth: bool,
    prior_journal: Option<NetworkObservationJournal>,
) -> PreparedFetchNavigationResponse {
    let token = pending
        .document_navigation_token
        .as_ref()
        .expect("request token")
        .clone();
    if !conn.accepts_pending_document_navigation(&pending.navigation.target_owner, &token) {
        return PreparedFetchNavigationResponse::Superseded;
    }
    let response = match response {
        Ok(response) => response,
        Err(error) => return PreparedFetchNavigationResponse::Result(Err(error)),
    };
    let mut output = CommandOutputBuffer::default();
    match response {
        FetchNavigationResponse::Captured(response) => {
            let response = navigation::append_prior_network_observations(response, prior_journal);
            let head = response.response();
            let auth_sessions = if handle_auth && matches!(head.status, 401 | 407) {
                conn.target_fetch_subresource_interception_snapshot_for_owner(
                    &pending.navigation.protocol_scope(),
                )
                .map(|snapshot| {
                    snapshot.matching_auth_required_pause_sessions(None, &head.final_url)
                })
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            if !auth_sessions.is_empty()
                && let Some(mut challenge) = extract_auth_challenge(&head.headers)
            {
                populate_auth_challenge_origin(
                    conn,
                    &pending.navigation.protocol_scope(),
                    &head.final_url,
                    &mut challenge,
                );
                let event = navigation::register_navigation_auth_required_event(
                    conn,
                    &pending,
                    challenge,
                    head.request_cookie_report.clone(),
                    response,
                    auth_sessions.into_iter(),
                );
                output.extend_background_events_after_messages([event]);
            } else if let Some(handlers) =
                navigation::navigation_response_handlers(conn, &pending, &head.final_url)
            {
                navigation::pause_buffered_raw_response_stage_navigation_into_buffer(
                    conn,
                    &mut output,
                    pending,
                    handlers,
                    response,
                );
            } else {
                let progress = network::fetch_navigation_network_progress(
                    conn,
                    &pending.navigation,
                    pending.request_cookie_report.as_ref(),
                    false,
                );
                let (response, journal) = response.into_parts_with_observation_journal();
                let (head, body) = response.into_body();
                return PreparedFetchNavigationResponse::Captured(
                    conn.prepare_captured_navigation_response(
                        Some(&token),
                        &pending.navigation,
                        head,
                        crate::conn::CapturedBody::from_bytes(
                            body.try_into_materialized_bytes()
                                .expect("captured request body"),
                        ),
                        journal,
                        progress,
                        None,
                    )
                    .map(|response| {
                        Box::new(response.with_service_worker_client(
                            pending.reserved_service_worker_client.take(),
                        ))
                    }),
                );
            }
        }
        FetchNavigationResponse::Streaming(response) => {
            let response = navigation::append_prior_network_observations(response, prior_journal);
            if let Some(handlers) = navigation::navigation_response_handlers(
                conn,
                &pending,
                &response.response().final_url,
            ) {
                navigation::pause_streaming_response_stage_navigation_into_buffer(
                    conn,
                    &mut output,
                    pending,
                    handlers,
                    response,
                );
            } else {
                let progress = network::fetch_navigation_network_progress(
                    conn,
                    &pending.navigation,
                    pending.request_cookie_report.as_ref(),
                    false,
                );
                return PreparedFetchNavigationResponse::prepare_streaming(
                    conn,
                    Some(&token),
                    &pending.navigation,
                    response,
                    progress,
                    None,
                    None,
                    pending.reserved_service_worker_client,
                );
            }
        }
    }
    PreparedFetchNavigationResponse::Transferred(output.into_plan())
}

pub(crate) enum RedirectNavigation {
    Continue(Box<(PendingFetchNavigation, NavigationInterception)>),
    Paused(Box<crate::domains::command_output::CommandOutputPlan>),
    Superseded,
}

fn prepare_request_executor(
    conn: &mut CdpConnection,
    pending: &mut PendingFetchNavigation,
    auth: Option<SubresourceAuthCredentials>,
) -> Result<NavigationInterception> {
    if let Some(mut interception) = pending.interception.take() {
        if let Some(auth) = auth {
            interception.request_mut().set_auth(Some(auth.into()));
        }
        return Ok(interception);
    }
    conn.prepare_navigation_request(
        pending
            .document_navigation_token
            .as_ref()
            .expect("request token"),
        &pending.navigation,
        auth,
    )
}

pub(super) enum PreparedFulfilledNavigation {
    Redirect(RedirectNavigation),
    Response(PreparedFetchNavigationResponse),
}

pub(super) fn prepare_fulfilled_navigation(
    conn: &mut CdpConnection,
    mut pending: PendingFetchNavigation,
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    body: Option<moli_core::page::RendererSyntheticResponseBody>,
) -> Result<PreparedFulfilledNavigation> {
    let mut head = CdpConnection::synthetic_navigation_head(
        &pending.navigation,
        status,
        headers,
        pending.request_cookie_report.clone(),
    );
    let destination = if matches!(head.final_url.scheme(), "http" | "https") {
        NavigationInterception::redirect_destination(&head, head.url_list().redirect_count())?
    } else {
        None
    };
    let Some(destination) = destination else {
        let body = crate::conn::CapturedBody::from_optional_renderer_synthetic_response_body(body);
        if let Some(mut handlers) =
            navigation::navigation_response_handlers(conn, &pending, &head.final_url)
        {
            handlers.retain(|handler| handler.session_id != pending.interception_session_id);
            if !handlers.is_empty() {
                pending.fetch_request_id = conn
                    .allocate_fetch_navigation_request_id_for_owner(
                        &pending.navigation.protocol_scope(),
                    )
                    .context("synthetic response lost its navigation target")?;
                let mut out = CommandOutputBuffer::default();
                navigation::pause_captured_navigation_response_into_buffer(
                    conn,
                    &mut out,
                    pending,
                    handlers,
                    NetworkFetchResult::without_request_observation((head, body)),
                    true,
                );
                return Ok(PreparedFulfilledNavigation::Response(
                    PreparedFetchNavigationResponse::Transferred(out.into_plan()),
                ));
            }
        }
        let response = conn
            .prepare_captured_navigation_response(
                pending.document_navigation_token.as_ref(),
                &pending.navigation,
                head,
                body,
                NetworkObservationJournal::default(),
                network::MainDocumentBodyProgressSource::default(),
                Some(moli_fetch::InterceptedResponseKind::Fulfill),
            )
            .map(|response| {
                Box::new(
                    response.with_service_worker_client(pending.reserved_service_worker_client),
                )
            });
        return Ok(PreparedFulfilledNavigation::Response(
            PreparedFetchNavigationResponse::Captured(response),
        ));
    };
    conn.prepare_navigation_response_head(
        pending.document_navigation_token.as_ref(),
        &pending.navigation,
        &mut head,
        Some(moli_fetch::InterceptedResponseKind::Fulfill),
    )?;
    let mut request = prepare_request_executor(conn, &mut pending, None)?;
    request.follow_external_redirect(head, destination)?;
    Ok(PreparedFulfilledNavigation::Redirect(
        prepare_navigation_redirect(conn, pending, request, NetworkObservationJournal::default()),
    ))
}

pub(crate) fn prepare_navigation_redirect(
    conn: &mut CdpConnection,
    mut pending: PendingFetchNavigation,
    executor: moli_core::network::NavigationInterception,
    completed_observations: NetworkObservationJournal,
) -> RedirectNavigation {
    if !pending
        .document_navigation_token
        .as_ref()
        .is_some_and(|token| {
            conn.accepts_pending_document_navigation(&pending.navigation.target_owner, token)
        })
    {
        return RedirectNavigation::Superseded;
    }
    let Some((id, _)) = conn.allocate_pending_subresource_fetch_request_ids_for_owner(
        &pending.navigation.protocol_scope(),
    ) else {
        return RedirectNavigation::Superseded;
    };
    let hop = executor.request();
    let (redirect, previous_redirects) = hop
        .redirect_chain()
        .split_last()
        .expect("followed redirect");
    // Publish the completed hop while this workflow still owns it. The next
    // request can be cancelled or fulfilled without an HTTP exchange.
    let mut events = Vec::new();
    network::emit_completed_fetch_navigation_hop_background_events(
        conn,
        &mut events,
        &pending.navigation,
        pending.request_cookie_report.as_ref(),
        previous_redirects,
        redirect,
        &completed_observations,
    );
    pending.navigation.update_request_snapshot(hop);
    pending.navigation.redirect_chain = hop.redirect_chain().to_vec();
    pending.url_overridden = false;
    pending.request_cookie_report = observe_navigation_request_cookies(&executor);
    pending.fetch_request_id = id;
    // The same selector and per-handler hop IDs serve root and child Documents.
    let paused = super::prepare_navigation_request_pause(conn, &mut pending);
    // Freeze this hop's method, headers and body before another redirect can
    // change them, even when no Fetch handler pauses this request.
    network::emit_fetch_navigation_redirect_request_background_events(
        conn,
        &mut events,
        &pending.navigation,
        redirect,
        pending.request_cookie_report.as_ref(),
    );
    pending.navigation.announced_redirects = pending.navigation.redirect_chain.len();
    let mut plan = CommandOutputPlan::default();
    plan.extend_background_events(events);
    if !paused {
        if let Some(sender) = conn.background_event_sender() {
            // Initial navigation output uses this same channel. Preserve its
            // FIFO before publishing subsequent redirect requests and pauses.
            for event in plan.into_background_events(None, None) {
                let _ = sender.send(event);
            }
        } else {
            conn.publish_renderer_fenced_protocol_output_after(
                plan.into_background_events(None, None),
                Vec::new(),
                Some(pending.navigation.frame_id.clone()),
            );
        }
        return RedirectNavigation::Continue(Box::new((pending, executor)));
    }
    pending.interception = Some(executor);
    let owner = pending.navigation.protocol_scope();
    let event = super::request_paused_background_event(
        pending.interception_session_id.as_deref(),
        &pending,
    );
    if conn
        .register_pending_fetch_navigation_request_for_owner(&owner, pending)
        .is_none()
    {
        return RedirectNavigation::Superseded;
    }
    plan.push_background_event(event);
    if let Some(sender) = conn.background_event_sender() {
        for event in plan.into_background_events(None, None) {
            let _ = sender.send(event);
        }
        plan = crate::domains::command_output::CommandOutputPlan::default();
    }
    RedirectNavigation::Paused(Box::new(plan))
}

pub(super) fn observe_navigation_request_cookies(
    executor: &NavigationInterception,
) -> Option<moli_cookie_jar::StoredCookieQueryReport> {
    let request = executor.request();
    moli_fetch::observe_cookie_access_report_for_request(
        &executor.resource_loader().request_client().cookie_store(),
        &request.url,
        request.network_cookie_context(),
    )
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "navigation cookie diagnostics unavailable");
        None
    })
}
