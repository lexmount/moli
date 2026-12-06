use anyhow::{Context as _, Result};
use moli_core::page::{PendingPageCommand, RendererTopLevelHistoryTraversalCompletion};

use crate::conn::{
    BackgroundNavigationLoadJob, CdpConnection, CommandOwnerScope, CommandWorkflowContext,
    DocumentNavigationToken, NavigationDispatchState, NavigationLoadOutcome,
    PreparedDocumentCommitState, ProtocolWorkflowDriver,
    TargetRootDocumentProtocolAttachmentIdentity,
};
use crate::domains::{
    command_output::{CommandOutputBuffer, CommandOutputPlan},
    fetch::{
        DocumentNavigationResponse, NavigationTermination, PreparedFetchNavigationResponse,
        prepare_document_navigation_request,
    },
    network,
};

use super::{PageCommandTaskStep, PendingPageCommandKind, PreparedNavigationFailureCleanup};

#[derive(Debug, thiserror::Error)]
pub(crate) enum RendererNavigationError {
    #[error("same-document navigation returned an unexpected renderer reply")]
    UnexpectedSameDocumentReply,
    #[error("Navigation is not same-document")]
    NotSameDocument,
}

/// The complete renderer navigation leaves its producing publication before
/// waiting. A new Document's Fetch pauses must be able to cross that stream.
pub(crate) struct PreparedRendererNavigation {
    work: RendererNavigationWork,
    source: Option<RendererNavigationSource>,
    owner: CommandOwnerScope,
    prefix: CommandOutputPlan,
    // Same-document and immediate results have no pending document request
    // to own their acknowledgement.
    _history_completion: Option<RendererTopLevelHistoryTraversalCompletion>,
}

enum RendererNavigationWork {
    InitialDocument {
        waiter: crate::conn::InitialDocumentPageBuildWaiter,
        admission: crate::conn::CommandWaitLifetime,
        action: Box<crate::conn::TopLevelNavigationOwnerAction>,
    },
    Complete(CommandOutputPlan),
    BeforeUnload(Box<super::navigation::PendingBeforeUnloadNavigationCommand>),
    Load(Box<BackgroundNavigationLoadJob>),
    Request(DocumentNavigationResponse),
    SameDocument {
        pending: PendingPageCommand,
        binding: Option<TargetRootDocumentProtocolAttachmentIdentity>,
    },
}

struct RendererNavigationSource {
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    commit: PreparedDocumentCommitState,
    termination: Option<NavigationTermination>,
}

impl RendererNavigationSource {
    fn new(
        conn: &CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
    ) -> Self {
        let mut termination = NavigationTermination::new(conn, Some(&token), &state);
        let commit = termination
            .as_mut()
            .map(NavigationTermination::prepare_document_commit)
            .unwrap_or_else(PreparedDocumentCommitState::new);
        Self {
            token,
            state,
            commit,
            termination,
        }
    }

    fn disarm(&mut self) {
        if let Some(termination) = self.termination.as_mut() {
            termination.disarm();
        }
    }

    async fn finish_response(
        self,
        response: Result<NavigationLoadOutcome>,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        self.finish_response_with_output(
            response,
            driver,
            context,
            super::NavigationCommandOutput::Background,
            Vec::new(),
        )
        .await
    }

