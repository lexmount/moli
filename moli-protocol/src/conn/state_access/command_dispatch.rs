use anyhow::Result;
use moli_page_types::RendererInspectorResponseDelivery;
use moli_protocol_cdp::CdpCommandParseError;

use super::{ProtocolWorkflowDriver, ProtocolWorkflowState};
use crate::conn::{
    CdpCommandTaskStep, CdpConnection, CdpRendererOwnerTurnOutcome, CommandDispatchContext,
    CommandFailureCleanup, CommandOwnerScope, CommandResponseFlushContext, CommandWorkflowContext,
    CommandWorkflowFailureCleanup, CompletedCdpCommandDispatch, CompletedCommandWorkflow,
    ParsedCdpCommand, PendingCdpCommandDispatch, PreparedCommandWorkflow, ProtocolStateHandle,
    command_workflow::CommandWorkflowContextReturn,
};
use crate::domains::command_output::CommandOutputPlan;

/// Shared receipt for one installation, resolved at its output delivery turn.
#[derive(Debug, Clone)]
pub struct EventSourceInstallation(tokio::sync::watch::Receiver<Option<bool>>);

impl PartialEq for EventSourceInstallation {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Eq for EventSourceInstallation {}

impl EventSourceInstallation {
    pub fn result(&self) -> Option<bool> {
        let result = *self.0.borrow();
        result.or_else(|| self.0.has_changed().is_err().then_some(false))
    }

    pub async fn wait(mut self) {
        let _ = self.0.wait_for(Option::is_some).await;
    }
}

#[derive(Debug, thiserror::Error)]
enum DeferredProtocolReplyError {
    #[error("RuntimeDeferredInspectorReplyMissingCommandId")]
    MissingCommandId,
    #[error("RuntimeDeferredInspectorReplyMissingRendererResponse")]
    MissingResponse,
    #[error("RuntimeDeferredInspectorResponseCanceled")]
    Cancelled,
}

/// A command admitted in its original state turn. Its renderer call is already
/// registered before an asynchronous task can be polled or a peer can run.
pub(crate) struct PreparedProtocolCommand {
    pending: Option<PendingCdpCommandDispatch>,
    context: CommandWorkflowContext,
    recovery: CommandWorkflowContextReturn,
    owner: CommandOwnerScope,
    runtime_host: Option<crate::conn::ProtocolPageHostScope>,
    private_completion_reply: Option<u64>,
}

impl PreparedProtocolCommand {
    pub(crate) fn for_automation_navigation(
        conn: &mut CdpConnection,
        command: crate::automation::AutomationCommand,
        id: u64,
        background_id: Option<u64>,
        flush: CommandResponseFlushContext,
    ) -> Result<
        (Self, crate::domains::page::AutomationNavigationResult),
        crate::automation::DevToolsError,
    > {
        let (step, result) =
            crate::domains::page::prepare_automation_navigation(conn, command, background_id)?;
        let owner = result.owner().clone();
        let mut prepared = Self::prepare(
            conn,
            owner.clone(),
            Some(id),
            owner.session_id().map(str::to_owned),
            flush,
            move |conn, context| match step {
                crate::domains::page::PageCommandTaskStep::Pending(pending) => {
                    conn.pending_page_command_step(pending.with_command_id(id), context)
                }
                crate::domains::page::PageCommandTaskStep::Complete(mut plan) => {
                    // The original source response may belong to Fetch/auth or
                    // an ACKed background navigation. Only this private adapter
                    // command finishes here; its id never becomes that source id.
                    if plan.command_status().is_none() {
                        plan.push_success();
                    }
                    conn.complete_with_output_plan(context, plan, Some(id), owner.session_id())
                }
            },
        );
        prepared.runtime_host = Some(result.host());
        prepared.private_completion_reply = Some(id);
        Ok((prepared, result))
    }

