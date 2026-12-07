use crate::automation::DevToolsNetworkInterceptId;
use crate::conn::{
    BackgroundProtocolEvent, CdpConnection, ClaimedSubresourceContinueRequest, CommandOwnerScope,
    FetchAuthChallenge, FetchRequestStage, PendingSubresourceFetchAuthRequest,
    PendingSubresourceFetchAuthStage, PendingSubresourceFetchAuthStageChain,
    PendingSubresourceFetchOwnerKind, PendingSubresourceFetchRequest,
    PendingSubresourceFetchResponseRequest, PendingSubresourceFetchResponseStage,
    PendingSubresourceFetchResponseStageChain, TargetPageResidenceIdentity,
};
use crate::domains::fetch;
use anyhow::Result;
use moli_core::RendererDevToolsPageCommand;
use moli_core::page::{
    PendingSubresourceAuthInfo, PendingSubresourceContinueEvent, PendingSubresourceResponseInfo,
    SubresourceNetworkRequestHandle,
};

use super::contextual_projection::MainDocumentBodyCompleteProjection;
use crate::domains::network::{
    MainDocumentProgressGate, NetworkBacklogPreferredRequestId, NetworkBacklogProjectionContext,
    emit_pending_network_backlog_activity_background_events,
    network_backlog_prepared_outputs_for_owner,
};

#[derive(Debug)]
pub(crate) struct PreparedSubresourceContinueAction {
    owner: Option<TargetPageResidenceIdentity>,
    source_document: Option<moli_core::RendererDocumentLifecycleIdentity>,
    event: PendingSubresourceContinueEvent,
    request: Option<ClaimedSubresourceContinueRequest>,
}

impl PreparedSubresourceContinueAction {
    fn internal_id(event: &PendingSubresourceContinueEvent) -> u64 {
        match event {
            PendingSubresourceContinueEvent::Completed { internal_id } => *internal_id,
            PendingSubresourceContinueEvent::ResponsePaused(info) => info.internal_id,
            PendingSubresourceContinueEvent::AuthRequired(info) => info.internal_id,
        }
    }

    fn capture(
        conn: &mut CdpConnection,
        command_owner: &CommandOwnerScope,
        owner: Option<TargetPageResidenceIdentity>,
        source_document: Option<moli_core::RendererDocumentLifecycleIdentity>,
        event: PendingSubresourceContinueEvent,
        network_pause: Option<moli_core::network::ResourceInterceptionPause>,
        response_body: Option<moli_core::network::ResourceInterceptionBody>,
    ) -> Self {
        let internal_id = Self::internal_id(&event);
        let mut request = conn.claim_subresource_continue_request_for_owner(
            command_owner,
            owner.as_ref(),
            source_document,
            internal_id,
            matches!(&event, PendingSubresourceContinueEvent::Completed { .. }),
        );
        if network_pause.is_some() || response_body.is_some() {
            let pending = match request.as_mut() {
                Some(ClaimedSubresourceContinueRequest::InFlight(in_flight)) => {
                    Some(&mut in_flight.pending)
                }
                Some(ClaimedSubresourceContinueRequest::PendingCompletion(pending)) => {
                    Some(pending)
                }
                None => None,
            };
            if let Some(pending) = pending {
                if let Some(pause) = network_pause {
                    pending.bind_native_network_pause(pause);
                }
                if let Some(body) = response_body {
                    pending.bind_response_body(body);
                }
            }
        }
        Self {
            owner,
            source_document,
            event,
            request,
        }
    }

    #[cfg(test)]
    pub(in crate::domains) fn capture_for_test(
        conn: &mut CdpConnection,
        session_id: Option<&str>,
        event: PendingSubresourceContinueEvent,
    ) -> Option<Self> {
        let command_owner = CommandOwnerScope::capture(conn, session_id);
        let owner = conn.target_page_residence_identity_for_owner(&command_owner)?;
        Some(Self::capture(
            conn,
            &command_owner,
            Some(owner),
            None,
            event,
            None,
            None,
        ))
    }
}

