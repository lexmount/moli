use anyhow::Result;

use crate::automation::DevToolsNetworkResourceType;
use crate::conn::{
    BackgroundProtocolEvent, CapturedBody, CdpConnection, CommandOwnerScope, DocumentBodySource,
    FetchAuthChallenge, NavigationDispatchState, NavigationResponseStageOverride,
    PausedDocumentTransfer, PendingFetchNavigation, PendingSubresourceFetchAuthStage,
    PendingSubresourceFetchAuthStageChain, PendingSubresourceFetchOwnerKind,
    TargetFetchAuthRequiredSession, TargetFetchResponseStageSession, decode_data_url_response,
};
use crate::domains::{command_output::CommandOutputBuffer, network};
use moli_cookie_jar::StoredCookieQueryReport;
use moli_core::page::{SubresourceAuthCredentials, SubresourceAuthScheme};
use moli_fetch::{
    NetworkFetchResult, NetworkObservationJournal, RawResponse, ResponseHead, StreamingRawResponse,
};
use url::Url;

use super::helpers::{
    navigation_response_stage_request_paused_event, pending_fetch_auth_navigation_required_event,
};

pub(super) fn navigation_response_handlers(
    conn: &CdpConnection,
    pending: &PendingFetchNavigation,
    final_url: &Url,
) -> Option<Vec<TargetFetchResponseStageSession>> {
    if !pending.intercept_response && pending.response_stage_overrides.is_empty() {
        return None;
    }
    let owner = &pending.navigation.protocol_scope();
    let configured = if pending.intercept_response {
        conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?
            .matching_response_stage_pause_sessions(
                None,
                DevToolsNetworkResourceType::Document,
                final_url,
            )
    } else {
        Vec::new()
    };
    let requested = pending
        .response_stage_overrides
        .iter()
        .filter_map(|stage| registered_response_handler(conn, owner, stage));
    let mut handlers: Vec<TargetFetchResponseStageSession> = Vec::new();
    for handler in requested.chain(configured) {
        if let Some(current) = handlers.iter_mut().find(|current| {
            current.session_id == handler.session_id && current.owner_kind == handler.owner_kind
        }) {
            for intercept in handler.blocked_intercepts {
                if !current.blocked_intercepts.contains(&intercept) {
                    current.blocked_intercepts.push(intercept);
                }
            }
        } else {
            handlers.push(handler);
        }
    }
    (!handlers.is_empty()).then_some(handlers)
}

fn registered_response_handler(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    stage: &NavigationResponseStageOverride,
) -> Option<TargetFetchResponseStageSession> {
    match stage {
        NavigationResponseStageOverride::Fetch {
            session_id,
            lifetime,
        } if lifetime.is_active() => Some(TargetFetchResponseStageSession {
            session_id: session_id.clone(),
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            blocked_intercepts: Vec::new(),
        }),
        NavigationResponseStageOverride::NetworkOrBidi {
            session_id,
            intercepts,
        } => {
            let snapshot = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?;
            let blocked_intercepts: Vec<_> = intercepts
                .iter()
                .filter(|id| snapshot.network_intercept_is_registered(id, session_id.as_deref()))
                .cloned()
                .collect();
            if blocked_intercepts.is_empty() {
                None
            } else {
                Some(TargetFetchResponseStageSession {
                    session_id: session_id.clone(),
                    owner_kind: PendingSubresourceFetchOwnerKind::NetworkOrBidi,
                    blocked_intercepts,
                })
            }
        }
        _ => None,
    }
}

pub(super) fn next_navigation_response_handler(
    conn: &mut CdpConnection,
    transfer: &mut PausedDocumentTransfer,
) -> Option<TargetFetchResponseStageSession> {
    while let Some(stage) = transfer.next_response_handler() {
        let owner = &transfer.navigation().protocol_scope();
        if let Some(handler) = registered_response_handler(conn, owner, &stage) {
            let request_id = conn.allocate_fetch_navigation_request_id_for_owner(owner)?;
            transfer.set_response_handler(request_id, &handler);
            return Some(handler);
        }
    }
    None
}