    pub(crate) fn for_automation_command(
        conn: &mut CdpConnection,
        command: crate::automation::AutomationCommand,
        id: u64,
        flush: CommandResponseFlushContext,
    ) -> Result<Self, crate::automation::DevToolsError> {
        let lifecycle = matches!(
            &command,
            crate::automation::AutomationCommand::CloseTarget(_)
                | crate::automation::AutomationCommand::RemoveBrowserContext(_)
        );
        let owner = match &command {
            crate::automation::AutomationCommand::CloseTarget(command) => conn
                .target_session_route_for_target_id(command.target_id.as_str())
                .map(CommandOwnerScope::for_route)
                .unwrap_or_else(|| CommandOwnerScope::capture(conn, None)),
            crate::automation::AutomationCommand::RemoveBrowserContext(_) => conn
                .command_owner_scope_for_devtools_context(command.context())
                .unwrap_or_else(|| CommandOwnerScope::capture(conn, None)),
            _ => crate::domains::fetch::fetch_automation_command_owner(conn, &command)?,
        };
        let host = crate::conn::ProtocolPageHostScope::capture(conn, &owner).ok();
        let mut prepared = Self::prepare(
            conn,
            host.as_ref()
                .map(|host| host.owner().clone())
                .unwrap_or_else(|| owner.clone()),
            Some(id),
            owner.session_id().map(str::to_owned),
            flush,
            move |conn, context| {
                if lifecycle {
                    conn.start_automation_target_dispatch(command, id, context)
                } else {
                    conn.start_automation_fetch_dispatch(&owner, command, id, context)
                }
            },
        );
        // Projection may outlive its Document, but must not follow a recreated
        // host or a reused session binding. Domains retain their request and
        // retirement authority inside the original command context.
        prepared.runtime_host = host;
        Ok(prepared)
    }

    fn for_runtime_script(
        conn: &mut CdpConnection,
        owner: CommandOwnerScope,
        command: crate::automation::AutomationCommand,
        params: serde_json::Value,
        id: u64,
        cleanup_group: Option<String>,
        flush: CommandResponseFlushContext,
    ) -> (Self, Option<crate::conn::RuntimeHelperIdentity>) {
        let session = owner.session_id().map(str::to_owned);
        let identity_owner = owner.clone();
        let runtime_host = crate::conn::ProtocolPageHostScope::capture(conn, &owner).ok();
        let mut prepared = Self::prepare(
            conn,
            owner.clone(),
            Some(id),
            session,
            flush,
            move |conn, context| {
                conn.start_runtime_script_dispatch_for_owner(
                    owner,
                    command,
                    params,
                    id,
                    cleanup_group,
                    context,
                )
            },
        );
        prepared.runtime_host = runtime_host;
        let identity =
            crate::conn::RuntimeHelperIdentity::capture_script(conn, &identity_owner, id);
        (prepared, identity)
    }
    pub(crate) fn new(
        conn: &mut CdpConnection,
        command: Result<ParsedCdpCommand, CdpCommandParseError>,
        delivery: Option<RendererInspectorResponseDelivery>,
        response_flush: CommandResponseFlushContext,
    ) -> Self {
        let command_id = match command.as_ref() {
            Ok(command) => Some(command.request().id()),
            Err(error) => error.command_id(),
        };
        let session_id = command
            .as_ref()
            .ok()
            .and_then(ParsedCdpCommand::command_output_session_id)
            .map(str::to_owned);
        let owner = CommandOwnerScope::capture(conn, session_id.as_deref());
        Self::prepare(
            conn,
            owner,
            command_id,
            session_id,
            response_flush,
            move |conn, context| {
                if let Some(delivery) = delivery {
                    context.set_terminal_response_delivery_override(delivery);
                }
                match command.as_ref() {
                    Ok(command) => {
                        conn.start_parsed_command_dispatch_with_context(command, context)
                    }
                    Err(error) => conn.complete_with_output_plan(
                        context,
                        CommandOutputPlan::error_without_session(
                            error.response_code(),
                            error.response_message(),
                        ),
                        error.command_id(),
                        None,
                    ),
                }
            },
        )
    }