pub(in crate::domains) fn prepare_subresource_continue_action_for_renderer_record(
    conn: &mut CdpConnection,
    command_owner: &CommandOwnerScope,
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    event: PendingSubresourceContinueEvent,
    network_pause: Option<moli_core::network::ResourceInterceptionPause>,
    response_body: Option<moli_core::network::ResourceInterceptionBody>,
) -> Option<PreparedSubresourceContinueAction> {
    let owner = if let Some(binding) =
        conn.target_root_document_output_identity_for_owner(command_owner, source_document)
    {
        Some(binding.attachment().page_owner().clone())
    } else {
        if !conn
            .runtime_session_owner_slot_for_owner(command_owner)
            .is_some_and(|slot| slot.accepts_resource_fetch_source(source_document))
        {
            return None;
        }
        None
    };
    Some(PreparedSubresourceContinueAction::capture(
        conn,
        command_owner,
        owner,
        Some(source_document),
        event,
        network_pause,
        response_body,
    ))
}

pub(crate) fn prepare_subresource_continue_action(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    command_owner: &CommandOwnerScope,
    action: PreparedSubresourceContinueAction,
) -> Option<PreparedSubresourceContinuation> {
    if action.source_document.is_some_and(|source| {
        !conn
            .runtime_session_owner_slot_for_owner(command_owner)
            .is_some_and(|slot| slot.accepts_resource_fetch_source(source))
    }) {
        return None;
    }
    if action.source_document.is_none()
        && action
            .owner
            .as_ref()
            .is_some_and(|owner| !conn.target_page_output_residence_is_current(owner))
    {
        return None;
    }
    let session_id = command_owner.session_id();
    let PreparedSubresourceContinueAction { event, request, .. } = action;
    let fetch_session_id = conn.target_fetch_event_session_id_for_owner(command_owner);
    let fetch_event_session_id = fetch_session_id.as_deref().or(session_id);

    match event {
        PendingSubresourceContinueEvent::Completed { .. } => {
            let pending = match request {
                Some(ClaimedSubresourceContinueRequest::InFlight(in_flight)) => {
                    Some(in_flight.pending)
                }
                Some(ClaimedSubresourceContinueRequest::PendingCompletion(pending)) => {
                    Some(pending)
                }
                None => None,
            };
            if let Some(pending) = pending {
                flush_post_subresource_fetch_request_activity_for_owner_background_events(
                    conn,
                    out,
                    command_owner,
                    &pending,
                );
            }
        }
        PendingSubresourceContinueEvent::ResponsePaused(response_info) => {
            let Some(ClaimedSubresourceContinueRequest::InFlight(in_flight)) = request else {
                return None;
            };
            let Some(mut request_id) = in_flight.request_id else {
                return PreparedSubresourceContinuation::prepare(
                    conn,
                    command_owner,
                    in_flight.pending,
                    SubresourceContinuationKind::Response(response_info.internal_id),
                );
            };
            let snapshot = conn
                .target_fetch_subresource_interception_snapshot_for_target(
                    &in_flight.pending.frame_id,
                )
                .or_else(|| {
                    conn.target_fetch_subresource_interception_snapshot_for_owner(command_owner)
                });
            let overrides = &in_flight.pending.response_stage_overrides;
            let response_stage_sessions = snapshot
                .as_ref()
                .map(|snapshot| {
                    fetch::response_stage_handlers(
                        snapshot,
                        overrides
                            .iter()
                            .map(|entry| (&entry.registration, Some(entry.request_id.as_str()))),
                        snapshot.matching_response_stage_pause_sessions(
                            session_id,
                            response_info.resource_type.into(),
                            &response_info.final_url,
                        ),
                    )
                })
                .unwrap_or_default();
            if response_stage_sessions.is_empty()
                && (!overrides.is_empty()
                    || in_flight
                        .response_stage_url_match_policy
                        .requires_final_url_match())
            {
                return PreparedSubresourceContinuation::prepare(
                    conn,
                    command_owner,
                    in_flight.pending,
                    SubresourceContinuationKind::Response(response_info.internal_id),
                );
            }
            let blocked_intercepts = if in_flight.response_stage_blocked_intercepts.is_empty() {
                conn.target_fetch_subresource_interception_snapshot_for_owner(command_owner)
                    .map(|snapshot| {
                        snapshot.matching_network_intercepts(
                            FetchRequestStage::Response,
                            response_info.resource_type.into(),
                            &response_info.final_url,
                        )
                    })
                    .unwrap_or_default()
            } else {
                in_flight.response_stage_blocked_intercepts.clone()
            };
            let blocked_intercepts = if blocked_intercepts.is_empty() {
                conn.target_fetch_matching_network_intercepts_for_target(
                    &in_flight.pending.frame_id,
                    FetchRequestStage::Response,
                    response_info.resource_type.into(),
                    &response_info.final_url,
                )
            } else {
                blocked_intercepts
            };
            let mut pending_response = pending_response_request(&in_flight.pending, &response_info);
            let mut response_event_session_id = fetch_event_session_id.map(str::to_owned);
            let mut response_event_blocked_intercepts = blocked_intercepts.clone();
            let mut response_stage_sessions = response_stage_sessions.into_iter();
            if let Some((first_pause_session, original_id)) = response_stage_sessions.next() {
                if let Some(original_id) = original_id {
                    request_id = original_id.to_owned();
                }
                pending_response.owner_session_id = routable_stage_owner_session_id(
                    conn,
                    session_id,
                    first_pause_session.session_id.as_deref(),
                );
                pending_response.owner_kind = first_pause_session.owner_kind;
                response_event_session_id = first_pause_session.session_id.clone();
                response_event_blocked_intercepts = stage_blocked_intercepts(
                    first_pause_session.owner_kind,
                    first_pause_session.blocked_intercepts,
                    &blocked_intercepts,
                );
                let mut remaining_sessions = Vec::new();
                for (session, original_id) in response_stage_sessions {
                    let next_request_id = match original_id {
                        Some(id) => id.to_owned(),
                        None => {
                            conn.allocate_pending_subresource_fetch_request_ids_for_owner(
                                command_owner,
                            )?
                            .0
                        }
                    };
                    remaining_sessions.push(PendingSubresourceFetchResponseStage {
                        session_id: session.session_id,
                        owner_kind: session.owner_kind,
                        request_id: next_request_id,
                        blocked_intercepts: stage_blocked_intercepts(
                            session.owner_kind,
                            session.blocked_intercepts,
                            &blocked_intercepts,
                        ),
                    });
                }
                if !remaining_sessions.is_empty() {
                    pending_response.response_stage_chain =
                        Some(Box::new(PendingSubresourceFetchResponseStageChain {
                            remaining_sessions,
                        }));
                }
            }
            pending_response.action_session_id = response_event_session_id.clone();
            let pending_owner_session_id = pending_response.owner_session_id.clone();
            let pending_owner_session_id = pending_owner_session_id.as_deref().or(session_id);
            let pending_owner = pending_owner_session_id
                .map(CommandOwnerScope::for_session)
                .unwrap_or_else(|| command_owner.clone());
            if !conn.register_pending_subresource_fetch_response_request_for_owner(
                &pending_owner,
                request_id.clone(),
                pending_response.clone(),
            ) {
                return None;
            }
            out.push(
                fetch::pending_subresource_response_stage_request_paused_event(
                    response_event_session_id.as_deref(),
                    &request_id,
                    &pending_response,
                    &response_event_blocked_intercepts,
                ),
            );
        }
        PendingSubresourceContinueEvent::AuthRequired(auth_info) => {
            let Some(ClaimedSubresourceContinueRequest::InFlight(in_flight)) = request else {
                return None;
            };
            let Some(request_id) = in_flight.request_id else {
                return PreparedSubresourceContinuation::prepare(
                    conn,
                    command_owner,
                    in_flight.pending,
                    SubresourceContinuationKind::FailAuth(auth_info.internal_id),
                );
            };
            let blocked_intercepts = conn
                .target_fetch_subresource_interception_snapshot_for_owner(command_owner)
                .map(|snapshot| snapshot.matching_auth_required_network_intercepts(&auth_info.url))
                .unwrap_or_default();
            let blocked_intercepts = if blocked_intercepts.is_empty() {
                conn.target_fetch_matching_auth_required_network_intercepts_for_target(
                    &in_flight.pending.frame_id,
                    &auth_info.url,
                )
            } else {
                blocked_intercepts
            };
            let mut pending_auth = pending_auth_request(&in_flight.pending, &auth_info);
            fetch::populate_auth_challenge_origin(
                conn,
                command_owner,
                &pending_auth.url,
                &mut pending_auth.challenge,
            );
            let mut auth_event_session_id = fetch_event_session_id.map(str::to_owned);
            let mut auth_event_blocked_intercepts = blocked_intercepts.clone();
            let auth_sessions = conn
                .target_fetch_subresource_interception_snapshot_for_target(
                    &in_flight.pending.frame_id,
                )
                .or_else(|| {
                    conn.target_fetch_subresource_interception_snapshot_for_owner(command_owner)
                })
                .map(|snapshot| {
                    snapshot.matching_auth_required_pause_sessions(session_id, &auth_info.url)
                })
                .unwrap_or_default();
            if let Some(first_pause_session) = auth_sessions.first().cloned() {
                pending_auth.owner_session_id = routable_stage_owner_session_id(
                    conn,
                    session_id,
                    first_pause_session.session_id.as_deref(),
                );
                pending_auth.owner_kind = first_pause_session.owner_kind;
                auth_event_session_id = first_pause_session.session_id.clone();
                auth_event_blocked_intercepts = stage_blocked_intercepts(
                    first_pause_session.owner_kind,
                    first_pause_session.blocked_intercepts,
                    &blocked_intercepts,
                );
                let mut remaining_sessions = Vec::new();
                for session in auth_sessions.into_iter().skip(1) {
                    let (next_request_id, _) = conn
                        .allocate_pending_subresource_fetch_request_ids_for_owner(command_owner)?;
                    remaining_sessions.push(PendingSubresourceFetchAuthStage {
                        session_id: session.session_id,
                        owner_kind: session.owner_kind,
                        request_id: next_request_id,
                        blocked_intercepts: stage_blocked_intercepts(
                            session.owner_kind,
                            session.blocked_intercepts,
                            &blocked_intercepts,
                        ),
                    });
                }
                if !remaining_sessions.is_empty() {
                    pending_auth.auth_stage_chain =
                        Some(Box::new(PendingSubresourceFetchAuthStageChain {
                            remaining_sessions,
                        }));
                }
            }
            pending_auth.action_session_id = auth_event_session_id.clone();
            let pending_owner_session_id = pending_auth.owner_session_id.clone();
            let pending_owner_session_id = pending_owner_session_id.as_deref().or(session_id);
            let pending_owner = pending_owner_session_id
                .map(CommandOwnerScope::for_session)
                .unwrap_or_else(|| command_owner.clone());
            if !conn.register_pending_subresource_fetch_auth_request_for_owner(
                &pending_owner,
                request_id.clone(),
                pending_auth.clone(),
            ) {
                return None;
            }
            out.push(fetch::pending_subresource_auth_required_event(
                auth_event_session_id.as_deref(),
                &request_id,
                &pending_auth,
                &auth_event_blocked_intercepts,
            ));
        }
    }
    None
}

