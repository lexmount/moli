use anyhow::Result;

use crate::conn::{
    CdpConnection, CommandOwnerScope, CommittedNavigationPage, DocumentNavigationToken,
    LoadedNavigation, NavigationDispatchState, NavigationLoadOutcome, PreparedDocumentCommitState,
    ProtocolStateHandle, ProtocolWorkflowDriver,
};
use crate::domains::{command_output::CommandOutputBuffer, network, page};
use moli_core::page::RendererPageReplacementError;

use super::{
    FetchCommandOutput, FetchCommandTaskStep, PendingFetchCommandDispatch,
    PendingFetchCommandOperation, PreparedFetchNavigationResponse,
    navigation::NavigationTermination,
};

pub(super) enum DocumentFulfillment {
    Navigation {
        pending: Box<crate::conn::PendingFetchNavigation>,
        response_code: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        decoded_body: Option<moli_core::page::RendererSyntheticResponseBody>,
    },
    ResponseTransfer {
        transfer: Box<crate::conn::PausedDocumentTransfer>,
        response_code: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        decoded_body: Option<moli_core::page::RendererSyntheticResponseBody>,
    },
}

pub(super) struct PendingDocumentNavigation {
    access: ProtocolStateHandle,
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    response: DocumentNavigationResponse,
    commit: PreparedDocumentCommitState,
    prefix: Vec<crate::conn::BackgroundProtocolEvent>,
}

pub(super) struct CompletedDocumentNavigation {
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    commit: PreparedDocumentCommitState,
    outcome: DocumentNavigationOutcome,
    prefix: Vec<crate::conn::BackgroundProtocolEvent>,
}

pub(super) fn complete_owned(
    access: ProtocolStateHandle,
    completed: CompletedDocumentNavigation,
    termination: Option<NavigationTermination>,
) -> crate::conn::PreparedCommandWorkflow {
    // Source cancellation follows resources already admitted by this tail;
    // its inline completion must not get ahead of worker cleanup needing actor progress.
    let termination = std::rc::Rc::new(std::cell::RefCell::new(termination));
    let failure_termination = termination.clone();
    let cleanup = page::NavigationProtocolCleanup::default();
    let failure_cleanup = cleanup.clone();
    let failure_access = access.clone();
    crate::conn::PreparedCommandWorkflow::new(move |context| async move {
        finish(
            &mut ProtocolWorkflowDriver::new(access),
            context,
            completed,
            termination,
            cleanup,
        )
        .await
    })
    .with_failure_cleanup(move |response| {
        crate::conn::PreparedCommandWorkflow::new(move |mut context| async move {
            failure_cleanup
                .recover(
                    &mut ProtocolWorkflowDriver::new(failure_access),
                    &mut context,
                )
                .await;
            drop(failure_termination.borrow_mut().take());
            context.complete(response)
        })
    })
}

async fn finish(
    driver: &mut ProtocolWorkflowDriver,
    mut context: crate::conn::CommandWorkflowContext,
    completed: CompletedDocumentNavigation,
    termination: std::rc::Rc<std::cell::RefCell<Option<NavigationTermination>>>,
    cleanup: page::NavigationProtocolCleanup,
) -> crate::conn::CompletedCommandWorkflow {
    use crate::domains::command_output::CommandOutputPlan;
    let mut prefix = CommandOutputPlan::default();
    prefix.extend_background_events(completed.prefix);
    context.retain_output(prefix);
    let navigation = match completed.outcome {
        DocumentNavigationOutcome::Committed(navigation) => navigation,
        outcome => {
            let result: Result<()> = async {
                match outcome {
                    DocumentNavigationOutcome::Other(response) => {
                        let source_termination = termination.clone();
                        let prepared = context.with_state(driver, move |state, context| {
                            let prepared = state.prepare_renderer_navigation_result_with_output(
                                completed.token,
                                completed.state,
                                response,
                                context,
                                page::NavigationCommandOutput::Background,
                                Vec::new(),
                            );
                            if let Some(mut termination) = source_termination.borrow_mut().take() {
                                termination.disarm();
                            }
                            prepared
                        })?;
                        prepared.run(driver, &mut context).await?;
                    }
                    DocumentNavigationOutcome::Transferred(plan) => {
                        context.retain_output(plan.into_background_event_plan(
                            completed.state.reply_command_id(),
                            completed.state.reply_session_id(),
                        ));
                    }
                    DocumentNavigationOutcome::Superseded => {
                        let source_termination = termination.clone();
                        let finish = context.with_state(driver, move |state, context| {
                            let finish = state.prepare_superseded_fetch_navigation(
                                completed.token,
                                completed.state,
                                context,
                            );
                            if let Some(mut termination) = source_termination.borrow_mut().take() {
                                termination.disarm();
                            }
                            finish
                        })?;
                        let mut output = CommandOutputPlan::default();
                        output.extend_background_events(finish.wait_using(driver).await?);
                        context.retain_output(output);
                    }
                    DocumentNavigationOutcome::Committed(_) => unreachable!(),
                }
                Ok(())
            }
            .await;
            return match result {
                Ok(()) => {
                    if let Some(mut termination) = termination.borrow_mut().take() {
                        termination.disarm();
                    }
                    context.complete(CommandOutputPlan::success())
                }
                Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
            };
        }
    };
    let completion = completed
        .commit
        .complete(completed.token, completed.state, *navigation);
    let admitted_termination = termination.clone();
    let prepared = context.with_state(driver, move |state, context| {
        let prepared = state.prepare_navigation_protocol_completion(completion, context);
        if prepared.source_terminal_is_retained()
            && let Some(mut termination) = admitted_termination.borrow_mut().take()
        {
            termination.disarm();
        }
        prepared
    });
    match prepared {
        Ok(prepared) => {
            prepared
                .run(driver, context, cleanup, move || {
                    if let Some(mut termination) = termination.borrow_mut().take() {
                        termination.disarm();
                    }
                })
                .await
        }
        Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
    }
}