    pub(crate) fn for_runtime_listener(
        conn: &mut CdpConnection,
        owner: CommandOwnerScope,
        enabled: bool,
        response_flush: CommandResponseFlushContext,
    ) -> Self {
        let session_id = owner.session_id().map(str::to_owned);
        Self::prepare(
            conn,
            owner.clone(),
            Some(0),
            session_id,
            response_flush,
            move |conn, context| {
                conn.start_runtime_listener_dispatch_for_owner(owner, enabled, context)
            },
        )
    }

    fn prepare(
        conn: &mut CdpConnection,
        owner: CommandOwnerScope,
        command_id: Option<u64>,
        session_id: Option<String>,
        response_flush: CommandResponseFlushContext,
        start: impl FnOnce(&mut CdpConnection, &mut CommandDispatchContext) -> CdpCommandTaskStep,
    ) -> Self {
        let mut dispatch = CommandDispatchContext::new(response_flush);
        let (mut context, recovery) =
            CommandWorkflowContext::take_from(&mut dispatch, command_id, session_id.clone());
        let admitted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            start(conn, context.context_mut())
        }));
        let step = match admitted {
            Ok(step) => step,
            Err(_) => {
                let response =
                    CommandOutputPlan::error(-32000, crate::OwnedProtocolWaitFailure::Panicked);
                match context.context_mut().take_command_failure_cleanup() {
                    Some(cleanup) => conn.recover_command_output_cleanup(
                        cleanup,
                        response,
                        command_id,
                        session_id.as_deref(),
                        context.context_mut(),
                    ),
                    None => conn.complete_with_output_plan(
                        context.context_mut(),
                        response,
                        command_id,
                        session_id.as_deref(),
                    ),
                }
            }
        };
        Self {
            pending: retain_step(conn, &mut context, step, None),
            context,
            recovery,
            owner,
            runtime_host: None,
            private_completion_reply: None,
        }
    }

    pub(crate) fn into_workflow(self, access: ProtocolStateHandle) -> PreparedCommandWorkflow {
        let recovery = self.recovery_scope();
        let owner = self.output_owner();
        let wait_lifetime = self.wait_lifetime();
        let failure_access = access.clone();
        PreparedCommandWorkflow::new(move |mut context| async move {
            let result = self
                .run_retaining_output(&mut ProtocolWorkflowDriver::new(access), &mut context)
                .await;
            match result {
                Ok(()) => context.complete(CommandOutputPlan::default()),
                Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
            }
        })
        .cancel_on_waiter_drop()
        .with_wait_lifetime(wait_lifetime)
        .with_failure_cleanup(move |response| {
            recover_owned_command(failure_access, recovery, owner, response)
        })
    }

    async fn run_retaining_output(
        self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        let completed = Box::pin(self.run_using(driver)).await?;
        context.with_state(driver, move |state, context| {
            state.retain_protocol_command(completed, context);
        })
    }

    pub(crate) fn runtime_host_scope(&self) -> Option<crate::conn::ProtocolPageHostScope> {
        self.runtime_host.clone()
    }

    pub(crate) fn recovery_scope(&self) -> CommandWorkflowContextReturn {
        self.recovery.clone()
    }

    pub(crate) fn output_owner(&self) -> CommandOwnerScope {
        self.owner.clone()
    }

    pub(crate) fn wait_lifetime(&self) -> Option<crate::conn::CommandWaitLifetime> {
        self.pending
            .as_ref()
            .and_then(PendingCdpCommandDispatch::wait_lifetime)
    }

    pub(crate) fn recover(
        conn: &mut CdpConnection,
        recovery: CommandWorkflowContextReturn,
        owner: CommandOwnerScope,
        response: CommandOutputPlan,
        response_flush: CommandResponseFlushContext,
    ) -> Self {
        let command_id = recovery.command_id();
        let session_id = recovery.session_id().map(str::to_owned);
        let mut dispatch = CommandDispatchContext::new(response_flush);
        let (mut context, scope) =
            CommandWorkflowContext::take_from(&mut dispatch, command_id, session_id.clone());
        let step = conn.recover_command_output_cleanup(
            CommandFailureCleanup::Workflow(recovery),
            response,
            command_id,
            session_id.as_deref(),
            context.context_mut(),
        );
        Self {
            pending: retain_step(conn, &mut context, step, None),
            context,
            recovery: scope,
            owner,
            runtime_host: None,
            private_completion_reply: None,
        }
    }

    pub(crate) async fn run_using(
        mut self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> Result<CompletedCommandWorkflow> {
        while let Some(mut pending) = self.pending.take() {
            if pending.waits_for_scheduler_deferred_inspector_reply() {
                self.context
                    .context_mut()
                    .protocol_events_mut()
                    .extend(pending.take_scheduler_deferred_inspector_reply_events());
                let command_id = pending
                    .command_id()
                    .ok_or(DeferredProtocolReplyError::MissingCommandId)?;
                let session_id = pending.session_id().map(str::to_owned);
                let response = pending
                    .take_scheduler_deferred_inspector_reply_receiver()
                    .ok_or(DeferredProtocolReplyError::MissingResponse)?
                    .await
                    .map_err(|error| {
                        anyhow::Error::new(error).context(DeferredProtocolReplyError::Cancelled)
                    });
                self.pending = driver.complete_deferred_protocol_command(
                    pending,
                    crate::conn::RuntimeInspectorResponseReady::new(
                        command_id,
                        session_id.as_deref(),
                        response,
                    ),
                    &mut self.context,
                    self.runtime_host.clone(),
                    self.private_completion_reply,
                )?;
            } else {
                let completed = Box::pin(pending.wait()).await;
                self.pending = driver.complete_protocol_command(
                    completed,
                    &mut self.context,
                    self.runtime_host.clone(),
                    self.private_completion_reply,
                )?;
            }
        }
        let owner = self.owner;
        let host = self.runtime_host;
        self.context.with_state(driver, move |state, context| {
            if host
                .as_ref()
                .is_some_and(|host| !host.is_current(state.connection))
            {
                return;
            }
            crate::domains::activity::project_protocol_local_command_outputs(
                state.connection,
                &owner,
                context.context_mut(),
            );
        })?;
        Ok(self.context.complete(CommandOutputPlan::default()))
    }
}