fn routable_stage_owner_session_id(
    conn: &CdpConnection,
    current_owner_session_id: Option<&str>,
    stage_session_id: Option<&str>,
) -> Option<String> {
    if stage_session_id.is_some_and(|session_id| conn.session_route(Some(session_id)).is_some()) {
        return stage_session_id.map(str::to_owned);
    }
    current_owner_session_id.map(str::to_owned)
}

fn stage_blocked_intercepts(
    owner_kind: PendingSubresourceFetchOwnerKind,
    stage_blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
    fallback_blocked_intercepts: &[DevToolsNetworkInterceptId],
) -> Vec<DevToolsNetworkInterceptId> {
    if !stage_blocked_intercepts.is_empty() {
        return stage_blocked_intercepts;
    }
    match owner_kind {
        PendingSubresourceFetchOwnerKind::Fetch => Vec::new(),
        PendingSubresourceFetchOwnerKind::NetworkOrBidi => fallback_blocked_intercepts.to_vec(),
    }
}

fn pending_auth_request(
    pending: &PendingSubresourceFetchRequest,
    auth_info: &PendingSubresourceAuthInfo,
) -> PendingSubresourceFetchAuthRequest {
    PendingSubresourceFetchAuthRequest {
        residence: pending.residence.clone(),
        owner_session_id: pending.owner_session_id.clone(),
        action_session_id: pending.action_session_id.clone(),
        owner_kind: pending.owner_kind,
        internal_id: pending.internal_id,
        network_request_id: pending.network_request_id.clone(),
        network_request_handle: pending.network_request_handle,
        frame_id: pending.frame_id.clone(),
        document_url: pending.document_url.clone(),
        resource_type: pending.resource_type,
        websocket_socket_id: pending.websocket_socket_id,
        url: auth_info.url.clone(),
        method: auth_info.method.clone(),
        request_headers: auth_info.request_headers.clone(),
        request_body: auth_info.request_body.clone(),
        request_cookie_report: auth_info.request_cookie_report.clone(),
        challenge: FetchAuthChallenge {
            origin: String::new(),
            source: auth_info.challenge.source.clone(),
            scheme: auth_info.challenge.scheme.clone(),
            realm: auth_info.challenge.realm.clone(),
        },
        intercept_response: auth_info.intercept_response,
        response_stage_overrides: pending.response_stage_overrides.clone(),
        auth_stage_chain: None,
    }
}

