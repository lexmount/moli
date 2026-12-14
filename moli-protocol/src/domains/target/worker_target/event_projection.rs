use anyhow::Result;

use super::super::session_disposal::{
    PreparedRemovedWorkerSession, SessionDisposalIdentity, SessionDisposalReservation,
};
use super::*;
use crate::conn::{CommandWorkflowContext, ProtocolWorkflowDriver, WorkerRuntimeScope};
use crate::domains::command_output::CommandOutputPlan;
use crate::domains::runtime::PreparedWorkerBindingReplay;

pub(crate) struct WorkerTargetOutputProjection {
    events: Vec<WorkerTargetLifecycleOutput>,
}

impl WorkerTargetOutputProjection {
    pub(crate) fn new(events: Vec<WorkerTargetLifecycleOutput>) -> Self {
        Self { events }
    }

    pub(in crate::domains) fn take(payloads: &mut ProtocolOutputPayloads) -> Option<Self> {
        payloads
            .target_mut()
            .and_then(TargetPreparedOutputSlot::take_worker_target_lifecycle_outputs)
            .map(Self::new)
    }

    pub(crate) fn project(
        self,
        conn: &mut CdpConnection,
        command: &mut crate::conn::CommandDispatchContext,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        let (mut context, _) = CommandWorkflowContext::take_from(command, None, None);
        let work = self.admit(conn, &mut context, source);
        for retirement in work {
            WorkerRetirementWork::publish(retirement, conn, source);
        }
        context.finish_projection(conn, command);
    }