fn recover_owned_command(
    access: ProtocolStateHandle,
    recovery: CommandWorkflowContextReturn,
    owner: CommandOwnerScope,
    response: CommandOutputPlan,
) -> PreparedCommandWorkflow {
    PreparedCommandWorkflow::new(move |mut context| async move {
        let mut driver = ProtocolWorkflowDriver::new(access.clone());
        let prepared = context.with_state(&mut driver, move |state, context| {
            let prepared = state.recover_protocol_command(
                recovery,
                owner,
                response,
                context.context_mut().response_flush().clone(),
            );
            let recovery = prepared.recovery_scope();
            let owner = prepared.output_owner();
            context.context_mut().register_command_failure_cleanup(
                CommandFailureCleanup::Continuation(CommandWorkflowFailureCleanup::new(
                    move |response| recover_owned_command(access, recovery, owner, response),
                )),
            );
            prepared
        });
        let result: Result<()> = async {
            prepared?
                .run_retaining_output(&mut driver, &mut context)
                .await
        }
        .await;
        match result {
            Ok(()) => context.complete(CommandOutputPlan::default()),
            Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
        }
    })
}

fn recover_runtime_subcommand(
    access: ProtocolStateHandle,
    recovery: CommandWorkflowContextReturn,
    owner: CommandOwnerScope,
    response: CommandOutputPlan,
    id: u64,
    identity: Option<crate::conn::RuntimeHelperIdentity>,
) -> PreparedCommandWorkflow {
    PreparedCommandWorkflow::new(move |mut context| async move {
        let mut driver = ProtocolWorkflowDriver::new(access.clone());
        let prepared = context.with_state(&mut driver, move |state, context| {
            if let Some(identity) = identity.as_ref() {
                identity.cancel_script(state.connection);
            }
            let runtime_host = identity
                .as_ref()
                .map(crate::conn::RuntimeHelperIdentity::host_scope);
            let mut prepared = state.recover_protocol_command(
                recovery,
                owner,
                response,
                context.context_mut().response_flush().clone(),
            );
            prepared.runtime_host = runtime_host;
            let recovery = prepared.recovery_scope();
            let owner = prepared.output_owner();
            context.context_mut().register_command_failure_cleanup(
                CommandFailureCleanup::Continuation(CommandWorkflowFailureCleanup::new(
                    move |response| {
                        recover_runtime_subcommand(access, recovery, owner, response, id, identity)
                    },
                )),
            );
            prepared
        });
        let result: Result<()> = async {
            let completed = prepared?.run_using(&mut driver).await?;
            context.with_state(&mut driver, move |state, context| {
                state.finish_protocol_subcommand(completed, id, context);
            })
        }
        .await;
        match result {
            Ok(()) => context.complete(CommandOutputPlan::default()),
            Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
        }
    })
}

