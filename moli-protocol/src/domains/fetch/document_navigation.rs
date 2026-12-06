use crate::conn::{
    BackgroundProtocolEvent, CapturedBody, CdpConnection, DocumentNavigationToken,
    NavigationDispatchState, NavigationLoadOutcome, PausedDocumentTransfer, PendingFetchNavigation,
    ProtocolWorkflowDriver,
};
use crate::domains::{
    command_output::{CommandOutputBuffer, CommandOutputPlan},
    network, page,
};
use moli_core::page::RendererSyntheticResponseBody;

use super::document_request::{PreparedFulfilledNavigation, RedirectNavigation};
use super::{FetchCommandTaskStep, PreparedFetchNavigationResponse};

pub(crate) enum DocumentNavigationResponse {
    Prepared(PreparedFetchNavigationResponse),
    Request(Box<super::document_request::PreparedInterceptedNavigationRequest>),
    Load(Option<Box<crate::conn::BackgroundNavigationLoadJob>>),
}

impl DocumentNavigationResponse {
    pub(crate) async fn prepare(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> PreparedFetchNavigationResponse {
        match self {
            DocumentNavigationResponse::Prepared(response) => response,
            DocumentNavigationResponse::Request(request) => request.prepare(driver).await,
            DocumentNavigationResponse::Load(job) => {
                let response = match job {
                    Some(job) => job.run(None).await.0,
                    None => Err(moli_fetch::FetchCancelled.into()),
                };
                PreparedFetchNavigationResponse::Result(response)
            }
        }
    }
}

pub(super) fn accept_navigation_action(events: CommandOutputPlan) -> FetchCommandTaskStep {
    let mut plan = CommandOutputPlan::success();
    plan.extend(events);
    FetchCommandTaskStep::Complete(plan)
}

fn untracked_navigation_output(
    state: &NavigationDispatchState,
    events: Vec<BackgroundProtocolEvent>,
) -> CommandOutputPlan {
    let mut output = CommandOutputBuffer::default();
    output.extend_background_events_after_messages(events);
    page::push_superseded_navigation_result(&mut output, state);
    output
        .into_plan()
        .into_background_event_plan(state.reply_command_id(), state.reply_session_id())
}

pub(super) fn finish_untracked_navigation(
    state: &NavigationDispatchState,
    events: Vec<BackgroundProtocolEvent>,
) -> FetchCommandTaskStep {
    accept_navigation_action(untracked_navigation_output(state, events))
}

fn resume_response(
    conn: &mut CdpConnection,
    token: Option<DocumentNavigationToken>,
    state: NavigationDispatchState,
    response: PreparedFetchNavigationResponse,
    events: Vec<BackgroundProtocolEvent>,
) -> CommandOutputPlan {
    if let PreparedFetchNavigationResponse::Transferred(plan) = response {
        return plan.into_background_event_plan(state.reply_command_id(), state.reply_session_id());
    }
    let Some(token) = token else {
        return untracked_navigation_output(&state, events);
    };
    conn.resume_fetch_navigation_response_in_background(token, state, response, events);
    CommandOutputPlan::default()
}

pub(super) fn fail_navigation(
    conn: &mut CdpConnection,
    token: Option<DocumentNavigationToken>,
    state: NavigationDispatchState,
    error: anyhow::Error,
) -> FetchCommandTaskStep {
    accept_navigation_action(resume_response(
        conn,
        token,
        state,
        PreparedFetchNavigationResponse::Result(Err(error)),
        Vec::new(),
    ))
}

pub(crate) fn prepare_document_navigation_request(
    conn: &mut CdpConnection,
    mut pending: crate::conn::PendingFetchNavigation,
    auth: Option<moli_core::page::SubresourceAuthCredentials>,
    prior_journal: Option<moli_fetch::NetworkObservationJournal>,
    transferred: super::navigation::NavigationResponseTransfer,
) -> DocumentNavigationResponse {
    let scheme = pending.navigation.requested_url.scheme();
    let handle_auth = scheme != "data"
        && conn.target_fetch_matches_auth_required_for_owner(
            pending.navigation.owner(),
            &pending.navigation.requested_url,
        );
    if handle_auth
        || matches!(scheme, "http" | "https")
        || (scheme != "data"
            && (pending.intercept_response || pending.response_stage_override.is_some()))
    {
        return DocumentNavigationResponse::Request(Box::new(
            super::document_request::PreparedInterceptedNavigationRequest::new(
                conn,
                pending,
                auth,
                prior_journal,
                transferred,
            ),
        ));
    }
    if auth.is_some() && !pending.auth_retry_budget.try_restart() {
        return DocumentNavigationResponse::Prepared(PreparedFetchNavigationResponse::Result(Ok(
            NavigationLoadOutcome::network_failure(
                moli_fetch::AuthRetryBudget::ERROR_TEXT.to_owned(),
            ),
        )));
    }
    network::record_main_document_request_body(conn, &pending.navigation);
    if let Some(handler) = super::navigation::navigation_response_handler(
        conn,
        &pending,
        &pending.navigation.requested_url,
    ) {
        let mut output = CommandOutputBuffer::default();
        super::navigation::pause_data_url_response_stage_navigation_into_buffer(
            conn,
            &mut output,
            pending,
            handler,
        );
        transferred.mark_transferred();
        return DocumentNavigationResponse::Prepared(PreparedFetchNavigationResponse::Transferred(
            output.into_plan(),
        ));
    }
    DocumentNavigationResponse::Load(
        conn.navigation_load_job_for_navigation(
            pending
                .document_navigation_token
                .as_ref()
                .expect("a prepared request has a navigation token"),
            &pending.navigation,
            network::MainDocumentBodyProgressSource::default(),
            None,
        )
        .map(Box::new),
    )
}

pub(super) fn fulfill_navigation_request(
    conn: &mut CdpConnection,
    pending: PendingFetchNavigation,
    response_code: u16,
    response_headers: Vec<(String, Vec<u8>)>,
    decoded_body: Option<RendererSyntheticResponseBody>,
) -> FetchCommandTaskStep {
    let Some(token) = pending.document_navigation_token.clone() else {
        return finish_untracked_navigation(&pending.navigation, Vec::new());
    };
    let state = pending.navigation.clone();
    let response = match super::document_request::prepare_fulfilled_navigation(
        conn,
        pending,
        response_code,
        response_headers,
        decoded_body,
    ) {
        Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Continue(next))) => {
            let (mut pending, executor) = *next;
            pending.interception = Some(executor);
            conn.resume_fetch_navigation_in_background(pending, None, None);
            return accept_navigation_action(CommandOutputPlan::default());
        }
        Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Paused(plan))) => {
            return accept_navigation_action(
                plan.into_background_event_plan(state.reply_command_id(), state.reply_session_id()),
            );
        }
        Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Superseded)) => {
            return finish_untracked_navigation(&state, Vec::new());
        }
        Ok(PreparedFulfilledNavigation::Response(response)) => Ok(response),
        Err(error) => Err(error),
    };
    accept_navigation_action(resume_response(
        conn,
        Some(token),
        state,
        PreparedFetchNavigationResponse::Captured(response),
        Vec::new(),
    ))
}