pub(super) fn register_navigation_response_pause(
    conn: &mut CdpConnection,
    transfer: PausedDocumentTransfer,
    handler: TargetFetchResponseStageSession,
) -> Option<BackgroundProtocolEvent> {
    let head = transfer.response_head_for_pause();
    let request_id = transfer.fetch_request_id().to_owned();
    let navigation = transfer.navigation();
    let owner = navigation.protocol_scope();
    let event = navigation_response_stage_request_paused_event(
        handler,
        &request_id,
        navigation,
        &head.final_url,
        head.request_cookie_report.as_ref(),
        head.status,
        &head.headers,
    );
    conn.register_pending_fetch_response_transfer_for_owner(&owner, request_id, transfer)
        .then_some(event)
}

fn pause_with_response_handlers(
    conn: &mut CdpConnection,
    out: &mut CommandOutputBuffer,
    pending: PendingFetchNavigation,
    handlers: Vec<TargetFetchResponseStageSession>,
    body: DocumentBodySource,
    fulfilled: bool,
) {
    let mut handlers = handlers.into_iter();
    let handler = handlers.next().expect("a response has a matching handler");
    let remaining = handlers
        .filter_map(|handler| match handler.owner_kind {
            PendingSubresourceFetchOwnerKind::Fetch => {
                let lifetime = conn.fetch_command_wait_lifetime_for_target_session(
                    &pending.navigation.protocol_scope(),
                    handler.session_id.as_deref(),
                )?;
                Some(NavigationResponseStageOverride::Fetch {
                    session_id: handler.session_id,
                    lifetime,
                })
            }
            PendingSubresourceFetchOwnerKind::NetworkOrBidi => {
                Some(NavigationResponseStageOverride::NetworkOrBidi {
                    session_id: handler.session_id,
                    intercepts: handler.blocked_intercepts,
                })
            }
        })
        .collect();
    let transfer = PausedDocumentTransfer::pending(
        pending.fetch_request_id,
        pending.document_navigation_token,
        pending.navigation,
        handler.session_id.clone(),
        handler.owner_kind,
        body,
    )
    .with_response_handlers(remaining, fulfilled)
    .with_service_worker_client(pending.reserved_service_worker_client);
    out.extend_background_events_after_messages(register_navigation_response_pause(
        conn, transfer, handler,
    ));
}

pub(super) fn navigation_response_stage_auth_can_stream(
    auth: Option<&SubresourceAuthCredentials>,
) -> bool {
    match auth {
        None => true,
        Some(auth) => matches!(auth.scheme, SubresourceAuthScheme::Basic),
    }
}

pub(super) fn pause_streaming_response_stage_navigation_into_buffer(
    conn: &mut CdpConnection,
    out: &mut CommandOutputBuffer,
    mut pending: PendingFetchNavigation,
    handlers: Vec<TargetFetchResponseStageSession>,
    response: NetworkFetchResult<StreamingRawResponse>,
) {
    let response_head = response.response().head();
    let body_progress_source = prepare_response_stage_navigation_progress(
        conn,
        out,
        &mut pending,
        &response_head,
        response.observation_journal(),
    );
    // Keep only the response until the client accepts it. Preparing a renderer
    // here would wait on the old document's debugger pause before we could even
    // publish Fetch.requestPaused. Continue/fulfill owns document replacement.
    let (response, network_observation_journal) = response.into_parts_with_observation_journal();
    let body = DocumentBodySource::StreamingRaw {
        requested_url: pending.navigation.requested_url.clone(),
        request_method: pending.navigation.request_method.clone(),
        request_headers: pending.navigation.request_headers.clone(),
        response,
        network_observation_journal,
        body_progress_source,
    };
    pause_with_response_handlers(conn, out, pending, handlers, body, false);
}

