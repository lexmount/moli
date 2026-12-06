use anyhow::Context as _;
use anyhow::Result;

use std::{cell::RefCell, future::Future, pin::Pin, rc::Rc};

use moli_core::{
    page::RendererPageReplacementError,
    runtime::{
        BuiltDocumentPage, CompletedDocumentPageReplacement, PendingDocumentPageReplacement,
    },
};

use super::{ProtocolStateHandle, ProtocolWorkflowDriver, ProtocolWorkflowState};
use crate::conn::{
    CdpConnection, CommittedNavigationPage, CommittedRendererAgentAttachment,
    DocumentNavigationToken, LoadedNavigation, NavigationDispatchState, NoDocumentLoaded,
    PageTargetIdentity, ResponseCommitReady, StablePageNavigationCommitTarget,
    spawn_owned_protocol_wait,
};
use crate::domains::page::BackgroundNavigationCompletion;

#[derive(Debug, thiserror::Error)]
enum PreparedDocumentCommitError {
    #[error("NavigationRequestNotCurrent")]
    RequestNotCurrent,
    #[error("prepared Document is missing its frozen main Document commit identity")]
    MissingCommitIdentity,
    #[error("navigation commit lost its attachment transaction")]
    MissingAttachmentTransaction,
    #[error("navigation commit was superseded before adoption")]
    SupersededBeforeAdoption,
}

#[derive(Default)]
struct NavigationAttachmentTransaction {
    expected: Option<StablePageNavigationCommitTarget>,
    attachment: Option<CommittedRendererAgentAttachment>,
}

type AttachmentTransaction = Rc<RefCell<NavigationAttachmentTransaction>>;

/// Rollback authority stays with the original command even after its wait has
/// returned but before the actor consumes the result. It owns no connection.
#[derive(Clone)]
pub(crate) struct PreparedDocumentCommitState {
    transaction: AttachmentTransaction,
}

impl PreparedDocumentCommitState {
    pub(crate) fn new() -> Self {
        Self {
            transaction: Rc::default(),
        }
    }

    pub(crate) async fn commit(
        &self,
        access: ProtocolStateHandle,
        token: DocumentNavigationToken,
        state: &NavigationDispatchState,
        navigation: ResponseCommitReady,
    ) -> Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError> {
        self.commit_using(
            &mut ProtocolWorkflowDriver::new(access),
            token,
            state,
            navigation,
        )
        .await
    }

    pub(crate) async fn commit_using(
        &self,
        driver: &mut ProtocolWorkflowDriver,
        token: DocumentNavigationToken,
        state: &NavigationDispatchState,
        navigation: ResponseCommitReady,
    ) -> Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError> {
        commit_prepared_document(
            driver,
            state.clone(),
            token,
            navigation,
            self.transaction.clone(),
        )
        .await
    }

    pub(crate) fn complete(
        &self,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        navigation: Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError>,
    ) -> BackgroundPreparedNavigationCommit {
        let mut transaction = self.transaction.borrow_mut();
        BackgroundPreparedNavigationCommit {
            token,
            state,
            expected: transaction.expected.clone(),
            transaction: transaction.attachment.take(),
            navigation,
        }
    }

    pub(crate) fn cancel(
        &self,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
    ) -> BackgroundPreparedNavigationCommit {
        self.fail(token, state, anyhow::Error::new(moli_fetch::FetchCancelled))
    }

    fn fail(
        &self,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        error: anyhow::Error,
    ) -> BackgroundPreparedNavigationCommit {
        let error = if self.transaction.borrow().attachment.is_some() {
            RendererPageReplacementError::document_unavailable(error)
        } else {
            RendererPageReplacementError::document_preserved(error)
        };
        self.complete(token, state, Err(error))
    }
}

/// Publishes cancellation for the exact target navigation if its current work
/// is dropped before publishing a result or registering another Fetch pause.
pub(crate) struct NavigationTermination {
    pending: Option<
        Box<(
            tokio::sync::mpsc::UnboundedSender<BackgroundNavigationCompletion>,
            DocumentNavigationToken,
            NavigationDispatchState,
        )>,
    >,
    prepared_commit: Option<PreparedDocumentCommitState>,
}

impl NavigationTermination {
    pub(crate) fn new(
        conn: &CdpConnection,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
    ) -> Option<Self> {
        Some(Self::with_sender(
            conn.background_navigation_completion_sender(&navigation.target_owner)?,
            token?.clone(),
            navigation.clone(),
        ))
    }

    pub(crate) fn with_sender(
        sender: tokio::sync::mpsc::UnboundedSender<BackgroundNavigationCompletion>,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
    ) -> Self {
        Self {
            pending: Some(Box::new((sender, token, state))),
            prepared_commit: None,
        }
    }

    pub(crate) fn with_prepared_commit(mut self, commit: PreparedDocumentCommitState) -> Self {
        self.prepared_commit = Some(commit);
        self
    }

    pub(crate) fn disarm(&mut self) {
        self.pending.take();
    }
}