fn pending_response_request(
    pending: &PendingSubresourceFetchRequest,
    response_info: &PendingSubresourceResponseInfo,
) -> PendingSubresourceFetchResponseRequest {
    PendingSubresourceFetchResponseRequest {
        residence: pending.residence.clone(),
        owner_session_id: pending.owner_session_id.clone(),
        action_session_id: pending.action_session_id.clone(),
        owner_kind: pending.owner_kind,
        internal_id: pending.internal_id,
        network_request_id: pending.network_request_id.clone(),
        network_request_handle: pending.network_request_handle,
        frame_id: pending.frame_id.clone(),
        document_url: pending.document_url.clone(),
        resource_type: pending.resource_type,
        websocket_socket_id: pending.websocket_socket_id,
        url: response_info.final_url.clone(),
        method: response_info.method.clone(),
        request_headers: response_info.request_headers.clone(),
        request_body: response_info.request_body.clone(),
        request_cookie_report: response_info.request_cookie_report.clone(),
        response_status: response_info.response_status,
        response_headers: response_info.response_headers.clone(),
        response_head_overridden: false,
        response_body_taken_as_stream: false,
        response_body: crate::conn::CapturedBody::from_subresource_response_body(
            &response_info.response_body,
        ),
        response_stage_chain: None,
    }
}