enum DocumentNavigationOutcome {
    Committed(Box<Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError>>),
    Other(Result<NavigationLoadOutcome>),
    Transferred(crate::domains::command_output::CommandOutputPlan),
    Superseded,
}

pub(crate) enum DocumentNavigationResponse {
    Prepared(PreparedFetchNavigationResponse),
    Request(Box<super::document_request::PreparedInterceptedNavigationRequest>),
    Load(Option<Box<crate::conn::BackgroundNavigationLoadJob>>),
    Failure(anyhow::Error),
}

impl DocumentNavigationResponse {
    pub(crate) async fn prepare(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> PreparedFetchNavigationResponse {
        match self {
            DocumentNavigationResponse::Failure(error) => {
                PreparedFetchNavigationResponse::Result(Err(error))
            }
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

impl PendingDocumentNavigation {
    // Preparation, admission, native execution, adoption and body completion
    // remain one ordinary async workflow in the original command's wait task.
    pub(super) async fn wait(self) -> CompletedDocumentNavigation {
        let mut driver = ProtocolWorkflowDriver::new(self.access.clone());
        self.wait_using(&mut driver).await
    }

    pub(super) async fn wait_using(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> CompletedDocumentNavigation {
        let is_request = matches!(&self.response, DocumentNavigationResponse::Request(_));
        let response = self.response.prepare(driver).await;
        let response = match response {
            PreparedFetchNavigationResponse::Captured(response) => match response {
                Ok(response) => response.run().await,
                Err(error) => Err(error),
            },
            PreparedFetchNavigationResponse::Streaming(response) => match *response {
                Ok(response) => response.run(None).await,
                Err(error) => Err(error),
            },
            PreparedFetchNavigationResponse::Result(response) => response,
            PreparedFetchNavigationResponse::Transferred(plan) => {
                return CompletedDocumentNavigation {
                    token: self.token,
                    state: self.state,
                    commit: self.commit,
                    outcome: DocumentNavigationOutcome::Transferred(plan),
                    prefix: self.prefix,
                };
            }
            PreparedFetchNavigationResponse::Superseded => {
                return CompletedDocumentNavigation {
                    token: self.token,
                    state: self.state,
                    commit: self.commit,
                    outcome: DocumentNavigationOutcome::Superseded,
                    prefix: self.prefix,
                };
            }
        };
        let response = response.map_err(|error| {
            if is_request {
                error.context("failed to continue intercepted navigation")
            } else {
                error
            }
        });
        let response = match response {
            Err(error) => {
                let token = self.token.clone();
                let state = self.state.clone();
                match driver.with_state(move |state_access| {
                    state_access.prepare_fetch_navigation_error(token, state, error)
                }) {
                    Ok(Ok(error_document)) => error_document.run().await,
                    Ok(Err(error)) | Err(error) => Err(error),
                }
            }
            response => response,
        };
        let outcome = match response {
            Ok(NavigationLoadOutcome::ResponseCommitReady(navigation)) => {
                DocumentNavigationOutcome::Committed(Box::new(
                    self.commit
                        .commit_using(driver, self.token.clone(), &self.state, *navigation)
                        .await,
                ))
            }
            response => DocumentNavigationOutcome::Other(response),
        };
        CompletedDocumentNavigation {
            token: self.token,
            state: self.state,
            commit: self.commit,
            outcome,
            prefix: self.prefix,
        }
    }
}

fn start(
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    access: ProtocolStateHandle,
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    response: DocumentNavigationResponse,
    prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    mut termination: Option<NavigationTermination>,
) -> FetchCommandTaskStep {
    let commit = termination
        .as_mut()
        .map(NavigationTermination::prepare_document_commit)
        .unwrap_or_else(PreparedDocumentCommitState::new);
    FetchCommandTaskStep::Pending(PendingFetchCommandDispatch::new_for_owner(
        command_id,
        owner.clone(),
        PendingFetchCommandOperation::DocumentNavigation {
            pending: Box::new(PendingDocumentNavigation {
                access,
                token,
                state,
                response,
                commit,
                prefix,
            }),
            termination,
        },
    ))
}

/// Fetch owns its accepted action even after the source navigation loses its
/// identity. Acknowledge that action and settle only the captured source reply;
/// it cannot authorize another request or a replacement Document.
pub(super) fn finish_untracked_navigation(
    state: &NavigationDispatchState,
    prefix: Vec<crate::conn::BackgroundProtocolEvent>,
) -> FetchCommandTaskStep {
    let mut source = CommandOutputBuffer::default();
    source.extend_background_events_after_messages(prefix);
    page::push_superseded_navigation_result(&mut source, state);
    let mut output = FetchCommandOutput::default();
    output.push_success();
    output.extend_plan_as_background_events(
        source.into_plan(),
        state.reply_command_id(),
        state.reply_session_id(),
    );
    FetchCommandTaskStep::Complete(output.into_output_plan())
}

pub(super) fn start_failure(
    conn: &CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    error: anyhow::Error,
) -> FetchCommandTaskStep {
    let termination = NavigationTermination::new(conn, owner, Some(&token), &state);
    start(
        command_id,
        owner,
        conn.protocol_state_access(),
        token,
        state,
        DocumentNavigationResponse::Failure(error),
        Vec::new(),
        termination,
    )
}

pub(super) fn can_start_request(token: Option<&DocumentNavigationToken>) -> bool {
    token.is_some()
}

pub(super) fn start_request(
    conn: &mut CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    pending: crate::conn::PendingFetchNavigation,
    auth: Option<moli_core::page::SubresourceAuthCredentials>,
    prior_journal: Option<moli_fetch::NetworkObservationJournal>,
    mut termination: Option<NavigationTermination>,
) -> FetchCommandTaskStep {
    let access = conn.protocol_state_access();
    let token = pending
        .document_navigation_token
        .as_ref()
        .expect("a prepared request has a navigation token")
        .clone();
    let state = pending.navigation.clone();
    let commit = termination
        .as_mut()
        .map(NavigationTermination::prepare_document_commit)
        .unwrap_or_else(PreparedDocumentCommitState::new);
    let transferred = termination
        .as_ref()
        .map(NavigationTermination::response_transfer)
        .unwrap_or_default();
    let response = match prepare_document_navigation_request(
        conn,
        pending,
        auth,
        prior_journal,
        transferred,
    ) {
        DocumentNavigationResponse::Prepared(PreparedFetchNavigationResponse::Transferred(
            plan,
        )) => {
            if let Some(termination) = termination.as_mut() {
                termination.disarm();
            }
            let mut out = FetchCommandOutput::default();
            out.push_success();
            out.extend_plan_as_background_events(
                plan,
                state.reply_command_id(),
                state.reply_session_id(),
            );
            return FetchCommandTaskStep::Complete(out.into_output_plan());
        }
        response => response,
    };
    FetchCommandTaskStep::Pending(PendingFetchCommandDispatch::new_for_owner(
        command_id,
        owner.clone(),
        PendingFetchCommandOperation::DocumentNavigation {
            pending: Box::new(PendingDocumentNavigation {
                access,
                token,
                state,
                response,
                commit,
                prefix: Vec::new(),
            }),
            termination,
        },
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

pub(super) fn start_fulfill(
    conn: &mut CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    state: DocumentFulfillment,
) -> FetchCommandTaskStep {
    let (token, navigation) = match &state {
        DocumentFulfillment::Navigation { pending, .. } => (
            pending.document_navigation_token.as_ref(),
            &pending.navigation,
        ),
        DocumentFulfillment::ResponseTransfer { transfer, .. } => {
            (transfer.navigation_token(), transfer.navigation())
        }
    };
    let access = conn.protocol_state_access();
    let mut termination = NavigationTermination::new(conn, owner, token, navigation);
    let Some(token) = token.cloned() else {
        return finish_untracked_navigation(navigation, Vec::new());
    };
    let navigation = navigation.clone();
    let response = match state {
        DocumentFulfillment::Navigation {
            pending,
            response_code,
            response_headers,
            decoded_body,
        } => {
            use super::document_request::{PreparedFulfilledNavigation, RedirectNavigation};
            match super::document_request::prepare_fulfilled_navigation(
                conn,
                *pending,
                response_code,
                response_headers,
                decoded_body,
            ) {
                Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Continue(next))) => {
                    let (mut pending, executor) = *next;
                    pending.interception = Some(executor);
                    return start_request(
                        conn,
                        command_id,
                        owner,
                        pending,
                        None,
                        None,
                        termination,
                    );
                }
                Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Paused(plan))) => {
                    if let Some(termination) = termination.as_mut() {
                        termination.disarm();
                    }
                    let mut output = FetchCommandOutput::default();
                    output.push_success();
                    output.extend_plan_as_background_events(
                        *plan,
                        navigation.reply_command_id(),
                        navigation.reply_session_id(),
                    );
                    return FetchCommandTaskStep::Complete(output.into_output_plan());
                }
                Ok(PreparedFulfilledNavigation::Redirect(RedirectNavigation::Superseded)) => {
                    if let Some(termination) = termination.as_mut() {
                        termination.disarm();
                    }
                    return finish_untracked_navigation(&navigation, Vec::new());
                }
                Ok(PreparedFulfilledNavigation::Response(response)) => Ok(response),
                Err(error) => Err(error),
            }
        }
        DocumentFulfillment::ResponseTransfer {
            transfer,
            response_code,
            response_headers,
            decoded_body,
        } => transfer
            .prepare_synthetic_response(
                conn,
                response_code,
                response_headers,
                crate::conn::CapturedBody::from_optional_renderer_synthetic_response_body(
                    decoded_body,
                ),
            )
            .map(Box::new),
    };
    start(
        command_id,
        owner,
        access,
        token,
        navigation,
        DocumentNavigationResponse::Prepared(PreparedFetchNavigationResponse::Captured(response)),
        Vec::new(),
        termination,
    )
}

pub(super) fn start_continue_response(
    conn: &mut CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    request_id: String,
    transfer: crate::conn::PausedDocumentTransfer,
    response_code: Option<u16>,
    response_headers: Vec<(String, Vec<u8>)>,
) -> FetchCommandTaskStep {
    let access = conn.protocol_state_access();
    let mut termination = NavigationTermination::new(
        conn,
        owner,
        transfer.navigation_token(),
        transfer.navigation(),
    );
    let token = transfer.navigation_token().cloned();
    let navigation = transfer.navigation().clone();
    let response = match transfer.prepare_response(conn, response_code, response_headers) {
        Ok(response) => response,
        Err(transfer) => {
            // The body is still leased to IO.read. Returning that transfer to
            // its original map also returns the source navigation obligation.
            conn.register_pending_fetch_response_transfer_for_owner(owner, request_id, transfer);
            if let Some(termination) = termination.as_mut() {
                termination.disarm();
            }
            return FetchCommandTaskStep::Complete(
                crate::domains::command_output::CommandOutputPlan::error(
                    -32000,
                    "ResponseBodyStreamActive",
                ),
            );
        }
    };
    let Some(token) = token else {
        return finish_untracked_navigation(&navigation, Vec::new());
    };
    start(
        command_id,
        owner,
        access,
        token,
        navigation,
        DocumentNavigationResponse::Prepared(response),
        Vec::new(),
        termination,
    )
}

pub(super) fn prepare_auth_challenge_response(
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

pub(super) fn start_cancel_auth(
    conn: &mut CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    pending: crate::conn::PendingFetchAuthNavigation,
) -> FetchCommandTaskStep {
    let access = conn.protocol_state_access();
    let token = pending.document_navigation_token.clone();
    let state = pending.navigation.clone();
    let mut termination = NavigationTermination::new(conn, owner, token.as_ref(), &state);
    let (response, prefix) = prepare_auth_challenge_response(conn, pending);
    if let PreparedFetchNavigationResponse::Transferred(plan) = response {
        let mut out = FetchCommandOutput::default();
        out.push_success();
        out.extend_plan_as_background_events(
            plan,
            state.reply_command_id(),
            state.reply_session_id(),
        );
        if let Some(termination) = termination.as_mut() {
            termination.disarm();
        }
        return FetchCommandTaskStep::Complete(out.into_output_plan());
    }
    let Some(token) = token else {
        return finish_untracked_navigation(&state, prefix);
    };
    start(
        command_id,
        owner,
        access,
        token,
        state,
        DocumentNavigationResponse::Prepared(response),
        prefix,
        termination,
    )
}