fn register_runtime_script_recovery(
    conn: &CdpConnection,
    context: &mut CommandWorkflowContext,
    prepared: &PreparedProtocolCommand,
    id: u64,
    identity: Option<crate::conn::RuntimeHelperIdentity>,
) {
    {
        let access = conn.protocol_state_access();
        let recovery = prepared.recovery_scope();
        let owner = prepared.output_owner();
        context.context_mut().register_command_failure_cleanup(
            CommandFailureCleanup::Continuation(CommandWorkflowFailureCleanup::new(
                move |response| {
                    recover_runtime_subcommand(access, recovery, owner, response, id, identity)
                },
            )),
        );
    }
}

fn retain_step(
    conn: &mut CdpConnection,
    context: &mut CommandWorkflowContext,
    step: CdpCommandTaskStep,
    private_reply: Option<u64>,
) -> Option<PendingCdpCommandDispatch> {
    match step {
        CdpCommandTaskStep::Pending(mut pending) => {
            // This nested wait belongs to the current workflow, while the
            // concrete owner work admitted alongside it still belongs to the
            // connection's scheduler. Never drop that work with the waiter.
            conn.extend_scheduler_events(pending.take_scheduler_events());
            Some(*pending)
        }
        CdpCommandTaskStep::Complete(outcome) => {
            let (events, after, boundary, post_response, scheduler_events, predecessor) =
                outcome.into_renderer_owner_turn_parts();
            let missing_private_reply = private_reply.filter(|id| {
                !events
                    .iter()
                    .chain(&after)
                    .chain(&post_response)
                    .any(|event| {
                        event.protocol_message_id() == Some(*id)
                            && (event.command_response_payload_ref().is_some()
                                || event.protocol_message().is_some_and(|message| {
                                    message.get("result").is_some()
                                        || message.get("error").is_some()
                                }))
                    })
            });
            let mut output = CommandOutputPlan::default();
            output.extend_background_events(events);
            if let Some(boundary) = boundary {
                output.insert_renderer_output_boundary(boundary);
            } else {
                assert!(
                    after.is_empty(),
                    "post-renderer output requires its boundary"
                );
            }
            output.extend_background_events(after);
            output.extend_background_events(post_response);
            if let Some(id) = missing_private_reply {
                // Domain work may finish after handing its source response to
                // Fetch/auth or an ACKed background navigation. This private
                // adapter terminal settles only the task owner; the typed
                // domain result still decides whether the source is ready.
                output.push_background_event(
                    crate::conn::BackgroundProtocolEvent::command_success(
                        Some(id),
                        None,
                        serde_json::json!({}),
                    ),
                );
            }
            output.extend_renderer_output_dependencies(predecessor);
            // Cancellation and recovery must preserve the accepted terminal
            // and its exact renderer output fence.
            context.retain_finalized_command(output);
            conn.extend_scheduler_events(scheduler_events);
            None
        }
    }
}