    async fn finish_response_with_output(
        mut self,
        response: Result<NavigationLoadOutcome>,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
        output_mode: super::NavigationCommandOutput,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Result<()> {
        let response = match response {
            Err(error) => {
                let token = self.token.clone();
                let state = self.state.clone();
                match driver.with_state(move |access| {
                    access.prepare_fetch_navigation_error(token, state, error)
                })? {
                    Ok(prepared) => prepared.run().await,
                    Err(error) => Err(error),
                }
            }
            response => response,
        };
        match response {
            Ok(NavigationLoadOutcome::ResponseCommitReady(navigation)) => {
                let committed = self
                    .commit
                    .commit_using(driver, self.token.clone(), &self.state, *navigation)
                    .await;
                let completion =
                    self.commit
                        .complete(self.token.clone(), self.state.clone(), committed);
                let prepared = context.with_state(driver, move |state, context| {
                    state.prepare_navigation_protocol_completion_with_output(
                        completion,
                        context,
                        output_mode,
                        prefix,
                    )
                })?;
                if matches!(output_mode, super::NavigationCommandOutput::Background) {
                    // Keep the response prefix available to native commit output
                    // until the scheduler can publish the final navigation plan.
                    let completion = prepared.prepare_publication(driver, context).await?;
                    context.defer_owner_turn_completion(move |state, context| {
                        let output = state
                            .publish_prepared_navigation_protocol_completion(completion, context);
                        self.disarm();
                        output
                    });
                    return Ok(());
                }
                prepared.run_into_context(driver, context).await?;
            }
            response => {
                let token = self.token.clone();
                let navigation = self.state.clone();
                let prepared = context.with_state(driver, move |state, context| {
                    state.prepare_renderer_navigation_result_with_output(
                        token,
                        navigation,
                        response,
                        context,
                        output_mode,
                        prefix,
                    )
                })?;
                prepared.run(driver, context).await?;
            }
        }
        self.disarm();
        Ok(())
    }
}

impl PreparedRendererNavigation {
    pub(crate) fn extend_prefix_events(&mut self, events: crate::conn::TargetEventPlan) {
        self.prefix.extend_background_events(events);
    }

    pub(crate) fn prepare_owner_action(
        conn: &mut CdpConnection,
        action: crate::conn::TopLevelNavigationOwnerAction,
    ) -> Option<Self> {
        let owner = CommandOwnerScope::for_page_residence(action.page_owner());
        // A synchronous popup's initial Document can accept Location changes
        // before protocol adoption. Its native output is already routable,
        // but navigation must wait until that exact Page has been installed.
        // Wait outside the producing output cursor, then recheck residence so
        // closing or replacing the target cannot revive a stale navigation.
        if conn
            .pending_target_page_residence_identity_for_owner(&owner)
            .as_ref()
            == Some(action.page_owner())
        {
            // The renderer delegates History deltas whose browser-owned
            // destination it cannot resolve. A Noop must not replace the
            // admission of an already accepted Location navigation.
            if let Some(delta) = action.history_delta()
                && !super::navigation::renderer_history_traversal_has_destination(
                    conn, &owner, delta,
                )
            {
                return None;
            }
            if let Some((waiter, admission)) = conn
                .runtime_session_owner_slot_mut_for_owner(&owner)
                .and_then(|slot| slot.reserve_initial_document_navigation())
            {
                return Some(Self {
                    owner,
                    work: RendererNavigationWork::InitialDocument {
                        waiter,
                        admission,
                        action: Box::new(action),
                    },
                    source: None,
                    prefix: CommandOutputPlan::default(),
                    _history_completion: None,
                });
            }
        }
        let (page, request) = action.into_parts();
        if !conn.target_page_output_residence_is_current(&page) {
            return None;
        }
        let mut history_completion = None;
        let step = match request {
            crate::conn::TopLevelNavigationRequest::History(mut traversal) => {
                history_completion = traversal.take_completion();
                let previous_navigation = conn
                    .runtime_session_owner_slot_for_owner(&owner)
                    .and_then(|slot| slot.pending_document_navigation_token())
                    .cloned();
                let step = super::navigation::start_session_owner_history_traversal_from_renderer(
                    conn, &owner, traversal,
                );
                // Background loading and Fetch interception can outlive an
                // immediate command result. An unresolved delta can also
                // leave a previously pending request in place.
                if let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(&owner)
                    && let Some(token) = slot
                        .pending_document_navigation_token()
                        .filter(|token| Some(*token) != previous_navigation.as_ref())
                        .cloned()
                    && let Some(completion) = history_completion.take()
                {
                    history_completion =
                        slot.retain_history_traversal_completion(&token, completion);
                }
                step
            }
            crate::conn::TopLevelNavigationRequest::Location(navigation) => {
                let navigation_history = url::Url::parse(navigation.url())
                    .ok()
                    .filter(|_| {
                        navigation.navigation_history().is_some()
                            || navigation.browser_navigation_kind()
                                != moli_fetch::BrowserNavigationRequestKind::Navigate
                            || !navigation.request_method().eq_ignore_ascii_case("GET")
                            || !super::navigation::session_owner_navigation_is_same_document_fragment(
                                conn, &owner, navigation.url(),
                            )
                    })
                    .and_then(|url| {
                        conn.renderer_navigation_request_for_owner(
                            &owner,
                            &url,
                            navigation.browser_navigation_kind()
                                == moli_fetch::BrowserNavigationRequestKind::Reload,
                            navigation.navigation_history().cloned(),
                        )
                    })
                    .map(|history| {
                        history
                            .with_about_document_state(navigation.about_document_state().cloned())
                    });
                let start = super::navigation::start_session_owner_navigation_from_renderer(
                    conn,
                    &owner,
                    navigation.url(),
                    navigation.request_method(),
                    navigation.request_body(),
                    navigation.request_headers(),
                    navigation.browser_navigation_kind(),
                    navigation_history,
                    navigation.web_mcp_invocation(),
                    Some(match navigation.browser_navigation_kind() {
                        moli_fetch::BrowserNavigationRequestKind::Reload => {
                            moli_core::page::RendererAuxiliaryNavigationKind::Reload
                        }
                        moli_fetch::BrowserNavigationRequestKind::Navigate
                        | moli_fetch::BrowserNavigationRequestKind::HistoryTraversal => {
                            match navigation.history_mutation() {
                                moli_page_types::NavigationHistoryMutation::Push => {
                                    moli_core::page::RendererAuxiliaryNavigationKind::Assign
                                }
                                moli_page_types::NavigationHistoryMutation::Replace => {
                                    moli_core::page::RendererAuxiliaryNavigationKind::Replace
                                }
                            }
                        }
                    }),
                    None,
                    navigation.initial_document_environment().cloned(),
                    navigation.navigation_initiator().cloned(),
                    navigation.blob_resource().cloned(),
                );
                super::navigation::finish_started_navigation_command_for_parts(
                    conn,
                    None,
                    owner.clone(),
                    start,
                    &[],
                )
            }
        };
        let mut prepared = Self::prepare(conn, owner, step);
        prepared._history_completion = history_completion;
        Some(prepared)
    }