impl Drop for NavigationTermination {
    fn drop(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let (sender, token, state) = *pending;
        let completion = match self.prepared_commit.take() {
            Some(commit) => BackgroundNavigationCompletion::PreparedDocument(Box::new(
                commit.cancel(token, state),
            )),
            None => BackgroundNavigationCompletion::new(
                token,
                state,
                Err(moli_fetch::FetchCancelled.into()),
            ),
        };
        let _ = sender.send(completion);
    }
}

enum NativeDocumentCommit {
    New(Pin<Box<dyn Future<Output = Result<BuiltDocumentPage>>>>),
    Replacement(PendingDocumentPageReplacement),
}

/// The result of the prepared Document transaction. The existing navigation
/// owner retains the task until this result is consumed or that owner retires.
pub struct BackgroundPreparedNavigationCommit {
    pub(crate) token: DocumentNavigationToken,
    pub(crate) state: NavigationDispatchState,
    pub(crate) expected: Option<StablePageNavigationCommitTarget>,
    pub(crate) transaction: Option<CommittedRendererAgentAttachment>,
    pub(crate) navigation:
        Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError>,
}

impl BackgroundPreparedNavigationCommit {
    pub(crate) fn requested_url(&self) -> &str {
        self.state.requested_url.as_str()
    }
}

impl ProtocolWorkflowState<'_> {
    fn start_prepared_document_commit(
        self,
        state: &NavigationDispatchState,
        token: &DocumentNavigationToken,
        mut navigation: ResponseCommitReady,
        transaction_slot: &AttachmentTransaction,
    ) -> Result<(ResponseCommitReady, NativeDocumentCommit), RendererPageReplacementError> {
        let conn = self.connection;
        let target = &state.target_owner;
        if !conn.accepts_pending_document_navigation(target, token) {
            return Err(RendererPageReplacementError::document_preserved(
                PreparedDocumentCommitError::RequestNotCurrent.into(),
            ));
        }
        // Configuration and native admission share this synchronous state
        // operation. An update accepted before admission belongs to this
        // Document; there is no configuration-ACK window to replay a stale
        // snapshot over another session's later policy.
        let mut configuration = conn
            .prepared_document_commit_configuration_for_target(target, navigation.final_url())
            .map_err(RendererPageReplacementError::document_preserved)?;
        configuration.web_mcp_invocation = state.web_mcp_invocation.clone();
        let expected = navigation.stable_page_target().cloned();
        let renderer_page = navigation.renderer_page_residence_identity();
        let candidate = conn
            .prepare_renderer_agent_candidate_token(
                target,
                token,
                navigation.renderer_devtools_agent_token(),
            )
            .map_err(RendererPageReplacementError::document_preserved)?;
        let transaction = match expected.as_ref() {
            Some(expected) => {
                conn.commit_renderer_agent_candidate_for_existing_page(target, candidate, expected)
            }
            None => conn.commit_renderer_agent_candidate(target, candidate, renderer_page),
        }
        .map_err(RendererPageReplacementError::document_preserved)?;
        let attachment = transaction.current().id();
        // Register the transaction before returning even an immediately-ready
        // native reply. The supervisor owns rollback if delivery is cancelled.
        *transaction_slot.borrow_mut() = NavigationAttachmentTransaction {
            expected: expected.clone(),
            attachment: Some(transaction),
        };
        let fact = navigation.main_document_commit().ok_or_else(|| {
            RendererPageReplacementError::document_preserved(
                PreparedDocumentCommitError::MissingCommitIdentity.into(),
            )
        })?;
        let inspector_endpoint = navigation.inspector_endpoint();
        let network_progress = navigation.prepare_main_document_network_progress(conn, state);
        if !conn
            .page_target_mut_for_identity(target)
            .is_some_and(|host| {
                host.runtime_slot.register_renderer_document_commit(
                    token,
                    attachment,
                    fact,
                    Some(inspector_endpoint),
                    network_progress,
                )
            })
        {
            return Err(RendererPageReplacementError::document_preserved(
                PreparedDocumentCommitError::RequestNotCurrent.into(),
            ));
        }
        let permit = navigation.issue_commit_permit();
        let native = match expected {
            Some(_) => {
                let page = conn
                    .page_target_mut_for_identity(target)
                    .and_then(|host| host.runtime_slot.loaded_page_mut())
                    .context(NoDocumentLoaded)
                    .map_err(RendererPageReplacementError::document_preserved)?;
                NativeDocumentCommit::Replacement(navigation.start_page_replacement(
                    permit,
                    page,
                    configuration,
                )?)
            }
            None => NativeDocumentCommit::New(Box::pin(
                navigation
                    .start_new_document_commit(permit, configuration)
                    .map_err(RendererPageReplacementError::document_preserved)?,
            )),
        };
        // Both variants synchronously enqueue their exact renderer commit.
        // A later task poll cannot move this admission behind another command.
        Ok((navigation, native))
    }

    fn adopt_prepared_document_commit(
        self,
        target: &PageTargetIdentity,
        token: &DocumentNavigationToken,
        expected: &StablePageNavigationCommitTarget,
        transaction_slot: &AttachmentTransaction,
        completed: CompletedDocumentPageReplacement,
    ) -> Result<moli_core::runtime::CommittedDocumentPageReplacement, RendererPageReplacementError>
    {
        let conn = self.connection;
        let transaction = transaction_slot.borrow();
        let transaction = transaction.attachment.as_ref().ok_or_else(|| {
            RendererPageReplacementError::document_unavailable(
                PreparedDocumentCommitError::MissingAttachmentTransaction.into(),
            )
        })?;
        if !conn.accepts_pending_document_navigation(target, token)
            || conn.target_page_residence_identity(target).as_ref() != Some(&expected.target_page)
            || conn
                .page_target_for_identity(target)
                .and_then(|host| host.runtime_slot.loaded_page())
                .map(crate::conn::RendererPageResidenceIdentity::from_page)
                != Some(expected.renderer_page)
            || conn.current_renderer_agent_attachment_id_for_target(target)
                != Some(transaction.current().id())
        {
            return Err(RendererPageReplacementError::document_unavailable(
                PreparedDocumentCommitError::SupersededBeforeAdoption.into(),
            ));
        }
        let page = conn
            .page_target_mut_for_identity(target)
            .and_then(|host| host.runtime_slot.loaded_page_mut())
            .context(NoDocumentLoaded)
            .map_err(RendererPageReplacementError::document_unavailable)?;
        completed.adopt(page)
    }
}