pub(crate) fn flush_post_subresource_fetch_request_activity_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    session_id: Option<&str>,
    pending: &PendingSubresourceFetchRequest,
) {
    let owner = CommandOwnerScope::capture(conn, session_id);
    flush_post_subresource_fetch_request_activity_for_owner_background_events(
        conn, out, &owner, pending,
    );
}

pub(crate) fn flush_post_subresource_fetch_request_activity_for_owner_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    pending: &PendingSubresourceFetchRequest,
) {
    if pending.page_owner().is_some_and(|page| {
        !conn.subresource_document_is_current_for_owner(owner, page, pending.source_document())
    }) {
        return;
    }
    record_subresource_network_request_handle(
        conn,
        owner,
        &pending.network_request_id,
        pending.network_request_handle,
    );
    project_network_backlog_for_owner(
        conn,
        out,
        owner,
        &pending.frame_id,
        Some(&pending.network_request_id),
    );
}

pub(crate) fn flush_post_subresource_response_activity_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    session_id: Option<&str>,
    pending: &PendingSubresourceFetchResponseRequest,
) {
    let owner = CommandOwnerScope::capture(conn, session_id);
    flush_post_subresource_response_activity_for_owner_background_events(
        conn, out, &owner, pending,
    );
}

pub(crate) fn flush_post_subresource_response_activity_for_owner_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    pending: &PendingSubresourceFetchResponseRequest,
) {
    if !conn.subresource_residence_is_current(&pending.residence) {
        return;
    }
    record_subresource_network_request_handle(
        conn,
        owner,
        &pending.network_request_id,
        pending.network_request_handle,
    );
    flush_post_subresource_network_activity_background_events(
        conn,
        out,
        owner,
        &pending.frame_id,
        &pending.network_request_id,
    );
}