    pub(crate) fn prepare(
        conn: &mut CdpConnection,
        owner: CommandOwnerScope,
        step: PageCommandTaskStep,
    ) -> Self {
        let mut source = None;
        let mut prefix = CommandOutputPlan::default();
        let work = match step {
            PageCommandTaskStep::Complete(plan) => RendererNavigationWork::Complete(plan),
            PageCommandTaskStep::Pending(pending) => match *pending.kind {
                PendingPageCommandKind::BeforeUnloadNavigation(pending) => {
                    RendererNavigationWork::BeforeUnload(pending)
                }
                PendingPageCommandKind::Navigate(pending) => {
                    source = Some(RendererNavigationSource::new(
                        conn,
                        pending.token,
                        pending.state,
                    ));
                    prefix.extend_background_events(pending.prefix_events);
                    RendererNavigationWork::Load(Box::new(pending.job))
                }
                PendingPageCommandKind::ContinueNavigationWithoutRequestPause(pending) => {
                    prefix.extend_background_events(pending.prefix_events);
                    let mut prepared =
                        Self::prepare_fetch_request(conn, pending.pending, None, None);
                    prepared.prefix = prefix;
                    return prepared;
                }
                PendingPageCommandKind::SameDocumentNavigate(pending) => {
                    let binding = conn
                        .target_root_document_lifecycle_identity_for_owner(&owner)
                        .and_then(|document| {
                            conn.target_root_document_protocol_attachment_identity_for_owner(
                                &owner, document,
                            )
                        });
                    RendererNavigationWork::SameDocument {
                        pending: pending.pending,
                        binding,
                    }
                }
                _ => unreachable!(
                    "renderer top-level navigation starts only an unload check, load, request, or same-document operation"
                ),
            },
        };
        Self {
            work,
            source,
            owner,
            prefix,
            _history_completion: None,
        }
    }

    pub(crate) fn prepare_fetch_request(
        conn: &mut CdpConnection,
        pending: crate::conn::PendingFetchNavigation,
        auth: Option<moli_core::page::SubresourceAuthCredentials>,
        prior_journal: Option<moli_fetch::NetworkObservationJournal>,
    ) -> Self {
        let owner = pending.navigation.owner().clone();
        let navigation = RendererNavigationSource::new(
            conn,
            pending
                .document_navigation_token
                .as_ref()
                .expect("request token")
                .clone(),
            pending.navigation.clone(),
        );
        let transfer = navigation
            .termination
            .as_ref()
            .map(NavigationTermination::response_transfer)
            .unwrap_or_default();
        let request =
            prepare_document_navigation_request(conn, pending, auth, prior_journal, transfer);
        Self {
            work: RendererNavigationWork::Request(request),
            source: Some(navigation),
            owner,
            prefix: CommandOutputPlan::default(),
            _history_completion: None,
        }
    }