pub(super) fn fulfill_navigation_response(
    conn: &mut CdpConnection,
    transfer: PausedDocumentTransfer,
    response_code: u16,
    response_headers: Vec<(String, Vec<u8>)>,
    decoded_body: Option<RendererSyntheticResponseBody>,
) -> FetchCommandTaskStep {
    let Some(token) = transfer.navigation_token().cloned() else {
        return finish_untracked_navigation(transfer.navigation(), Vec::new());
    };
    let state = transfer.navigation().clone();
    let response = transfer
        .prepare_synthetic_response(
            conn,
            response_code,
            response_headers,
            CapturedBody::from_optional_renderer_synthetic_response_body(decoded_body),
        )
        .map(Box::new);
    accept_navigation_action(resume_response(
        conn,
        Some(token),
        state,
        PreparedFetchNavigationResponse::Captured(response),
        Vec::new(),
    ))
}

#[allow(clippy::result_large_err)]
pub(super) fn continue_navigation_response(
    conn: &mut CdpConnection,
    transfer: PausedDocumentTransfer,
    response_code: Option<u16>,
    response_headers: Vec<(String, Vec<u8>)>,
) -> Result<CommandOutputPlan, PausedDocumentTransfer> {
    let token = transfer.navigation_token().cloned();
    let state = transfer.navigation().clone();
    let response = transfer.prepare_response(conn, response_code, response_headers)?;
    Ok(resume_response(conn, token, state, response, Vec::new()))
}

fn prepare_auth_challenge_response(
    conn: &mut CdpConnection,
    pending: crate::conn::PendingFetchAuthNavigation,
) -> (
    PreparedFetchNavigationResponse,
    Vec<crate::conn::BackgroundProtocolEvent>,
) {
    let (pending, response) = super::auth::canceled_auth_response(pending);
    if response
        .observation_journal()
        .terminal_response_is_failed_proxy_connect()
    {
        let head = response.response();
        let progress = network::fetch_navigation_network_progress(
            conn,
            &pending.navigation,
            pending.request_cookie_report.as_ref(),
            true,
        );
        let mut events = Vec::new();
        progress.emit_response_without_extra_info_into_background_events(
            &mut events,
            &head.final_url,
            head.status,
            &head.headers,
            false,
        );
        return (
            PreparedFetchNavigationResponse::Result(Ok(NavigationLoadOutcome::network_failure(
                "net::ERR_HTTP_RESPONSE_CODE_FAILURE".to_owned(),
            ))),
            events,
        );
    }
    if let Some(handler) = super::navigation::navigation_response_handler(
        conn,
        &pending,
        &response.response().final_url,
    ) {
        let mut output = CommandOutputBuffer::default();
        super::navigation::pause_buffered_raw_response_stage_navigation_into_buffer(
            conn,
            &mut output,
            pending,
            handler,
            response,
        );
        return (
            PreparedFetchNavigationResponse::Transferred(output.into_plan()),
            Vec::new(),
        );
    }

    let Some(token) = pending.document_navigation_token.as_ref() else {
        return (PreparedFetchNavigationResponse::Superseded, Vec::new());
    };
    // Default authentication without credentials uses the received challenge response.
    let (response, journal) = response.into_parts_with_observation_journal();
    let (head, body) = response.into_body();
    let body = body
        .try_into_materialized_bytes()
        .expect("an auth challenge owns its captured body");
    let response = conn.prepare_captured_navigation_response(
        Some(token),
        &pending.navigation,
        head,
        crate::conn::CapturedBody::from_bytes(body),
        journal,
        network::MainDocumentBodyProgressSource::default(),
        None,
    );
    (
        PreparedFetchNavigationResponse::Captured(response.map(Box::new)),
        Vec::new(),
    )
}

pub(super) fn cancel_navigation_auth(
    conn: &mut CdpConnection,
    pending: crate::conn::PendingFetchAuthNavigation,
) -> CommandOutputPlan {
    let token = pending.document_navigation_token.clone();
    let state = pending.navigation.clone();
    let (response, events) = prepare_auth_challenge_response(conn, pending);
    resume_response(conn, token, state, response, events)
}