pub(crate) fn flush_post_subresource_auth_activity_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    session_id: Option<&str>,
    pending: &PendingSubresourceFetchAuthRequest,
) {
    let owner = CommandOwnerScope::capture(conn, session_id);
    flush_post_subresource_auth_activity_for_owner_background_events(conn, out, &owner, pending);
}

pub(crate) fn flush_post_subresource_auth_activity_for_owner_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    pending: &PendingSubresourceFetchAuthRequest,
) {
    if !conn.subresource_residence_is_current(&pending.residence) {
        return;
    }
    record_subresource_network_request_handle(
        conn,
        owner,
        &pending.network_request_id,
        pending.network_request_handle,
    );
    flush_post_subresource_network_activity_background_events(
        conn,
        out,
        owner,
        &pending.frame_id,
        &pending.network_request_id,
    );
}

fn flush_post_subresource_network_activity_background_events(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    frame_id: &str,
    network_request_id: &str,
) {
    conn.ingest_runtime_session_owner_output_updates_for_owner(owner);
    project_network_backlog_for_owner(conn, out, owner, frame_id, Some(network_request_id));
}

fn project_network_backlog_for_owner(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    frame_id: &str,
    network_request_id: Option<&str>,
) {
    let preferred_request_id =
        network_request_id.map(NetworkBacklogPreferredRequestId::contextual_subresource);
    let mut prepared =
        network_backlog_prepared_outputs_for_owner(conn, owner, preferred_request_id);
    emit_pending_network_backlog_activity_background_events(
        conn,
        out,
        NetworkBacklogProjectionContext::for_owner(owner)
            .with_frame_id(Some(frame_id))
            .with_contextual_subresource_request_id(network_request_id)
            .with_prepared_outputs(Some(&mut prepared)),
    );
}

fn record_subresource_network_request_handle(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    request_id: &str,
    request_handle: Option<SubresourceNetworkRequestHandle>,
) {
    let Some(request_handle) = request_handle else {
        return;
    };
    if let Some(runtime_slot) = conn.runtime_session_owner_slot_mut_for_owner(owner) {
        runtime_slot.record_subresource_request_id_for_handle_if_absent(
            request_handle,
            request_id.to_owned(),
        );
    }
}

pub(super) fn flush_main_document_body_complete_activity_background_events(
    out: &mut Vec<BackgroundProtocolEvent>,
    progress_gate: &mut MainDocumentProgressGate,
) {
    MainDocumentBodyCompleteProjection::new(progress_gate).project_background_events(out);
}

#[derive(Clone, Copy)]
enum SubresourceContinuationKind {
    Response(u64),
    FailAuth(u64),
}

pub(crate) struct PreparedSubresourceContinuation {
    command: moli_core::RendererPageCommand,
    completion: SubresourceContinueCompletion,
}

pub(crate) struct SubresourceContinueCompletion {
    owner: CommandOwnerScope,
    binding: Option<crate::conn::TargetRootDocumentProtocolAttachmentIdentity>,
    request: PendingSubresourceFetchRequest,
}