impl ProtocolWorkflowDriver {
    fn complete_deferred_protocol_command(
        &mut self,
        mut pending: PendingCdpCommandDispatch,
        response: crate::conn::RuntimeInspectorResponseReady,
        context: &mut CommandWorkflowContext,
        host: Option<crate::conn::ProtocolPageHostScope>,
        private_reply: Option<u64>,
    ) -> Result<Option<PendingCdpCommandDispatch>> {
        context.with_state(self, move |state, context| {
            anyhow::ensure!(
                host.as_ref()
                    .is_none_or(|host| host.is_current(state.connection)),
                crate::conn::NoDocumentLoaded
            );
            pending.route_scheduler_deferred_inspector_response(state.connection, response);
            let completed = pending.complete_scheduler_deferred_inspector_reply(state.connection);
            Ok(complete_ready_step(
                state.connection,
                completed,
                context,
                private_reply,
            ))
        })?
    }

    fn complete_protocol_command(
        &mut self,
        completed: CompletedCdpCommandDispatch,
        context: &mut CommandWorkflowContext,
        host: Option<crate::conn::ProtocolPageHostScope>,
        private_reply: Option<u64>,
    ) -> Result<Option<PendingCdpCommandDispatch>> {
        let guard_native = completed.is_runtime_command();
        if host.is_some()
            && let Some(fence) = completed.runtime_output_predecessor()
        {
            context.context_mut().set_renderer_output_predecessor(fence);
        }

        context.with_state(self, move |state, context| {
            anyhow::ensure!(
                !guard_native
                    || host
                        .as_ref()
                        .is_none_or(|host| host.is_current(state.connection)),
                crate::conn::NoDocumentLoaded
            );
            Ok(complete_ready_step(
                state.connection,
                completed,
                context,
                private_reply,
            ))
        })?
    }
}

fn complete_ready_step(
    conn: &mut CdpConnection,
    completed: CompletedCdpCommandDispatch,
    context: &mut CommandWorkflowContext,
    private_reply: Option<u64>,
) -> Option<PendingCdpCommandDispatch> {
    let step = conn.complete_command_dispatch_with_context(completed, context.context_mut());
    retain_step(conn, context, step, private_reply)
}

impl CdpConnection {
    /// Admit an adapter-internal command before its owned task can be polled.
    /// The caller retains the ordinary command context for cancellation recovery.
    pub fn start_internal_protocol_command_with_context(
        &mut self,
        raw: &str,
        context: &mut CommandDispatchContext,
    ) -> CdpCommandTaskStep {
        let access = self.protocol_state_access();
        let command = PreparedProtocolCommand::new(
            self,
            ParsedCdpCommand::parse_str(raw.to_owned()),
            Some(RendererInspectorResponseDelivery::AdapterReply),
            context.response_flush().clone(),
        );
        self.start_command_workflow(command.into_workflow(access), None, None, context)
    }
}