    pub(crate) fn prepare_fetch_response(
        conn: &CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        response: PreparedFetchNavigationResponse,
        events: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        let owner = state.owner().clone();
        let source = RendererNavigationSource::new(conn, token, state);
        let mut prefix = CommandOutputPlan::default();
        prefix.extend_background_events(events);
        Self {
            work: RendererNavigationWork::Request(DocumentNavigationResponse::Prepared(response)),
            source: Some(source),
            owner,
            prefix,
            _history_completion: None,
        }
    }

    pub(crate) async fn run(
        mut self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        // Waiting phases transfer to newly admitted work without retaining
        // another complete navigation execution frame on the polling stack.
        loop {
            retain_background(context, self.prefix);
            match self.work {
                RendererNavigationWork::InitialDocument {
                    waiter,
                    admission,
                    action,
                } => {
                    let adopted = tokio::select! {
                        biased;
                        () = admission.wait_revoked() => false,
                        result = waiter.wait() => result.is_ok(),
                    };
                    if adopted
                        && let Some(prepared) = driver.with_state(move |state| {
                            state.resume_initial_document_navigation(*action, admission)
                        })?
                    {
                        self = prepared;
                        continue;
                    }
                }
                RendererNavigationWork::Complete(plan) => retain_background(context, plan),
                RendererNavigationWork::BeforeUnload(pending) => {
                    let completed = pending.wait().await;
                    let prepared = context.with_state(driver, move |state, context| {
                        state.prepare_before_unload_navigation(completed, context)
                    })?;
                    let step = prepared
                        .run(driver, context, super::NavigationCommandOutput::Background)
                        .await?;
                    let owner = self.owner;
                    let prepared = context.with_state(driver, move |state, _context| {
                        state.prepare_renderer_navigation_step(owner, step)
                    })?;
                    self = prepared;
                    continue;
                }

                RendererNavigationWork::Load(job) => {
                    let (response, _) = job.run(None).await;
                    self.source
                        .expect("load retains its original navigation")
                        .finish_response(response, driver, context)
                        .await?;
                }
                RendererNavigationWork::Request(request) => {
                    let mut source = self
                        .source
                        .expect("request retains its original navigation");
                    let is_request = matches!(&request, DocumentNavigationResponse::Request(_));
                    let response = match request.prepare(driver).await {
                        PreparedFetchNavigationResponse::Captured(response) => match response {
                            Ok(response) => response.run().await,
                            Err(error) => Err(error),
                        },
                        PreparedFetchNavigationResponse::Streaming(response) => match *response {
                            Ok(response) => response.run().await,
                            Err(error) => Err(error),
                        },
                        PreparedFetchNavigationResponse::Result(response) => response,
                        PreparedFetchNavigationResponse::Transferred(plan) => {
                            retain_background(context, plan);
                            source.disarm();
                            return Ok(());
                        }
                        PreparedFetchNavigationResponse::Superseded => {
                            let finish = context.with_state(driver, |access, context| {
                                access.prepare_superseded_fetch_navigation(
                                    source.token.clone(),
                                    source.state.clone(),
                                    context,
                                )
                            })?;
                            source.disarm();
                            context
                                .context_mut()
                                .protocol_events_mut()
                                .extend(finish.wait_using(driver).await?);
                            return Ok(());
                        }
                    };
                    let response = if is_request {
                        response.context("failed to continue intercepted navigation")
                    } else {
                        response
                    };
                    source.finish_response(response, driver, context).await?;
                }
                RendererNavigationWork::SameDocument { pending, binding } => {
                    let completed = pending.wait().await?;
                    let navigated = completed
                        .bool_reply_value()
                        .context(RendererNavigationError::UnexpectedSameDocumentReply)?;
                    context.with_state(driver, move |state, context| {
                        state.finish_renderer_same_document_navigation(
                            self.owner, binding, completed, context,
                        )
                    })??;
                    anyhow::ensure!(navigated, RendererNavigationError::NotSameDocument);
                }
            }
            break Ok(());
        }
    }
}

pub(crate) enum PreparedRendererNavigationResult {
    Failure(PreparedNavigationFailureCleanup),
    NoDocument {
        token: DocumentNavigationToken,
        state: Box<NavigationDispatchState>,
    },
    Download {
        download: crate::domains::activity::PreparedMainDocumentDownload,
        token: DocumentNavigationToken,
        state: Box<NavigationDispatchState>,
    },
}

impl PreparedRendererNavigationResult {
    pub(crate) fn prepare_with_output(
        conn: &mut CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        response: Result<NavigationLoadOutcome>,
        context: &mut CommandWorkflowContext,
        output_mode: super::NavigationCommandOutput,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        if !conn.accepts_pending_document_navigation_for_owner(state.owner(), &token) {
            return Self::superseded(conn, token, state, context, output_mode, prefix);
        }
        let navigation = network::materialize_navigation_load_result(conn, &state, response);
        Self::prepare_materialized(conn, token, state, navigation, context, output_mode, prefix)
    }