impl PreparedSubresourceContinuation {
    fn prepare(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        request: PendingSubresourceFetchRequest,
        kind: SubresourceContinuationKind,
    ) -> Option<Self> {
        let binding = if matches!(
            request.residence,
            crate::conn::PendingSubresourceFetchResidence::Worker { .. }
        ) {
            None
        } else {
            let document = request
                .source_document()
                .or_else(|| conn.target_root_document_lifecycle_identity_for_owner(owner))?;
            Some(conn.target_root_document_output_identity_for_owner(owner, document)?)
        };
        let native = match kind {
            SubresourceContinuationKind::Response(internal_id) => {
                moli_core::RendererPageCommand::DevTools(
                    RendererDevToolsPageCommand::ContinuePendingSubresourceResponse {
                        internal_id,
                        response_code: None,
                        response_headers: None,
                    },
                )
            }
            SubresourceContinuationKind::FailAuth(internal_id) => {
                moli_core::RendererPageCommand::DevTools(
                    RendererDevToolsPageCommand::FailPendingSubresourceAuth {
                        internal_id,
                        error_text: "Fetch auth challenge has no DevTools request".to_owned(),
                    },
                )
            }
        };
        Some(Self {
            command: native,
            completion: SubresourceContinueCompletion {
                owner: owner.clone(),
                binding,
                request,
            },
        })
    }

    pub(crate) fn start(
        self,
        conn: &CdpConnection,
    ) -> (
        SubresourceContinueCompletion,
        Result<moli_core::page::PendingResourceCommand>,
    ) {
        let pending = conn.start_subresource_command(
            &self.completion.owner,
            &self.completion.request.residence,
            self.command,
        );
        (self.completion, pending)
    }

    pub(crate) fn publish(
        self,
        conn: &mut CdpConnection,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        let access = conn.protocol_state_access();
        let workflow = crate::conn::PreparedCommandWorkflow::new(move |context| async move {
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(access);
            match self.run(&mut driver, source).await {
                Ok(()) => {
                    context.complete(crate::domains::command_output::CommandOutputPlan::default())
                }
                Err(error) => context.fail(
                    crate::domains::command_output::CommandOutputPlan::error(-32000, error),
                ),
            }
        });
        crate::conn::PendingProtocolSchedulerWork::publish_workflow(conn, workflow, None);
    }

    async fn run(
        self,
        driver: &mut crate::conn::ProtocolWorkflowDriver,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> Result<()> {
        let (completion, pending) =
            driver.with_state(move |state| state.start_subresource_continuation(self))?;
        let completed = match pending {
            Ok(pending) => pending.wait().await,
            Err(error) => Err(error),
        };
        driver.with_state(move |state| {
            state.publish_subresource_continuation_result(completion, completed, source);
        })
    }
}

impl SubresourceContinueCompletion {
    pub(crate) fn finish(
        self,
        conn: &mut CdpConnection,
        completed: Result<moli_core::page::CompletedResourceCommand>,
    ) -> Vec<BackgroundProtocolEvent> {
        let mut events = Vec::new();
        if !conn.subresource_residence_is_current(&self.request.residence)
            || self.binding.as_ref().is_some_and(|binding| {
                !conn.target_root_document_output_identity_is_current(binding)
            })
        {
            return events;
        }
        let result = completed.and_then(moli_core::page::CompletedResourceCommand::into_unit_reply);
        if let Err(error) = result {
            tracing::debug!(%error, "automatic subresource response failed");
        }
        flush_post_subresource_fetch_request_activity_for_owner_background_events(
            conn,
            &mut events,
            &self.owner,
            &self.request,
        );
        events
    }
}

pub(in crate::domains) fn prepare_worker_subresource_continue_action(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    event: PendingSubresourceContinueEvent,
    pause: Option<moli_core::network::ResourceInterceptionPause>,
) -> PreparedSubresourceContinueAction {
    PreparedSubresourceContinueAction::capture(conn, owner, None, None, event, pause, None)
}