impl ProtocolWorkflowState<'_> {
    pub(crate) fn prepare_runtime_script(
        self,
        owner: CommandOwnerScope,
        command: crate::automation::AutomationCommand,
        params: serde_json::Value,
        id: u64,
        cleanup_group: Option<String>,
        listeners: Vec<(
            crate::conn::BidiChannelObjectGroupLease,
            crate::conn::PendingBidiChannelListener,
        )>,
        context: &mut CommandWorkflowContext,
    ) -> (
        PreparedProtocolCommand,
        Option<crate::conn::RuntimeHelperIdentity>,
    ) {
        let (prepared, identity) = PreparedProtocolCommand::for_runtime_script(
            self.connection,
            owner,
            command,
            params,
            id,
            cleanup_group,
            context.context_mut().response_flush().clone(),
        );
        // Proxy resources remain owned by this command until author-script
        // admission. Publishing listeners in the same finite turn closes the
        // cancellation gap between materializing arguments and using them.
        if identity.is_some() {
            for (lease, listener) in listeners {
                lease.publish_listener(self.connection, listener);
            }
        }
        register_runtime_script_recovery(self.connection, context, &prepared, id, identity.clone());
        (prepared, identity)
    }

    pub(crate) fn recover_runtime_script(
        self,
        recovery: CommandWorkflowContextReturn,
        owner: CommandOwnerScope,
        identity: Option<crate::conn::RuntimeHelperIdentity>,
        host: Option<crate::conn::ProtocolPageHostScope>,
        response: CommandOutputPlan,
        context: &mut CommandWorkflowContext,
    ) -> PreparedProtocolCommand {
        let id = recovery
            .command_id()
            .expect("a Runtime subcommand has an internal id");
        context.context_mut().take_command_failure_cleanup();
        if let Some(identity) = identity.as_ref() {
            identity.cancel_script(self.connection);
        }
        let mut prepared = PreparedProtocolCommand::recover(
            self.connection,
            recovery,
            owner,
            response,
            context.context_mut().response_flush().clone(),
        );
        prepared.runtime_host = host;
        register_runtime_script_recovery(self.connection, context, &prepared, id, identity);
        prepared
    }

    pub(crate) fn finish_protocol_subcommand(
        self,
        completed: CompletedCommandWorkflow,
        id: u64,
        context: &mut CommandWorkflowContext,
    ) -> Option<serde_json::Value> {
        let outcome = finish_command(self.connection, completed);
        let (events, after, boundary, post, scheduler, predecessor) =
            outcome.into_renderer_owner_turn_parts();
        let mut response = None;
        let mut output = CommandOutputPlan::default();
        for event in events {
            if event.protocol_message_id() == Some(id) {
                assert!(
                    response.is_none(),
                    "one Runtime subcommand has one terminal"
                );
                response = Some(event.into_parts().0);
            } else {
                output.push_background_event(event);
            }
        }
        if let Some(boundary) = boundary {
            output.insert_renderer_output_boundary(boundary);
        } else {
            assert!(
                after.is_empty(),
                "renderer tail retains its concrete boundary"
            );
        }
        output.extend_background_events(after);
        output.extend_background_events(post);
        output.extend_renderer_output_dependencies(predecessor);
        context.retain_output(output);
        context.context_mut().take_command_failure_cleanup();
        self.connection.extend_scheduler_events(scheduler);
        response
    }
    pub fn start_internal_protocol_command_with_context(
        self,
        raw: &str,
        context: &mut CommandDispatchContext,
    ) -> CdpCommandTaskStep {
        self.connection
            .start_internal_protocol_command_with_context(raw, context)
    }

    pub fn publish_runtime_listener_for_target(self, target_id: &str) -> bool {
        self.connection
            .publish_runtime_listener_for_target(target_id)
    }

    pub fn publish_bidi_runtime_listener(
        mut self,
        target_id: Option<&str>,
    ) -> Option<EventSourceInstallation> {
        let command = match target_id {
            Some(target) => self.connection.prepare_runtime_listener_for_target(
                target,
                true,
                Default::default(),
            )?,
            None => self.prepare_internal_bidi_hook("Runtime.enable"),
        };
        Some(self.publish_bidi_event_source_hook(command, target_id))
    }

    pub fn publish_bidi_root_network_listener(mut self) -> EventSourceInstallation {
        let command = self.prepare_internal_bidi_hook("Network.enable");
        self.publish_bidi_event_source_hook(command, None)
    }

    fn prepare_internal_bidi_hook(&mut self, method: &'static str) -> PreparedProtocolCommand {
        let id = self.connection.next_internal_runtime_command_id();
        let message = serde_json::json!({"id": id, "method": method, "params": {}});
        PreparedProtocolCommand::new(
            self.connection,
            ParsedCdpCommand::parse_value(message),
            Some(RendererInspectorResponseDelivery::AdapterReply),
            Default::default(),
        )
    }

    fn publish_bidi_event_source_hook(
        self,
        command: PreparedProtocolCommand,
        target_id: Option<&str>,
    ) -> EventSourceInstallation {
        let (done, receipt) = tokio::sync::watch::channel(None);
        let workflow = command.into_workflow(self.connection.protocol_state_access());
        crate::conn::PendingProtocolSchedulerWork::publish_workflow_with_completion(
            self.connection,
            workflow,
            target_id.map(str::to_owned),
            move |succeeded| {
                let _ = done.send(Some(succeeded));
            },
        );
        EventSourceInstallation(receipt)
    }

    pub fn publish_bidi_realm_inventory(
        self,
        context: crate::automation::AutomationContext,
    ) -> tokio::sync::oneshot::Receiver<Vec<crate::automation::RuntimeExecutionContextEvent>> {
        use crate::automation::{AutomationCommand, AutomationResult, DevToolsGetRealmsCommand};
        let (done, receipt) = tokio::sync::oneshot::channel();
        let result = crate::conn::AutomationCommandResult::default();
        let id = self.connection.next_internal_runtime_command_id();
        let workflow = crate::domains::runtime::prepare_automation_runtime_workflow(
            self.connection,
            AutomationCommand::GetRealms(DevToolsGetRealmsCommand {
                context,
                realm_type: None,
            }),
            self.connection.protocol_state_access(),
            id,
            result.clone(),
        );
        crate::conn::PendingProtocolSchedulerWork::publish_workflow_with_completion(
            self.connection,
            workflow,
            None,
            move |_| {
                let realms = match result.take() {
                    Some(Ok(AutomationResult::Realms(result))) => result.realms,
                    _ => Vec::new(),
                };
                let _ = done.send(realms);
            },
        );
        receipt
    }

    pub fn start_runtime_listener_for_target_with_context(
        self,
        target_id: &str,
        enabled: bool,
        context: &mut CommandDispatchContext,
    ) -> Option<CdpCommandTaskStep> {
        self.connection
            .start_runtime_listener_for_target_with_context(target_id, enabled, context)
    }

    fn retain_protocol_command(
        self,
        completed: CompletedCommandWorkflow,
        context: &mut CommandWorkflowContext,
    ) {
        let outcome = finish_command(self.connection, completed);
        let (events, after, boundary, post_response, scheduler, predecessor) =
            outcome.into_renderer_owner_turn_parts();
        let mut output = CommandOutputPlan::default();
        output.extend_background_events(events);
        if let Some(boundary) = boundary {
            output.insert_renderer_output_boundary(boundary);
        } else {
            assert!(
                after.is_empty(),
                "post-renderer output requires its boundary"
            );
        }
        output.extend_background_events(after);
        output.extend_background_events(post_response);
        output.extend_renderer_output_dependencies(predecessor);
        self.connection.extend_scheduler_events(scheduler);
        context.retain_finalized_command(output);
        context.context_mut().take_command_failure_cleanup();
    }

    pub(crate) fn finish_target_message(
        self,
        completed: CompletedCommandWorkflow,
        session_id: Option<String>,
        strip_implicit_session: bool,
        response: CommandOutputPlan,
        context: &mut CommandWorkflowContext,
    ) {
        let outcome = finish_command(self.connection, completed);
        let output = crate::domains::target::retain_target_message_output(
            self.connection,
            outcome,
            session_id,
            strip_implicit_session,
            response,
        );
        context.retain_terminal(output);
        // The inner command and its cleanup are consumed in this operation.
        // Losing its ready reply must not try to recover that consumed scope.
        context.context_mut().take_command_failure_cleanup();
    }

    pub(crate) fn recover_protocol_command(
        self,
        recovery: CommandWorkflowContextReturn,
        owner: CommandOwnerScope,
        response: CommandOutputPlan,
        response_flush: CommandResponseFlushContext,
    ) -> PreparedProtocolCommand {
        PreparedProtocolCommand::recover(self.connection, recovery, owner, response, response_flush)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn finish_protocol_command(
        self,
        completed: CompletedCommandWorkflow,
    ) -> CdpRendererOwnerTurnOutcome {
        finish_command(self.connection, completed)
    }
}

fn finish_command(
    connection: &mut CdpConnection,
    completed: CompletedCommandWorkflow,
) -> CdpRendererOwnerTurnOutcome {
    let command_id = completed.command_id;
    let session_id = completed.session_id.clone();
    let mut context = CommandDispatchContext::default();
    let output = completed.finish(connection, &mut context);
    let CdpCommandTaskStep::Complete(outcome) = connection.complete_with_output_plan(
        &mut context,
        output,
        command_id,
        session_id.as_deref(),
    ) else {
        unreachable!("a completed command has no external wait");
    };
    outcome
}