    fn superseded(
        conn: &mut CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        context: &mut CommandWorkflowContext,
        output_mode: super::NavigationCommandOutput,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        let mut output = CommandOutputBuffer::default();
        output.extend_background_events_after_messages(prefix);
        let output_state = state.clone();
        let pending = PreparedNavigationFailureCleanup::superseded(conn, &mut output, token, state);
        output_mode.retain(context, &output_state, output.into_plan());
        Self::Failure(pending)
    }

    pub(crate) fn prepare_materialized(
        conn: &mut CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        navigation: network::MaterializedNavigationLoadOutcome,
        context: &mut CommandWorkflowContext,
        output_mode: super::NavigationCommandOutput,
        mut prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        if !conn.accepts_pending_document_navigation_for_owner(state.owner(), &token) {
            return Self::superseded(conn, token, state, context, output_mode, prefix);
        }
        match navigation {
            network::MaterializedNavigationLoadOutcome::Failed(failure) => {
                let mut output = CommandOutputBuffer::default();
                output.extend_background_events_after_messages(prefix);
                let output_state = state.clone();
                let pending = super::prepare_failed_navigation_cleanup(
                    conn,
                    &mut output,
                    token,
                    state,
                    failure,
                );
                output_mode.retain(context, &output_state, output.into_plan());
                Self::Failure(pending)
            }
            network::MaterializedNavigationLoadOutcome::Download(download) => {
                prefix.extend(conn.resolve_navigation_as_download(state.owner(), &token));
                if let Some(invocation) = state.web_mcp_invocation.as_ref() {
                    context.context_mut().protocol_events_mut().extend(
                        crate::domains::web_mcp::navigation_failed(
                            conn,
                            state.owner(),
                            invocation.invocation_id,
                        ),
                    );
                }
                let _ = conn.clear_pending_navigation_history_update_for_owner(state.owner());
                let download =
                    crate::domains::activity::PreparedMainDocumentDownload::prepare_with_output(
                        conn,
                        state.clone(),
                        download,
                        context,
                        output_mode,
                        prefix,
                    );
                Self::Download {
                    download,
                    token,
                    state: Box::new(state),
                }
            }
            network::MaterializedNavigationLoadOutcome::NoDocument(mut progress_gate) => {
                let _ = conn.clear_pending_navigation_history_update_for_owner(state.owner());
                let mut output = CommandOutputBuffer::default();
                output.extend_background_events_after_messages(prefix);
                if let Some(id) = state.web_mcp_invocation.as_ref() {
                    output.extend_background_events_after_messages(
                        crate::domains::web_mcp::navigation_failed(
                            conn,
                            state.owner(),
                            id.invocation_id,
                        ),
                    );
                }
                let mut events = Vec::new();
                network::MainDocumentProgressBackgroundEventBarrier::drain_until_body_finished_visible(
                    &mut events,
                    &mut progress_gate,
                );
                for session_id in conn.subscribed_page_event_session_ids_for_owner(state.owner()) {
                    super::emit_navigation_frame_stop_without_commit_background_events(
                        &mut events,
                        session_id.as_deref(),
                        &state.frame_id,
                        &state.loader_id,
                    );
                }
                output.extend_background_events_after_messages(events);
                if state.reply_command_id().is_some() {
                    let mut result = state.result_projection.clone().into_payload();
                    if state.result_projection.protocol()
                        == crate::automation::FrontendProtocol::Cdp
                        && let Some(payload) = result.as_object_mut()
                        && payload.contains_key("frameId")
                    {
                        payload.insert(
                            "errorText".to_owned(),
                            serde_json::json!(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT),
                        );
                        payload.insert("isDownload".to_owned(), serde_json::json!(false));
                    }
                    output.push_result_after_messages(result);
                }
                output_mode.retain(context, &state, output.into_plan());
                Self::NoDocument {
                    token,
                    state: Box::new(state),
                }
            }
            network::MaterializedNavigationLoadOutcome::ResponseCommitReady(_) => {
                unreachable!("prepared responses use their owned native commit")
            }
        }
    }