    pub(crate) fn admit(
        self,
        conn: &mut CdpConnection,
        context: &mut CommandWorkflowContext,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> Vec<Vec<WorkerRetirementWork>> {
        let mut work = indexmap::IndexMap::<String, Vec<WorkerRetirementWork>>::new();
        for event in self.events {
            let terminating_target = match &event {
                WorkerTargetLifecycleOutput::DedicatedWorkerDestroyed { target_id, .. } => {
                    Some(target_id.as_str())
                }
                WorkerTargetLifecycleOutput::SharedWorkerDestroyed { target_delta } => {
                    Some(target_delta.target_id())
                }
                WorkerTargetLifecycleOutput::ServiceWorkerRunRetired { retirement } => {
                    Some(retirement.identity().version().target_id())
                }
                WorkerTargetLifecycleOutput::ServiceWorkerDestroyed { retirement, .. } => {
                    Some(retirement.identity().target_id())
                }
                _ => None,
            };
            if let Some(retirement) = terminating_target.and_then(|target| work.get_mut(target)) {
                retirement.push(WorkerRetirementWork::Terminal(Box::new(event)));
                continue;
            }
            match Self::project_event(conn, context, event, source) {
                Ok(Some(retirement)) => {
                    work.entry(retirement.target_id().to_owned())
                        .or_default()
                        .push(retirement);
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, "Worker activity could not be admitted"),
            }
        }
        work.into_values().collect()
    }

    fn project_event(
        conn: &mut CdpConnection,
        context: &mut CommandWorkflowContext,
        event: WorkerTargetLifecycleOutput,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> Result<Option<WorkerRetirementWork>> {
        match event {
            WorkerTargetLifecycleOutput::Resource {
                browser_context_id,
                target_id,
                event,
            } => {
                if let Some(events) = super::prepare_worker_resource(
                    conn,
                    browser_context_id,
                    target_id,
                    event,
                    source,
                ) {
                    retain_events(context, events);
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerDetached {
                target_delta,
                cleanup_plan,
            } => {
                if let Some(delta) = target_delta {
                    retain_events(
                        context,
                        conn.prepared_target_info_changed_event_plan_for_discovery_owners(delta),
                    );
                }
                let (plan, detachment) =
                    super::super::session_disposal::prepare_session_disposal(conn, cleanup_plan)?;
                let reservation = SessionDisposalReservation::capture(conn, plan);
                return Ok(Some(WorkerRetirementWork::Dedicated {
                    reservation,
                    detachment,
                }));
            }
            WorkerTargetLifecycleOutput::SharedWorkerDetached {
                retirement,
                cleanup_plan,
            } => {
                assert_eq!(cleanup_plan.target_id(), retirement.identity().target_id());
                assert_eq!(
                    cleanup_plan.session_id(),
                    retirement.identity().session_id()
                );
                if retirement.is_current() {
                    let target_id = cleanup_plan.target_id().to_owned();
                    let (reservation, detachment) =
                        PreparedRemovedWorkerSession::reserve(conn, cleanup_plan)?;
                    return Ok(Some(WorkerRetirementWork::Removed {
                        target_id,
                        reservation,
                        detachment,
                        retire: Box::new(move || {
                            retirement.retire();
                        }),
                    }));
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerDetached {
                retirement,
                cleanup_plan,
            } => {
                assert_eq!(cleanup_plan.target_id(), retirement.identity().target_id());
                assert_eq!(
                    cleanup_plan.session_id(),
                    retirement.identity().session_id()
                );
                if retirement.is_current() {
                    let target_id = cleanup_plan.target_id().to_owned();
                    let (reservation, detachment) =
                        PreparedRemovedWorkerSession::reserve(conn, cleanup_plan)?;
                    return Ok(Some(WorkerRetirementWork::Removed {
                        target_id,
                        reservation,
                        detachment,
                        retire: Box::new(move || {
                            retirement.retire();
                        }),
                    }));
                }
            }
            event @ (WorkerTargetLifecycleOutput::ServiceWorkerRuntimeInspectorMessages {
                ..
            }
            | WorkerTargetLifecycleOutput::SharedWorkerRuntimeInspectorMessages {
                ..
            }
            | WorkerTargetLifecycleOutput::DedicatedWorkerRuntimeInspectorMessages {
                ..
            }) => {
                if let Some(replay) = prepare_worker_inspector_projection(conn, event, context) {
                    replay.publish(conn);
                }
            }
            event => project_worker_target_event(conn, event, context),
        }
        Ok(None)
    }

    /// The browser-context owner explicitly joins its own Worker shutdowns
    /// before removing the context. Renderer projection only admits them.
    pub(crate) async fn run_owned_shutdown(
        self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        let work = context.with_state(driver, move |state, context| {
            state.admit_context_worker_shutdown(self, context)
        })?;
        for work in work.into_iter().flatten() {
            let (action, events, native) = work.run(driver).await;
            retain_events(context, events);
            if let Some(native) = native {
                context
                    .context_mut()
                    .set_renderer_output_predecessor(native);
            }
            let events =
                driver.with_state(move |state| state.commit_context_worker_shutdown(action))?;
            retain_events(context, events);
        }
        Ok(())
    }
}

pub(crate) enum WorkerRetirementWork {
    Dedicated {
        reservation: SessionDisposalReservation,
        detachment: TargetSessionDetachCleanupPlan,
    },
    Removed {
        target_id: String,
        reservation: SessionDisposalReservation,
        detachment: TargetSessionDetachCleanupPlan,
        retire: Box<dyn FnOnce()>,
    },
    Terminal(Box<WorkerTargetLifecycleOutput>),
}

type WorkerRetirementCommit = Box<dyn FnOnce(&mut CdpConnection) -> Vec<BackgroundProtocolEvent>>;

pub(crate) struct WorkerRetirementOwnerAction(WorkerRetirementCommit);

impl WorkerRetirementOwnerAction {
    pub(crate) fn finish(self, conn: &mut CdpConnection) -> Vec<BackgroundProtocolEvent> {
        (self.0)(conn)
    }
}

impl WorkerRetirementWork {
    fn target_id(&self) -> &str {
        match self {
            Self::Dedicated { detachment, .. } => detachment.target_id(),
            Self::Removed { target_id, .. } => target_id,
            Self::Terminal(_) => unreachable!("terminal output is grouped with its retirement"),
        }
    }

    fn publish(
        work: Vec<Self>,
        conn: &mut CdpConnection,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        let access = conn.protocol_state_access();
        let workflow = crate::conn::PreparedCommandWorkflow::new(move |context| async move {
            let mut driver = ProtocolWorkflowDriver::new(access);
            let mut actions = Vec::new();
            let mut output = Vec::new();
            let mut predecessors = Vec::new();
            for retirement in work {
                let (action, events, native) = retirement.run(&mut driver).await;
                actions.push(action);
                output.extend(events);
                predecessors.extend(native);
            }
            let action = WorkerRetirementOwnerAction(Box::new(move |conn| {
                actions
                    .into_iter()
                    .flat_map(|action| action.finish(conn))
                    .collect()
            }));
            match driver.with_state(move |state| {
                state.publish_worker_retirement(action, output, predecessors, source)
            }) {
                Ok(()) => context.complete(CommandOutputPlan::default()),
                Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
            }
        });
        crate::conn::PendingProtocolSchedulerWork::publish_workflow(conn, workflow, None);
    }

    async fn run(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> (
        WorkerRetirementOwnerAction,
        Vec<BackgroundProtocolEvent>,
        Option<moli_core::RendererOutputFence>,
    ) {
        let mut events = Vec::new();
        let mut native = None;
        let action = match self {
            Self::Dedicated {
                reservation,
                detachment,
            } => {
                let identity = reservation.identity.clone();
                let failed = match driver
                    .with_state(move |state| state.start_worker_session_cleanup(reservation))
                {
                    Ok(Some(disposal)) => {
                        let mut protocol = Vec::new();
                        let result = disposal.run(driver, &mut events, &mut protocol).await;
                        events.extend(protocol);
                        match result {
                            Ok(predecessor) => {
                                native = predecessor;
                                false
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Worker cleanup failed; retaining retirement");
                                true
                            }
                        }
                    }
                    Ok(None) => false,
                    Err(error) => {
                        tracing::warn!(%error, "Worker cleanup could not start");
                        true
                    }
                };
                WorkerRetirementOwnerAction(Box::new(move |conn| {
                    match finish_dedicated_worker(conn, identity, detachment, failed) {
                        Ok(events) => events,
                        Err(error) => {
                            tracing::warn!(%error, "Worker retirement failed");
                            Vec::new()
                        }
                    }
                }))
            }
            Self::Removed {
                reservation,
                detachment,
                retire,
                ..
            } => {
                let disposal = driver.with_state(move |state| {
                    state.start_removed_worker_session_cleanup(reservation, detachment)
                });
                if let Ok(disposal) = &disposal {
                    disposal.wait().await;
                }
                WorkerRetirementOwnerAction(Box::new(move |conn| {
                    let events = disposal
                        .ok()
                        .into_iter()
                        .flat_map(|disposal| disposal.finish(conn))
                        .collect();
                    retire();
                    events
                }))
            }
            Self::Terminal(event) => WorkerRetirementOwnerAction(Box::new(move |conn| {
                let mut command = crate::conn::CommandDispatchContext::default();
                let (mut context, _) = CommandWorkflowContext::take_from(&mut command, None, None);
                project_worker_target_event(conn, *event, &mut context);
                context.finish_projection(conn, &mut command);
                command.take_protocol_events()
            })),
        };
        (action, events, native)
    }
}

fn finish_dedicated_worker(
    conn: &mut CdpConnection,
    identity: SessionDisposalIdentity,
    detachment: TargetSessionDetachCleanupPlan,
    failed: bool,
) -> Result<Vec<BackgroundProtocolEvent>> {
    if !identity.is_current(conn) {
        return Ok(Vec::new());
    }
    if failed {
        crate::domains::session::dispose_closed_handlers_sync(conn, identity.plan().session_id());
    }
    conn.commit_session_disposal(identity.plan())?;
    Ok(conn
        .commit_target_session_detachment_after_prepared_state_delta_event_plan(detachment)
        .into_iter()
        .collect())
}

pub(crate) fn retain_events(
    context: &mut CommandWorkflowContext,
    events: impl IntoIterator<Item = BackgroundProtocolEvent>,
) {
    let mut output = CommandOutputPlan::default();
    output.extend_background_events(events);
    context.retain_output(output);
}

pub(crate) fn prepare_worker_inspector_projection(
    conn: &mut CdpConnection,
    event: WorkerTargetLifecycleOutput,
    context: &mut CommandWorkflowContext,
) -> Option<PreparedWorkerBindingReplay> {
    let mut output = Vec::new();
    let session = match event {
        WorkerTargetLifecycleOutput::ServiceWorkerRuntimeInspectorMessages {
            runtime,
            background_events,
            response_events,
            pending_runtime_console,
            pending_runtime_exceptions,
        } => {
            if !runtime.is_current() {
                return None;
            }
            output.extend(background_events);
            output.extend(response_events);
            if let Some((messages, _)) = pending_runtime_console {
                output.extend(runtime_console_api_called_events(
                    runtime.session_id(),
                    &messages,
                ));
            }
            if let Some((messages, start, _)) = pending_runtime_exceptions {
                output.extend(runtime_exception_thrown_events(
                    runtime.session_id(),
                    &messages,
                    start,
                ));
            }
            runtime.session_id().to_owned()
        }
        WorkerTargetLifecycleOutput::SharedWorkerRuntimeInspectorMessages {
            attachment,
            messages,
        } => {
            if !attachment.is_current() {
                return None;
            }
            let session = attachment.session_id();
            let mut responses = Vec::new();
            let current_response_seen = route_worker_runtime_inspector_messages_into(
                conn,
                messages,
                session,
                &mut responses,
                &mut output,
            );
            debug_assert!(!current_response_seen);
            output.extend(responses);
            if let Some((messages, end)) =
                exact_shared_worker_pending_runtime_console(conn, &attachment)
            {
                output.extend(runtime_console_api_called_events(session, &messages));
                // Acceptance, cursor advancement and retained output are one finite operation.
                mark_exact_shared_worker_runtime_console_emitted(conn, &attachment, end);
            }
            session.to_owned()
        }
        WorkerTargetLifecycleOutput::DedicatedWorkerRuntimeInspectorMessages {
            browser_context_id,
            renderer_instance_id,
            target_id,
            session_id,
            messages,
        } => {
            if !dedicated_worker_target_is_current(
                conn,
                &browser_context_id,
                renderer_instance_id,
                &target_id,
            ) {
                return None;
            }
            let mut responses = Vec::new();
            let current_response_seen = route_worker_runtime_inspector_messages_into(
                conn,
                messages,
                &session_id,
                &mut responses,
                &mut output,
            );
            debug_assert!(!current_response_seen);
            output.extend(responses);
            session_id
        }
        _ => unreachable!("only Worker Inspector messages use this projection"),
    };
    retain_events(context, output);
    WorkerRuntimeScope::capture(conn, Some(&session))
        .ok()
        .and_then(|scope| PreparedWorkerBindingReplay::prepare(conn, scope))
}

pub(crate) fn project_worker_target_event(
    conn: &mut CdpConnection,
    event: WorkerTargetLifecycleOutput,
    context: &mut CommandWorkflowContext,
) {
    let mut side_effects = events::TargetProtocolSideEffects::default();
    for event in std::iter::once(event) {
        match event {
            WorkerTargetLifecycleOutput::Resource { .. } => {
                unreachable!("Worker resource projection is asynchronous")
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerEvents {
                browser_context_id,
                renderer_instance_id,
                target_id,
                events,
            } => {
                if dedicated_worker_target_is_current(
                    conn,
                    &browser_context_id,
                    renderer_instance_id,
                    &target_id,
                ) {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerConsoleMessages {
                browser_context_id,
                renderer_instance_id,
                target_id,
                session_id,
                console_messages,
                runtime_messages,
                console_end,
            } => {
                if !dedicated_worker_target_is_current(
                    conn,
                    &browser_context_id,
                    renderer_instance_id,
                    &target_id,
                ) || !conn
                    .browser_context_by_id(&browser_context_id)
                    .and_then(|context| context.dedicated_worker_targets.get(&renderer_instance_id))
                    .is_some_and(|target| target.is_session(&session_id))
                {
                    continue;
                }
                side_effects.extend_background_events(console_message_added_events(
                    &session_id,
                    &console_messages,
                ));
                side_effects.extend_background_events(runtime_console_api_called_events(
                    &session_id,
                    &runtime_messages,
                ));
                if let Some(target) = conn
                    .browser_context_by_id_mut(&browser_context_id)
                    .and_then(|context| {
                        context
                            .dedicated_worker_targets
                            .get_mut(&renderer_instance_id)
                    })
                    .filter(|target| target.target_id == target_id)
                {
                    if !console_messages.is_empty() {
                        target.mark_console_domain_emitted(&session_id, console_end);
                    }
                    if !runtime_messages.is_empty() {
                        target.mark_runtime_console_emitted(&session_id, console_end);
                    }
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerCreated {
                browser_context_id,
                renderer_instance_id,
                target_delta,
            } => {
                if dedicated_worker_target_is_current(
                    conn,
                    &browser_context_id,
                    renderer_instance_id,
                    target_delta.target_id(),
                ) {
                    side_effects.extend_background_events(
                        conn.prepared_target_host_delta_event_plan(target_delta),
                    );
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerInfoChanged {
                browser_context_id,
                renderer_instance_id,
                target_id,
                target_delta,
            } => {
                if dedicated_worker_target_is_current(
                    conn,
                    &browser_context_id,
                    renderer_instance_id,
                    &target_id,
                ) {
                    side_effects.extend_background_events(
                        conn.prepared_target_host_delta_event_plan(target_delta),
                    );
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerAttached {
                browser_context_id,
                renderer_instance_id,
                target_id,
                session_id,
                prepared_attach,
            } => {
                let current = conn
                    .browser_context_by_id(&browser_context_id)
                    .and_then(|context| context.dedicated_worker_targets.get(&renderer_instance_id))
                    .is_some_and(|target| {
                        target.target_id == target_id && target.is_session(&session_id)
                    });
                if current {
                    side_effects.extend_background_events(
                        conn.commit_prepared_dedicated_worker_attach_event_plan(prepared_attach),
                    );
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerDestroyed {
                browser_context_id,
                renderer_instance_id,
                target_id,
                target_delta,
            } => {
                let removed = conn
                    .browser_context_by_id_mut(&browser_context_id)
                    .and_then(|context| {
                        let target = context
                            .dedicated_worker_targets
                            .get(&renderer_instance_id)?;
                        (target.target_id == target_id).then(|| {
                            context.remove_dedicated_worker_target_by_renderer_instance(
                                renderer_instance_id,
                            )
                        })
                    })
                    .flatten();
                if removed.is_some()
                    && let Some(delta) = target_delta
                {
                    side_effects.extend_background_events(
                        conn.prepared_target_host_delta_event_plan(delta),
                    );
                }
            }
            WorkerTargetLifecycleOutput::SharedWorkerAttachmentEvents { attachment, events } => {
                if attachment.is_current() {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::SharedWorkerCreated { target_delta } => {
                side_effects.extend_background_events(
                    conn.prepared_target_host_delta_event_plan(target_delta),
                );
            }
            WorkerTargetLifecycleOutput::SharedWorkerAttached {
                attachment,
                prepared_attach,
            } => {
                if !attachment.is_current() {
                    continue;
                }
                side_effects.extend_background_events(
                    conn.commit_prepared_attach_event_plan(prepared_attach),
                );
            }
            WorkerTargetLifecycleOutput::ServiceWorkerVersionEvents { version, events } => {
                if version.is_current() {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerAttachmentEvents { attachment, events } => {
                if attachment.is_current() {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerRunEvents { run, events } => {
                if run.is_current() {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerRuntimeEvents { runtime, events } => {
                if runtime.is_current() {
                    side_effects.extend_background_events(events);
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerCreated {
                version,
                target_delta,
            } => {
                if version.is_current() {
                    side_effects.extend_background_events(
                        conn.prepared_target_host_delta_event_plan(target_delta),
                    );
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerAttached {
                attachment,
                prepared_attach,
            } => {
                if attachment.is_current() {
                    side_effects.extend_background_events(
                        conn.commit_prepared_attach_event_plan(prepared_attach),
                    );
                }
            }
            WorkerTargetLifecycleOutput::SharedWorkerDestroyed { target_delta } => {
                side_effects.extend_background_events(
                    conn.prepared_target_host_delta_event_plan(target_delta),
                );
            }
            WorkerTargetLifecycleOutput::ServiceWorkerRunRetired { retirement } => {
                assert!(
                    retirement.is_current(),
                    "service-worker run retirement must be consumed exactly once in source order"
                );
                side_effects.extend_background_events(resource_loading::retire_service_worker_run(
                    conn,
                    retirement.identity(),
                ));
                retirement.retire();
            }
            WorkerTargetLifecycleOutput::ServiceWorkerDestroyed {
                retirement,
                target_delta,
            } => {
                assert!(
                    retirement.is_current(),
                    "service-worker version retirement must be consumed exactly once"
                );
                if let Some(target_delta) = target_delta {
                    assert_eq!(
                        target_delta.target_id(),
                        retirement.identity().target_id(),
                        "service-worker destruction must retain its exact version target"
                    );
                    side_effects.extend_background_events(
                        conn.prepared_target_host_delta_event_plan(target_delta),
                    );
                }
                retirement.retire();
            }
            WorkerTargetLifecycleOutput::ServiceWorkerConsoleMessages {
                runtime,
                messages,
                console_end: _,
            } => {
                if runtime.is_current() {
                    side_effects.extend_background_events(console_message_added_events(
                        runtime.session_id(),
                        &messages,
                    ));
                }
            }
            WorkerTargetLifecycleOutput::SharedWorkerConsoleMessages {
                attachment,
                messages,
                console_end,
            } => {
                if !attachment.is_current() {
                    continue;
                }
                side_effects.extend_background_events(console_message_added_events(
                    attachment.session_id(),
                    &messages,
                ));
                mark_exact_shared_worker_console_domain_emitted(conn, &attachment, console_end);
            }
            WorkerTargetLifecycleOutput::ServiceWorkerRuntimeConsoleMessages {
                runtime,
                messages,
                console_end: _,
            } => {
                if runtime.is_current() {
                    side_effects.extend_background_events(runtime_console_api_called_events(
                        runtime.session_id(),
                        &messages,
                    ));
                }
            }
            WorkerTargetLifecycleOutput::SharedWorkerRuntimeConsoleMessages {
                attachment,
                messages,
                console_end,
            } => {
                if !attachment.is_current() {
                    continue;
                }
                side_effects.extend_background_events(runtime_console_api_called_events(
                    attachment.session_id(),
                    &messages,
                ));
                mark_exact_shared_worker_runtime_console_emitted(conn, &attachment, console_end);
            }
            WorkerTargetLifecycleOutput::ServiceWorkerRuntimeExceptionMessages {
                runtime,
                messages,
                exception_start,
                exception_end: _,
            } => {
                if runtime.is_current() {
                    side_effects.extend_background_events(runtime_exception_thrown_events(
                        runtime.session_id(),
                        &messages,
                        exception_start,
                    ));
                }
            }
            WorkerTargetLifecycleOutput::ServiceWorkerFetchDiagnostics {
                runtime,
                diagnostics,
                diagnostic_start,
                diagnostic_end: _,
            } => {
                if runtime.is_current() {
                    side_effects.extend_background_events(service_worker_fetch_diagnostic_events(
                        runtime.session_id(),
                        runtime.target_id(),
                        &diagnostics,
                        diagnostic_start,
                    ));
                }
            }
            WorkerTargetLifecycleOutput::DedicatedWorkerDetached { .. }
            | WorkerTargetLifecycleOutput::SharedWorkerDetached { .. }
            | WorkerTargetLifecycleOutput::ServiceWorkerDetached { .. }
            | WorkerTargetLifecycleOutput::ServiceWorkerRuntimeInspectorMessages { .. }
            | WorkerTargetLifecycleOutput::SharedWorkerRuntimeInspectorMessages { .. }
            | WorkerTargetLifecycleOutput::DedicatedWorkerRuntimeInspectorMessages { .. } => {
                unreachable!("waiting Worker projections use the ordinary async flow")
            }
        }
    }
    retain_events(context, side_effects.into_background_events());
}

pub(super) fn route_worker_runtime_inspector_messages_into(
    conn: &mut CdpConnection,
    messages: Vec<RendererRuntimeInspectorMessage>,
    session_id: &str,
    response_events: &mut Vec<BackgroundProtocolEvent>,
    background_events: &mut Vec<BackgroundProtocolEvent>,
) -> bool {
    let owner = crate::conn::CommandOwnerScope::for_session(session_id);
    conn.route_renderer_runtime_inspector_messages_for_owner_with_background_events_into(
        messages,
        None,
        &owner,
        response_events,
        background_events,
    )
}

pub(super) fn console_message_added_events(
    session_id: &str,
    messages: &[RuntimeConsoleMessageSnapshot],
) -> Vec<BackgroundProtocolEvent> {
    messages
        .iter()
        .map(|message| {
            let (level, text) = console_message_level_and_text(&message.message);
            console_message_added_background_event(Some(session_id), "console-api", level, text, "")
        })
        .collect()
}

pub(super) fn runtime_console_api_called_events(
    session_id: &str,
    messages: &[RuntimeConsoleMessageSnapshot],
) -> Vec<BackgroundProtocolEvent> {
    let base_timestamp = monotonic_timestamp_seconds();
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let (console_type, text) = runtime_console_message_type_and_text(&message.message);
            runtime_console_api_called_background_event(
                Some(session_id),
                None,
                console_type,
                text,
                &message.args,
                message.stack.as_deref(),
                message.execution_context_id,
                base_timestamp + ((index + 1) as f64 * 0.000_001),
            )
        })
        .collect()
}

pub(super) fn runtime_exception_thrown_events(
    session_id: &str,
    messages: &[ServiceWorkerRuntimeExceptionSnapshot],
    exception_start: usize,
) -> Vec<BackgroundProtocolEvent> {
    let base_timestamp = monotonic_timestamp_seconds();
    messages
        .iter()
        .enumerate()
        .map(|(offset, message)| {
            let exception_index = exception_start + offset;
            runtime_exception_thrown_background_event(
                Some(session_id),
                None,
                &message.message.message,
                &message.message.filename,
                message.execution_context_id,
                exception_index,
                base_timestamp + ((offset + 1) as f64 * 0.000_001),
                Some(u64::from(message.message.lineno.saturating_sub(1))),
                Some(u64::from(message.message.colno.saturating_sub(1))),
            )
        })
        .collect()
}