async fn commit_prepared_document(
    driver: &mut ProtocolWorkflowDriver,
    navigation_state: NavigationDispatchState,
    token: DocumentNavigationToken,
    navigation: ResponseCommitReady,
    transaction: AttachmentTransaction,
) -> Result<LoadedNavigation<CommittedNavigationPage>, RendererPageReplacementError> {
    let target = navigation_state.target_owner.clone();
    let admission_token = token.clone();
    let admission_transaction = transaction.clone();
    let (navigation, native) = driver
        .with_state(move |state| {
            state.start_prepared_document_commit(
                &navigation_state,
                &admission_token,
                navigation,
                &admission_transaction,
            )
        })
        .map_err(RendererPageReplacementError::document_preserved)??;
    match native {
        NativeDocumentCommit::New(pending) => {
            let built = pending
                .await
                .map_err(RendererPageReplacementError::document_preserved)?;
            navigation
                .finish_committed_document(
                    CommittedNavigationPage::Created(Box::new(built.page)),
                    built.pending_download,
                    built.page_creation_diagnostics,
                    built.page_creation_artifacts,
                )
                .await
                .map_err(RendererPageReplacementError::document_unavailable)
        }
        NativeDocumentCommit::Replacement(pending) => {
            let completed = pending.wait().await?;
            let expected = navigation
                .stable_page_target()
                .expect("replacement commit retains its exact Page")
                .clone();
            let adoption_target = expected.clone();
            let committed = driver
                .with_state(move |state| {
                    state.adopt_prepared_document_commit(
                        &target,
                        &token,
                        &adoption_target,
                        &transaction,
                        completed,
                    )
                })
                .map_err(RendererPageReplacementError::document_unavailable)??;
            navigation
                .finish_committed_document(
                    CommittedNavigationPage::Replaced(expected),
                    committed.pending_download,
                    committed.page_creation_diagnostics,
                    committed.page_creation_artifacts,
                )
                .await
                .map_err(RendererPageReplacementError::document_unavailable)
        }
    }
}

impl CdpConnection {
    pub(crate) fn start_background_prepared_navigation_commit(
        &mut self,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
        navigation: ResponseCommitReady,
    ) {
        if self
            .page_target_for_identity(&state.target_owner)
            .is_some_and(|host| host.runtime_slot.has_supervised_background_navigation())
        {
            // The original transaction owns the sole terminal result. A
            // duplicate prepared response must not replace or cancel its task.
            return;
        }
        let access = self.protocol_state_access();
        let sender = self
            .background_navigation_completion_sender(&state.target_owner)
            .expect("background navigation retains its completion channel");
        let commit = PreparedDocumentCommitState::new();
        let wait_commit = commit.clone();
        let wait_state = state.clone();
        let wait_token = token.clone();
        let task_token = token.clone();
        let target = state.target_owner.clone();
        let task = spawn_owned_protocol_wait(
            async move {
                wait_commit
                    .commit(access, wait_token, &wait_state, navigation)
                    .await
            },
            move |result| {
                let completion = match result {
                    Ok(navigation) => commit.complete(token, state, navigation),
                    Err(failure) => commit.fail(token, state, anyhow::Error::new(failure)),
                };
                let _ = sender.send(BackgroundNavigationCompletion::PreparedDocument(Box::new(
                    completion,
                )));
            },
        );
        if let Some(host) = self.page_target_mut_for_identity(&target) {
            host.runtime_slot
                .supervise_background_navigation(&task_token, task);
        }
    }
}