pub(super) fn pause_data_url_response_stage_navigation_into_buffer(
    conn: &mut CdpConnection,
    out: &mut CommandOutputBuffer,
    pending: PendingFetchNavigation,
    handlers: Vec<TargetFetchResponseStageSession>,
) {
    let (content_type, body) =
        match decode_data_url_response(pending.navigation.requested_url.as_str())
            .and_then(Result::ok)
        {
            Some(decoded) => (decoded.content_type, decoded.body),
            None => ("text/plain;charset=US-ASCII".to_owned(), Vec::new()),
        };
    let response = RawResponse::from_head_and_body(
        ResponseHead {
            status_text: None,
            final_url: pending.navigation.requested_url.clone(),
            status: 200,
            headers: vec![(
                "Content-Type".to_owned(),
                moli_fetch::header_value_from_byte_string(&content_type)
                    .expect("serialized MIME types contain ByteStrings"),
            )],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            negotiated_http_version: None,
        },
        body,
    );
    pause_buffered_raw_response_stage_navigation_into_buffer(
        conn,
        out,
        pending,
        handlers,
        NetworkFetchResult::without_request_observation(response),
    );
}

pub(super) fn pause_buffered_raw_response_stage_navigation_into_buffer(
    conn: &mut CdpConnection,
    out: &mut CommandOutputBuffer,
    pending: PendingFetchNavigation,
    handlers: Vec<TargetFetchResponseStageSession>,
    response: NetworkFetchResult<RawResponse>,
) {
    let response = response.map_response(|response| {
        let (head, body) = response.into_body();
        let body = body
            .try_into_materialized_bytes()
            .expect("RawResponse body must remain materialized at the response pause boundary");
        (head, CapturedBody::from_bytes(body))
    });
    pause_captured_navigation_response_into_buffer(conn, out, pending, handlers, response, false);
}

pub(super) fn pause_captured_navigation_response_into_buffer(
    conn: &mut CdpConnection,
    out: &mut CommandOutputBuffer,
    mut pending: PendingFetchNavigation,
    handlers: Vec<TargetFetchResponseStageSession>,
    response: NetworkFetchResult<(ResponseHead, CapturedBody)>,
    fulfilled: bool,
) {
    let ((head, body), network_observation_journal) =
        response.into_parts_with_observation_journal();
    let body_progress_source = prepare_response_stage_navigation_progress(
        conn,
        out,
        &mut pending,
        &head,
        &network_observation_journal,
    );
    let body = DocumentBodySource::CapturedRaw {
        requested_url: pending.navigation.requested_url.clone(),
        request_method: pending.navigation.request_method.clone(),
        request_headers: pending.navigation.request_headers.clone(),
        head,
        body,
        network_observation_journal,
        body_progress_source,
    };
    pause_with_response_handlers(conn, out, pending, handlers, body, fulfilled);
}

fn prepare_response_stage_navigation_progress(
    conn: &CdpConnection,
    out: &mut CommandOutputBuffer,
    pending: &mut PendingFetchNavigation,
    head: &ResponseHead,
    journal: &NetworkObservationJournal,
) -> network::MainDocumentBodyProgressSource {
    // Capture the starting request before advancing navigation to the final
    // response. Both streaming and captured bodies publish each redirect here.
    let progress = network::fetch_navigation_network_progress(
        conn,
        &pending.navigation,
        pending.request_cookie_report.as_ref(),
        true,
    );
    update_navigation_request_for_response(
        &mut pending.navigation,
        &head.final_url,
        &head.redirect_chain,
    );
    let mut events = Vec::new();
    progress.emit_response_extra_info_before_pause(
        &mut events,
        head.request_cookie_report.as_ref(),
        &head.redirect_chain,
        head.status,
        &head.headers,
        &head.cookie_set_reports,
        journal,
        journal.has_response_observation_for_redirect_hop(head.redirect_chain.len()),
    );
    out.extend_background_events_after_messages(events);
    progress
}

pub(super) fn append_prior_network_observations<R>(
    response: NetworkFetchResult<R>,
    prior: Option<NetworkObservationJournal>,
) -> NetworkFetchResult<R> {
    let Some(mut prior) = prior else {
        return response;
    };
    let (response, current) = response.into_parts_with_observation_journal();
    prior.append(current);
    NetworkFetchResult::with_observation_journal(response, prior)
}

