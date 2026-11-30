use anyhow::Result;
use moli_core::RendererDevToolsPageCommand;
use moli_core::page::{CompletedResourceCommand, PendingResourceCommand};

use super::state::PreparedSubresourceCorrelation;
use crate::automation::DevToolsNetworkInterceptId;
use crate::conn::{
    CdpConnection, CommandOwnerScope, PendingSubresourceFetchRequest, ProtocolWorkflowDriver,
    TargetRootDocumentProtocolAttachmentIdentity,
};

pub(super) enum SubresourceResponseInterception {
    None,
    Matched(Vec<DevToolsNetworkInterceptId>),
    Candidate,
}

pub(crate) struct PreparedSubresourceAutoContinue {
    owner: CommandOwnerScope,
    residence: crate::conn::PendingSubresourceFetchResidence,
    command: moli_core::RendererPageCommand,
    correlation: PreparedSubresourceCorrelation,
    binding: Option<TargetRootDocumentProtocolAttachmentIdentity>,
}

impl PreparedSubresourceAutoContinue {
    pub(super) fn prepare(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        request_id: Option<String>,
        request: PendingSubresourceFetchRequest,
        handle_auth_requests: bool,
        response: SubresourceResponseInterception,
    ) -> Option<Self> {
        let binding = if let Some(target) = request.document_command_target() {
            Some(conn.target_root_document_output_identity_for_owner(owner, target.document())?)
        } else if request.residence.native_pause().is_some() {
            None
        } else {
            return None;
        };
        let intercept_response = !matches!(response, SubresourceResponseInterception::None);
        let internal_id = request.internal_id;
        let residence = request.residence.clone();
        // The renderer may publish a continuation before its command reply is
        // consumed. Freeze its original correlation before native dispatch.
        let correlation = PreparedSubresourceCorrelation::prepare_automatic(
            conn, owner, request_id, request, response,
        )?;
        Some(Self {
            owner: owner.clone(),
            residence,
            command: moli_core::RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::ContinuePendingSubresourceFetch {
                    internal_id,
                    url: None,
                    method: None,
                    body: None,
                    headers: None,
                    intercept_response,
                    handle_auth_requests,
                },
            ),
            correlation,
            binding,
        })
    }

    pub(crate) fn start(
        self,
        conn: &mut CdpConnection,
    ) -> Option<(SubresourceAutoContinueCompletion, PendingResourceCommand)> {
        if !self.correlation.is_current(conn)
            || self.binding.as_ref().is_some_and(|binding| {
                !conn.target_root_document_output_identity_is_current(binding)
            })
        {
            self.correlation.rollback(conn);
            return None;
        }
        match conn.start_subresource_command(&self.owner, &self.residence, self.command) {
            Ok(pending) => Some((
                SubresourceAutoContinueCompletion {
                    correlation: self.correlation,
                    binding: self.binding,
                },
                pending,
            )),
            Err(error) => {
                self.correlation.rollback(conn);
                tracing::debug!(%error, "automatic subresource continuation could not start");
                None
            }
        }
    }

    pub(crate) fn publish(self, conn: &mut CdpConnection) {
        let access = conn.protocol_state_access();
        let workflow = crate::conn::PreparedCommandWorkflow::new(move |context| async move {
            let mut driver = ProtocolWorkflowDriver::new(access);
            match self.run(&mut driver).await {
                Ok(()) => {
                    context.complete(crate::domains::command_output::CommandOutputPlan::default())
                }
                Err(error) => context.fail(
                    crate::domains::command_output::CommandOutputPlan::error(-32000, error),
                ),
            }
        });
        crate::conn::PendingProtocolSchedulerWork::publish_workflow(conn, workflow, None, None);
    }

    async fn run(self, driver: &mut ProtocolWorkflowDriver) -> Result<()> {
        let Some((completion, pending)) =
            driver.with_state(move |state| state.start_automatic_subresource_continuation(self))?
        else {
            return Ok(());
        };
        let completed = pending.wait().await;
        driver.with_state(move |state| {
            state.finish_subresource_auto_continue(completion, completed);
        })
    }
}

impl std::fmt::Debug for PreparedSubresourceAutoContinue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedSubresourceAutoContinue")
            .field("correlation", &self.correlation)
            .finish_non_exhaustive()
    }
}

pub(crate) struct SubresourceAutoContinueCompletion {
    correlation: PreparedSubresourceCorrelation,
    binding: Option<TargetRootDocumentProtocolAttachmentIdentity>,
}

impl SubresourceAutoContinueCompletion {
    pub(crate) fn finish(
        self,
        conn: &mut CdpConnection,
        completed: Result<CompletedResourceCommand>,
    ) {
        if self
            .binding
            .as_ref()
            .is_some_and(|binding| !conn.target_root_document_output_identity_is_current(binding))
        {
            self.correlation.rollback(conn);
            return;
        }
        let result =
            completed.and_then(CompletedResourceCommand::into_subresource_continue_outcome);
        if let Err(error) = result {
            self.correlation.rollback(conn);
            tracing::debug!(%error, "automatic subresource continuation failed");
        }
    }
}