    pub(crate) async fn run(
        self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        let (token, state) = match self {
            Self::Failure(pending) => {
                context
                    .context_mut()
                    .protocol_events_mut()
                    .extend(pending.wait_using(driver).await?);
                return Ok(());
            }
            Self::Download {
                download,
                token,
                state,
            } => {
                download.run(context).await;
                (token, state)
            }
            Self::NoDocument { token, state } => (token, state),
        };
        let owner = state.owner().clone();
        let finish_token = token.clone();
        let finish = driver.with_state(move |access| {
            access.prepare_navigation_protocol_finish(owner, finish_token)
        })?;
        context
            .context_mut()
            .protocol_events_mut()
            .extend(finish.wait_using(driver).await?);
        driver.with_state(move |access| {
            access.finish_renderer_navigation_result(state.owner().clone(), state.loader_id)
        })?;
        Ok(())
    }
}

fn retain_background(context: &mut CommandWorkflowContext, plan: CommandOutputPlan) {
    let (_, events) = plan.into_command_status_and_background_events();
    context.context_mut().protocol_events_mut().extend(events);
}

pub(crate) struct PreparedPageNavigationCompletion {
    source: RendererNavigationSource,
    response: PageNavigationResponse,
    prefix: Vec<crate::conn::BackgroundProtocolEvent>,
}

enum PageNavigationResponse {
    Result(Result<NavigationLoadOutcome>),
    Request(DocumentNavigationResponse),
}

impl PreparedPageNavigationCompletion {
    pub(super) fn from_result(
        conn: &CdpConnection,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        response: Result<NavigationLoadOutcome>,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        Self {
            source: RendererNavigationSource::new(conn, token, state),
            response: PageNavigationResponse::Result(response),
            prefix,
        }
    }

    pub(super) fn from_request(
        conn: &mut CdpConnection,
        pending: crate::conn::PendingFetchNavigation,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Self {
        let source = RendererNavigationSource::new(
            conn,
            pending
                .document_navigation_token
                .as_ref()
                .expect("pending navigation owns its token")
                .clone(),
            pending.navigation.clone(),
        );
        let transfer = source
            .termination
            .as_ref()
            .map(NavigationTermination::response_transfer)
            .unwrap_or_default();
        let request = prepare_document_navigation_request(conn, pending, None, None, transfer);
        Self {
            source,
            response: PageNavigationResponse::Request(request),
            prefix,
        }
    }

    pub(crate) async fn run(
        mut self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
        output_mode: super::NavigationCommandOutput,
    ) -> Result<()> {
        let response = match self.response {
            PageNavigationResponse::Result(response) => response,
            PageNavigationResponse::Request(request) => match request.prepare(driver).await {
                PreparedFetchNavigationResponse::Captured(response) => match response {
                    Ok(response) => response.run().await,
                    Err(error) => Err(error),
                },
                PreparedFetchNavigationResponse::Streaming(response) => match *response {
                    Ok(response) => response.run().await,
                    Err(error) => Err(error),
                },
                PreparedFetchNavigationResponse::Result(response) => response,
                PreparedFetchNavigationResponse::Transferred(plan) => {
                    if let Some(result) = self.source.state.result_projection.automation_result() {
                        result.transfer_source_response();
                    }
                    let mut output = CommandOutputPlan::default();
                    output.extend_background_events(self.prefix);
                    output.extend(plan);
                    context.retain_output(output);
                    self.source.disarm();
                    return Ok(());
                }
                PreparedFetchNavigationResponse::Superseded => {
                    Err(moli_fetch::FetchCancelled.into())
                }
            },
        };
        self.source
            .finish_response_with_output(response, driver, context, output_mode, self.prefix)
            .await
    }
}