fn update_navigation_request_for_response(
    navigation: &mut NavigationDispatchState,
    final_url: &Url,
    redirects: &[moli_fetch::RedirectInfo],
) {
    // Request-stage interception already applied its redirect hops. Only
    // reconstruct hops followed internally by the transport for this response.
    if redirects.len() > navigation.redirect_chain.len() {
        let mut request = moli_fetch::Request::get_with_url(navigation.requested_url.clone())
            .with_redirect_headers(navigation.redirect_headers.take());
        request.method = navigation.request_method.clone();
        request.body = navigation.clone_request_body_bytes();
        request.request_headers = navigation.request_headers.clone();
        for redirect in &redirects[navigation.redirect_chain.len()..] {
            request.apply_redirect_status(redirect.status);
        }
        navigation.request_method = request.method;
        navigation.request_headers = request.request_headers;
        navigation.request_body_bytes = request.body;
        if navigation.request_body_bytes.is_none() {
            navigation.request_body = None;
        }
    }
    navigation.requested_url = final_url.clone();
    navigation.redirect_chain = redirects.to_vec();
}

pub(super) fn register_navigation_auth_required_event(
    conn: &mut CdpConnection,
    pending: &PendingFetchNavigation,
    challenge: FetchAuthChallenge,
    request_cookie_report: Option<StoredCookieQueryReport>,
    response: NetworkFetchResult<RawResponse>,
    mut auth_sessions: impl Iterator<Item = TargetFetchAuthRequiredSession>,
) -> crate::conn::BackgroundProtocolEvent {
    let handler = auth_sessions.next().expect("a live auth handler");
    let mut navigation = pending.navigation.clone();
    let head = response.response();
    update_navigation_request_for_response(&mut navigation, &head.final_url, &head.redirect_chain);
    let mut remaining_sessions = Vec::new();
    for session in auth_sessions {
        let Some(request_id) = conn
            .allocate_fetch_navigation_request_id_for_owner(&pending.navigation.protocol_scope())
        else {
            break;
        };
        remaining_sessions.push(PendingSubresourceFetchAuthStage {
            session_id: session.session_id,
            owner_kind: session.owner_kind,
            request_id,
            blocked_intercepts: session.blocked_intercepts,
        });
    }
    let pending_auth = crate::conn::PendingFetchAuthNavigation {
        auth_retry_budget: pending.auth_retry_budget.clone(),
        owner_session_id: handler.session_id.clone(),
        action_session_id: handler.session_id.clone(),
        interception_session_id: pending.interception_session_id.clone(),
        owner_kind: handler.owner_kind,
        fetch_request_id: pending.fetch_request_id.clone(),
        response_stage_request_id: pending.fetch_request_id.clone(),
        document_navigation_token: pending.document_navigation_token.clone(),
        navigation,
        request_cookie_report,
        auth_response: std::sync::Arc::new(response),
        challenge,
        intercept_response: pending.intercept_response,
        response_stage_overrides: pending.response_stage_overrides.clone(),
        auth_stage_chain: (!remaining_sessions.is_empty())
            .then(|| Box::new(PendingSubresourceFetchAuthStageChain { remaining_sessions })),
    };
    let event = pending_fetch_auth_navigation_required_event(
        handler.session_id.as_deref(),
        &pending_auth,
        &handler.blocked_intercepts,
    );
    conn.register_pending_fetch_auth_navigation_for_owner(
        &pending.navigation.protocol_scope(),
        pending.fetch_request_id.clone(),
        pending_auth,
    );
    event
}

#[cfg(test)]
mod tests {
    use moli_web_mime::response_headers_indicate_attachment_download;

    #[test]
    fn response_stage_navigation_download_detection_uses_web_mime_attachment_helper() {
        assert!(response_headers_indicate_attachment_download(&[(
            "Content-Disposition".to_owned(),
            b"attachment; filename=report.html".to_vec(),
        )]));

        assert!(!response_headers_indicate_attachment_download(&[(
            "Content-Disposition".to_owned(),
            b"inline; filename=attachment.html".to_vec(),
        )]));
    }
}
