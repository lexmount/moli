#[cfg(feature = "ace-protocol")]
mod ace_page_tasks;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    time::Instant,
};

use anyhow::{Context as _, Result};
use futures_util::FutureExt;
use moli_core::{RendererOutputFence, RendererOutputTransportMessage};
use moli_protocol::{
    BackgroundNavigationCompletion, BackgroundProtocolEvent, CommandDispatchContext,
    CommandWaitLifetime, CompletedCdpCommandDispatch, CompletedPageScreencastCapture,
    ParsedCdpCommand, PendingCdpCommandDispatch,
    conn::{RuntimeInspectorAsyncCompletionReceiver, RuntimeInspectorResponseReady},
};
use serde_json::Value;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant as TokioInstant;

use crate::{
    cdp_frontend::{
        CdpControlResource, CdpControlResourceLease, CdpCreatedTarget, CdpFrontendCommand,
        CdpFrontendControlRequest, CdpFrontendReceivers, CdpFrontendRegistration,
        CdpInternalCommandResult,
    },
    cdp_frontend_router::{CdpFrontendRouter, CdpPreparedFrontendCommand},
};

use super::command_task::{
    CommandWaitCompletion, CommandWaitFailure, CommandWaitIdentity, CommandWaitTask,
    spawn_command_wait, spawn_owned_wait,
};
use super::frontend_control::CdpFrontendControlState;
use super::protocol_residence::FencedDelivery;
use super::{
    CdpBackgroundEventReceiver, CdpBackgroundNavigationCompletionReceiver, CdpOwnerActorLifecycle,
    CdpRendererPublicationReceiver, CdpSchedulerEventReceivers, CommandResponseFlushPermit,
    CommandStartAction, CommandTaskStep, CommandTurnOutput, ProtocolAdapterScheduler,
    ProtocolAdapterSchedulerAdvance, ProtocolAdapterSchedulerInput, ProtocolOutputSequence,
};

type CdpScheduler = super::CdpScheduler<CdpReply>;

const SCHEDULER_TURN_INTERVAL: usize = 4;

struct PendingRuntimeDeferredReplyState {
    pending: PendingCdpCommandDispatch,

    metadata: InFlightCommandMetadata,
    output_release_permit: CommandResponseFlushPermit,
    command_context: CommandDispatchContext,
    output_session_id: Option<String>,
    response_tx: mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    response_task: Option<CommandWaitTask>,
}

#[derive(Clone)]
struct InFlightCommandMetadata {
    method: Option<String>,
    id: Option<u64>,
    session_id: Option<String>,
    started: Option<Instant>,
    command_output_session_id: Option<String>,
    internal_response: Option<Rc<RefCell<Option<InternalCommandResponse>>>>,
}

struct InternalCommandResponse {
    sender: oneshot::Sender<Result<CdpInternalCommandResult>>,
    registration: Option<CdpFrontendRegistration>,
    owner: mpsc::WeakUnboundedSender<CdpFrontendControlRequest>,
}

struct InFlightCommandState {
    metadata: InFlightCommandMetadata,

    output_release_permit: CommandResponseFlushPermit,
    command_context: CommandDispatchContext,
    pending_turn: u64,
    owner_session_id: Option<String>,
    wait_lifetime: Option<CommandWaitLifetime>,
    wait_task: CommandWaitTask,
}

enum CompletedActorWork {
    Command(CompletedCdpCommandDispatch),
    #[cfg(feature = "ace-protocol")]
    AcePageTask(moli_protocol::ace_page_task::CompletedAcePageTaskDispatch),
    FrontendControl,
}

type PendingCommandCompletion = CommandWaitCompletion<CompletedActorWork>;

struct BlockedCommandDispatch {
    command: ParsedCdpCommand,
    metadata: InFlightCommandMetadata,
}

enum InFlightWork {
    Command(Box<InFlightCommandState>),
    #[cfg(feature = "ace-protocol")]
    AcePageTask(Box<ace_page_tasks::InFlightAcePageTask>),
    FrontendControl(CommandWaitTask),
}

impl InFlightWork {
    fn command(&self) -> Option<&InFlightCommandState> {
        match self {
            Self::Command(state) => Some(state),
            Self::FrontendControl(_) => None,
            #[cfg(feature = "ace-protocol")]
            Self::AcePageTask(_) => None,
        }
    }

    fn turn(&self) -> u64 {
        match self {
            Self::Command(state) => state.pending_turn,
            #[cfg(feature = "ace-protocol")]
            Self::AcePageTask(state) => state.turn,
            Self::FrontendControl(_) => 0,
        }
    }

    fn into_wait_task(self) -> CommandWaitTask {
        match self {
            Self::Command(state) => state.wait_task,
            #[cfg(feature = "ace-protocol")]
            Self::AcePageTask(state) => state.wait_task,
            Self::FrontendControl(task) => task,
        }
    }
}

type InFlightCommands = HashMap<u64, InFlightWork>;

fn embedder_input_is_exclusive(in_flight_commands: &InFlightCommands) -> bool {
    #[cfg(feature = "ace-protocol")]
    {
        ace_page_tasks::blocks_page_javascript(in_flight_commands)
    }
    #[cfg(not(feature = "ace-protocol"))]
    {
        let _ = in_flight_commands;
        false
    }
}

enum SchedulerInput {
    ProtocolWorkCompletion(super::protocol_task::ProtocolWorkCompletion),
    ProtocolStateEventsReady,
    DocumentActivityCompletion(moli_protocol::conn::CompletedDocumentActivityUpdate),
    BackgroundNavigationCompletion(BackgroundNavigationCompletion),
    BackgroundEvent(BackgroundProtocolEvent),
    RendererPublication(RendererOutputTransportMessage),
    DeferredRuntimeInspectorResponse(Box<RuntimeInspectorResponseReady>),
    AdapterScheduler(ProtocolAdapterSchedulerInput),
}

pub(crate) enum CdpReply {
    Command(Box<CompletedCommandReply>),
    RuntimeInspector(Box<RuntimeInspectorResponseReady>),
}

pub(crate) struct CompletedCommandReply {
    metadata: InFlightCommandMetadata,
    output: CommandTurnOutput,
}

impl std::fmt::Debug for CdpReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdpReply").finish_non_exhaustive()
    }
}

struct SchedulerInputReceivers {
    state_events_ready: std::sync::Arc<tokio::sync::Notify>,
    protocol_work_completion_rx:
        mpsc::UnboundedReceiver<super::protocol_task::ProtocolWorkCompletion>,
    document_activity_completion_rx:
        mpsc::UnboundedReceiver<moli_protocol::conn::CompletedDocumentActivityUpdate>,
    background_event_rx: CdpBackgroundEventReceiver,
    background_navigation_completion_rx: CdpBackgroundNavigationCompletionReceiver,
    renderer_publication_rx: CdpRendererPublicationReceiver,
    prefer_renderer_publication: bool,
    buffered_renderer_publications: VecDeque<RendererOutputTransportMessage>,
    ready_background_inputs_before_runtime_response: VecDeque<SchedulerInput>,
}

impl SchedulerInputReceivers {
    fn new(receivers: CdpSchedulerEventReceivers) -> Self {
        Self {
            state_events_ready: receivers.state_events_ready,
            protocol_work_completion_rx: receivers.protocol_work_completion_rx,
            document_activity_completion_rx: receivers.document_activity_completion_rx,
            background_event_rx: receivers.background_event_rx,
            background_navigation_completion_rx: receivers.background_navigation_completion_rx,
            renderer_publication_rx: receivers.renderer_publication_rx,
            prefer_renderer_publication: false,
            buffered_renderer_publications: VecDeque::new(),
            ready_background_inputs_before_runtime_response: VecDeque::new(),
        }
    }

    fn queue_ready_background_inputs_before_runtime_response(
        &mut self,
        response: RuntimeInspectorResponseReady,
    ) {
        // Chromium delivers protocol events produced while running JavaScript
        // before the Runtime command response. Snapshot the already-ready
        // protocol events from their separate channels, then close the finite
        // batch with the response so a busy producer cannot starve it.
        //
        // Renderer publications are deliberately not copied into this queue.
        // A correlated response carries an exact concrete output cursor; the
        // cursor fence below consumes only concrete stream traffic until that
        // position is admitted.
        let activity_ready = self.document_activity_completion_rx.len();
        let navigation_ready = self.background_navigation_completion_rx.len();
        let events_ready = self.background_event_rx.len();
        for _ in 0..activity_ready {
            let Ok(completion) = self.document_activity_completion_rx.try_recv() else {
                break;
            };
            self.ready_background_inputs_before_runtime_response
                .push_back(SchedulerInput::DocumentActivityCompletion(completion));
        }
        for _ in 0..navigation_ready {
            let Ok(completion) = self.background_navigation_completion_rx.try_recv() else {
                break;
            };
            self.ready_background_inputs_before_runtime_response
                .push_back(SchedulerInput::BackgroundNavigationCompletion(completion));
        }
        for _ in 0..events_ready {
            let Ok(event) = self.background_event_rx.try_recv() else {
                break;
            };
            self.ready_background_inputs_before_runtime_response
                .push_back(SchedulerInput::BackgroundEvent(event));
        }
        self.ready_background_inputs_before_runtime_response
            .push_back(SchedulerInput::DeferredRuntimeInspectorResponse(Box::new(
                response,
            )));
    }
}

impl SchedulerInputReceivers {
    fn has_queued_input(&self) -> bool {
        !self.protocol_work_completion_rx.is_empty()
            || !self.document_activity_completion_rx.is_empty()
            || !self.background_navigation_completion_rx.is_empty()
            || !self.background_event_rx.is_empty()
            || !self
                .ready_background_inputs_before_runtime_response
                .is_empty()
            || !self.buffered_renderer_publications.is_empty()
            || self.renderer_publication_rx.diagnostics().pending_messages != 0
    }

    fn take_buffered_renderer_publication(&mut self) -> Option<RendererOutputTransportMessage> {
        self.buffered_renderer_publications.pop_front()
    }

    fn take_buffered_input(&mut self) -> Option<SchedulerInput> {
        self.ready_background_inputs_before_runtime_response
            .pop_front()
            .or_else(|| {
                self.take_buffered_renderer_publication()
                    .map(SchedulerInput::RendererPublication)
            })
    }

    async fn recv_background_or_renderer(
        background_rx: &mut CdpBackgroundEventReceiver,
        renderer_rx: &mut CdpRendererPublicationReceiver,
        prefer_renderer: &mut bool,
    ) -> Option<SchedulerInput> {
        // Alternate between the two live sources when both are ready. The
        // finite background prefix of a pending Runtime reply is still
        // consumed first by recv.
        let background = background_rx
            .recv()
            .map(|event| event.map(SchedulerInput::BackgroundEvent));
        let renderer = renderer_rx
            .recv()
            .map(|publication| publication.map(SchedulerInput::RendererPublication));
        let input = if *prefer_renderer {
            tokio::select! {
                biased;
                input = renderer => input,
                input = background => input,
            }
        } else {
            tokio::select! {
                biased;
                input = background => input,
                input = renderer => input,
            }
        };
        *prefer_renderer = matches!(input, Some(SchedulerInput::BackgroundEvent(_)));
        input
    }

    async fn recv(
        &mut self,
        deferred_runtime_response_rx: &mut mpsc::UnboundedReceiver<RuntimeInspectorResponseReady>,
        has_pending_runtime_deferred_reply: bool,
        adapter_scheduler: &mut ProtocolAdapterScheduler,
        receive_adapter_turn: bool,
    ) -> Option<SchedulerInput> {
        if let Some(input) = self.take_buffered_input() {
            return Some(input);
        }
        if has_pending_runtime_deferred_reply {
            tokio::select! {
                biased;
                completion = self.protocol_work_completion_rx.recv(), if !self.protocol_work_completion_rx.is_closed() => {
                    completion.map(SchedulerInput::ProtocolWorkCompletion)
                }
                _ = self.state_events_ready.notified() => {
                    Some(SchedulerInput::ProtocolStateEventsReady)
                }
                maybe_response = deferred_runtime_response_rx.recv() => {
                    let response = maybe_response?;
                    self.queue_ready_background_inputs_before_runtime_response(response);
                    self.ready_background_inputs_before_runtime_response.pop_front()
                }
                maybe_completion = self.document_activity_completion_rx.recv() => {
                    maybe_completion.map(SchedulerInput::DocumentActivityCompletion)
                }
                maybe_completion = self.background_navigation_completion_rx.recv() => {
                    maybe_completion.map(SchedulerInput::BackgroundNavigationCompletion)
                }
                input = Self::recv_background_or_renderer(
                    &mut self.background_event_rx,
                    &mut self.renderer_publication_rx,
                    &mut self.prefer_renderer_publication,
                ) => input,
                input = adapter_scheduler.recv_input(), if receive_adapter_turn => {
                    Some(SchedulerInput::AdapterScheduler(input))
                }
            }
        } else {
            tokio::select! {
                biased;
                completion = self.protocol_work_completion_rx.recv(), if !self.protocol_work_completion_rx.is_closed() => {
                    completion.map(SchedulerInput::ProtocolWorkCompletion)
                }
                _ = self.state_events_ready.notified() => {
                    Some(SchedulerInput::ProtocolStateEventsReady)
                }
                maybe_completion = self.document_activity_completion_rx.recv() => {
                    maybe_completion.map(SchedulerInput::DocumentActivityCompletion)
                }
                maybe_completion = self.background_navigation_completion_rx.recv() => {
                    maybe_completion.map(SchedulerInput::BackgroundNavigationCompletion)
                }
                input = Self::recv_background_or_renderer(
                    &mut self.background_event_rx,
                    &mut self.renderer_publication_rx,
                    &mut self.prefer_renderer_publication,
                ) => input,
                maybe_response = deferred_runtime_response_rx.recv() => {
                    maybe_response.map(|response| SchedulerInput::DeferredRuntimeInspectorResponse(Box::new(response)))
                }
                input = adapter_scheduler.recv_input(), if receive_adapter_turn => {
                    Some(SchedulerInput::AdapterScheduler(input))
                }
            }
        }
    }
}

pub(crate) fn spawn_cdp_scheduler_actor(
    scheduler: CdpScheduler,
    receivers: CdpSchedulerEventReceivers,
    frontend_router: CdpFrontendRouter,
    frontend_receivers: CdpFrontendReceivers,
    owner_lifecycle: Option<CdpOwnerActorLifecycle>,
) -> JoinHandle<()> {
    tokio::task::spawn_local(run_cdp_scheduler_actor(
        scheduler,
        receivers,
        frontend_router,
        frontend_receivers,
        owner_lifecycle,
    ))
}

async fn run_cdp_scheduler_actor(
    mut scheduler: CdpScheduler,
    receivers: CdpSchedulerEventReceivers,
    frontend_router: CdpFrontendRouter,
    mut frontend_receivers: CdpFrontendReceivers,
    owner_lifecycle: Option<CdpOwnerActorLifecycle>,
) {
    let mut scheduler_input_rx = SchedulerInputReceivers::new(receivers);
    let (deferred_runtime_response_tx, mut deferred_runtime_response_rx) =
        mpsc::unbounded_channel();
    scheduler
        .state
        .with_state(|state| {
            state.set_runtime_inspector_response_ready_sender(deferred_runtime_response_tx.clone())
        })
        .expect("live protocol actor state");
    let mut adapter_scheduler = ProtocolAdapterScheduler::default();
    let mut pending_runtime_deferred_replies: VecDeque<PendingRuntimeDeferredReplyState> =
        VecDeque::new();
    let (pending_command_completion_tx, mut pending_command_completion_rx) =
        mpsc::unbounded_channel();
    let (page_screencast_completion_tx, mut page_screencast_completion_rx) =
        mpsc::unbounded_channel::<CompletedPageScreencastCapture>();
    let mut in_flight_commands = InFlightCommands::new();
    let mut blocked_commands = VecDeque::new();
    let mut next_in_flight_command_token = 0_u64;
    let mut busy_input_turns = 0;
    let frontend_control = CdpFrontendControlState::new(frontend_receivers.control_tx.clone());

    loop {
        if scheduler_input_rx.renderer_publication_rx.is_closed() {
            break;
        }
        for state in in_flight_commands
            .values()
            .filter_map(InFlightWork::command)
        {
            if state.owner_session_id.as_deref().is_some_and(|session_id| {
                !scheduler
                    .state
                    .with_state(|state| state.has_attached_devtools_session(session_id))
                    .expect("live protocol actor state")
            }) || state
                .wait_lifetime
                .as_ref()
                .is_some_and(|lifetime| !lifetime.is_active())
            {
                state.wait_task.abort();
            }
        }
        for pending in &pending_runtime_deferred_replies {
            if pending
                .output_session_id
                .as_deref()
                .is_some_and(|session_id| {
                    !scheduler
                        .state
                        .with_state(|state| state.has_attached_devtools_session(session_id))
                        .expect("live protocol actor state")
                })
                && let Some(task) = &pending.response_task
            {
                task.abort();
            }
        }
        let embedder_input_exclusive = embedder_input_is_exclusive(&in_flight_commands);
        let input_backlog = !frontend_receivers.command_rx.is_empty()
            || !frontend_receivers.control_rx.is_empty()
            || !pending_command_completion_rx.is_empty()
            || !page_screencast_completion_rx.is_empty()
            || (!pending_runtime_deferred_replies.is_empty()
                && !deferred_runtime_response_rx.is_empty())
            || scheduler_input_rx.has_queued_input();
        if !input_backlog {
            busy_input_turns = 0;
        }
        // Give the scheduler a turn during a burst of already queued inputs.
        if busy_input_turns == SCHEDULER_TURN_INTERVAL {
            busy_input_turns = 0;
            if !embedder_input_exclusive
                && let Some(advance) = scheduler.try_advance_ready_turn_with_delivery()
                && !deliver_adapter_scheduler_advance(
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut adapter_scheduler,
                    &mut pending_runtime_deferred_replies,
                    advance,
                )
                .await
            {
                break;
            }
            if let Some(input) = scheduler_input_rx
                .recv(
                    &mut deferred_runtime_response_rx,
                    !pending_runtime_deferred_replies.is_empty(),
                    &mut adapter_scheduler,
                    false,
                )
                .now_or_never()
            {
                let Some(input) = input else { break };
                trace_scheduler_input(&input, "scheduler_input_received");
                if !handle_scheduler_input(
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut pending_runtime_deferred_replies,
                    &deferred_runtime_response_tx,
                    &mut adapter_scheduler,
                    &pending_command_completion_tx,
                    &mut in_flight_commands,
                    &mut blocked_commands,
                    &mut next_in_flight_command_token,
                    input,
                )
                .await
                {
                    break;
                }
            }
        }
        let embedder_input_exclusive = embedder_input_is_exclusive(&in_flight_commands);
        adapter_scheduler.schedule_turn_if_needed(&scheduler, embedder_input_exclusive);
        let page_screencast_deadline = scheduler.next_page_screencast_deadline();
        tokio::select! {
            biased;
            maybe_completion = pending_command_completion_rx.recv(), if !in_flight_commands.is_empty() => {
                let Some(completion) = maybe_completion else {
                    break;
                };
                if !handle_pending_command_completion(
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut pending_runtime_deferred_replies,
                    &deferred_runtime_response_tx,
                    &mut adapter_scheduler,
                    &pending_command_completion_tx,
                    &mut in_flight_commands,
                    completion,
                )
                .await
                {
                    break;
                }
                if !drain_blocked_commands_after_navigation_gate(
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut pending_runtime_deferred_replies,
                    &deferred_runtime_response_tx,
                    &mut adapter_scheduler,
                    &pending_command_completion_tx,
                    &mut in_flight_commands,
                    &mut blocked_commands,
                    &mut next_in_flight_command_token,
                )
                .await
                {
                    break;
                }
            }
            maybe_completion = page_screencast_completion_rx.recv() => {
                let Some(completion) = maybe_completion else {
                    break;
                };
                if let Some(frame) = scheduler.complete_page_screencast_capture(
                    completion,
                    TokioInstant::now(),
                ) {
                    let super::ScheduledPageScreencastFrame {
                        event,
                        session_id,
                        generation,
                        visual_state,
                    } = frame;
                    let output = scheduler.route_background_event(event);
                    if !flush_protocol_output_with_runtime_deferred_reply_routing(
                        &frontend_router,
                        &mut scheduler,
                        &mut pending_runtime_deferred_replies,
                        output,
                    )
                    .await
                    {
                        break;
                    }
                    scheduler.note_page_screencast_frame_emitted(
                        &session_id,
                        generation,
                        visual_state,
                    );
                }
            }
            maybe_request = frontend_receivers.control_rx.recv() => {
                let Some(request) = maybe_request else {
                    break;
                };
                match request {
                    CdpFrontendControlRequest::Shutdown => break,
                    CdpFrontendControlRequest::TargetDestroyed { target_id } => {
                        frontend_router.unregister_frontends_for_target(&target_id);
                    }
                    CdpFrontendControlRequest::EnsureDefaultTargetPublished { completion_tx } => {
                        scheduler.state.with_state(|state| state.publish_default_browser_target()).expect("live protocol actor state");
                        let _ = completion_tx.send(Ok(()));
                    }
                    CdpFrontendControlRequest::Checkpoint => {
                    }
                    #[cfg(feature = "ace-protocol")]
                    CdpFrontendControlRequest::AcePageTask(request) => {
                        let (target_id, task, reply) = request.into_parts();
                        ace_page_tasks::start(&mut scheduler, target_id, task, reply,
                            &pending_command_completion_tx, &mut in_flight_commands,
                            &mut next_in_flight_command_token);
                    }
                    CdpFrontendControlRequest::ExecuteInternalCommand { command, registration, completion_tx } => {
                        let command = *command;
                        let mut metadata = command_metadata(&command);
                        metadata.internal_response = Some(Rc::new(RefCell::new(Some(InternalCommandResponse { sender: completion_tx, registration, owner: frontend_receivers.control_tx.clone() }))));
                        if !handle_client_command_with_interleaved_output(
                            &frontend_router, &mut scheduler, &mut scheduler_input_rx, command, metadata,
                            &mut pending_runtime_deferred_replies, &deferred_runtime_response_tx,
                            &mut adapter_scheduler, &pending_command_completion_tx, &mut in_flight_commands,
                            &mut blocked_commands, &mut next_in_flight_command_token,
                        ).await { break; }
                    }
                    request => {
                        let token = take_next_in_flight_command_token(&mut next_in_flight_command_token);
                        let control = frontend_control.clone();
                        let router = frontend_router.clone();
                        let control_work = control.handle_request(request, router);
                        let wait = async move {
                            control_work.await;
                            CompletedActorWork::FrontendControl
                        };
                        let task = spawn_command_wait(CommandWaitIdentity { token, turn: 0 }, wait,
                            &pending_command_completion_tx);
                        in_flight_commands.insert(token, InFlightWork::FrontendControl(task));
                    }
                }
            }
            maybe_command = frontend_receivers.command_rx.recv() => {
                let Some(command) = maybe_command else {
                    break;
                };
                if !handle_frontend_command(
                    command,
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut pending_runtime_deferred_replies,
                    &deferred_runtime_response_tx,
                    &mut adapter_scheduler,
                    &pending_command_completion_tx,
                    &mut in_flight_commands,
                    &mut blocked_commands,
                    &mut next_in_flight_command_token,
                    owner_lifecycle.as_ref(),
                )
                .await
                {
                    break;
                }
            }
            _ = wait_for_page_screencast_deadline(page_screencast_deadline), if page_screencast_deadline.is_some() => {
                for capture in scheduler
                    .start_due_page_screencast_captures(TokioInstant::now())
                {
                    let completion_tx = page_screencast_completion_tx.clone();
                    tokio::task::spawn_local(async move {
                        let _ = completion_tx.send(capture.wait().await);
                    });
                }
            }
            maybe_input = scheduler_input_rx.recv(
                &mut deferred_runtime_response_rx,
                !pending_runtime_deferred_replies.is_empty(),
                &mut adapter_scheduler,
                !embedder_input_exclusive,
            ) => {
                let Some(input) = maybe_input else {
                    break;
                };
                let adapter_turn = matches!(input, SchedulerInput::AdapterScheduler(_));
                trace_scheduler_input(&input, "scheduler_input_received");
                if !handle_scheduler_input(
                    &frontend_router,
                    &mut scheduler,
                    &mut scheduler_input_rx,
                    &mut pending_runtime_deferred_replies,
                    &deferred_runtime_response_tx,
                    &mut adapter_scheduler,
                    &pending_command_completion_tx,
                    &mut in_flight_commands,
                    &mut blocked_commands,
                    &mut next_in_flight_command_token,
                    input,
                )
                .await
                {
                    break;
                }
                if adapter_turn {
                    busy_input_turns = 0;
                    continue;
                }
            }
        }
        busy_input_turns += 1;
    }
    // Revoke owned waits before releasing the connection. Their cancellation
    // completions can no longer consume an in-flight entry or publish a reply.
    let mut waits = in_flight_commands
        .drain()
        .map(|(_, state)| state.into_wait_task())
        .collect::<Vec<_>>();
    waits.extend(
        pending_runtime_deferred_replies
            .drain(..)
            .filter_map(|pending| pending.response_task),
    );
    waits.extend(
        scheduler
            .state
            .with_state(|state| state.take_background_navigation_tasks())
            .expect("live protocol actor state"),
    );
    waits.extend(scheduler.take_protocol_work_tasks());
    for task in &waits {
        task.abort();
    }
    for task in waits {
        task.cancel_and_join().await;
    }
}

async fn wait_for_page_screencast_deadline(deadline: Option<TokioInstant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn handle_scheduler_input(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    blocked_commands: &mut VecDeque<BlockedCommandDispatch>,
    next_in_flight_command_token: &mut u64,
    input: SchedulerInput,
) -> bool {
    let input_kind = scheduler_input_kind(&input);
    let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
    if trace_started.is_some() {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "scheduler_input_start",
            input = input_kind,
        );
    }
    let ok = match input {
        SchedulerInput::ProtocolWorkCompletion(completion) => {
            flush_owned_protocol_work(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                completion,
            )
            .await
        }
        SchedulerInput::ProtocolStateEventsReady => {
            scheduler.apply_protocol_state_events();
            true
        }
        SchedulerInput::DocumentActivityCompletion(completion) => {
            let outcome = scheduler
                .state
                .with_state(|state| state.complete_document_activity_update(completion))
                .expect("live protocol actor state");
            let (output, post_output, boundary, predecessor) =
                scheduler.materialize_renderer_owner_turn_outcome(outcome);
            assert!(boundary.is_none() && post_output.is_empty());
            for predecessor in predecessor.iter() {
                if !flush_renderer_publication_predecessor(
                    frontend_router,
                    scheduler,
                    scheduler_input_rx,
                    pending_runtime_deferred_replies,
                    adapter_scheduler,
                    Some(predecessor),
                )
                .await
                {
                    return false;
                }
            }
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
        SchedulerInput::BackgroundNavigationCompletion(_) => {
            flush_background_completion_input(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                input,
            )
            .await
        }
        SchedulerInput::BackgroundEvent(event) => {
            let output = scheduler.route_background_event(event);
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
        SchedulerInput::DeferredRuntimeInspectorResponse(response) => {
            if let Some(fence) = response.renderer_output_predecessor() {
                scheduler.queues.enqueue_delivery(FencedDelivery {
                    dependencies: Some(fence).into(),
                    payload: CdpReply::RuntimeInspector(response),
                });
                true
            } else {
                handle_deferred_runtime_inspector_response_result(
                    frontend_router,
                    scheduler,
                    pending_runtime_deferred_replies,
                    *response,
                )
                .await
            }
        }
        SchedulerInput::RendererPublication(publication) => {
            ingest_and_flush_renderer_publication(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                publication,
            )
            .await
        }
        SchedulerInput::AdapterScheduler(input) => {
            handle_adapter_scheduler_input(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                adapter_scheduler,
                pending_runtime_deferred_replies,
                input,
            )
            .await
        }
    };
    if let Some(started) = trace_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "scheduler_input_done",
            input = input_kind,
            ok,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
    if !ok {
        return false;
    }
    // Renderer-initiated navigations finish through owned protocol work, and
    // nested renderer-output flushing can complete that work in other input
    // turns too. Recheck the navigation gate after every scheduler input so
    // queued commands do not depend on the legacy background completion path.
    drain_blocked_commands_after_navigation_gate(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        pending_runtime_deferred_replies,
        deferred_runtime_response_tx,
        adapter_scheduler,
        pending_command_completion_tx,
        in_flight_commands,
        blocked_commands,
        next_in_flight_command_token,
    )
    .await
}

async fn flush_owned_protocol_work(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    completion: super::protocol_task::ProtocolWorkCompletion,
) -> bool {
    match scheduler.complete_protocol_work(completion) {
        Ok(output) => {
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
        Err(error) => {
            tracing::error!(%error, "protocol owner work failed during recovery");
            false
        }
    }
}

async fn flush_renderer_publication_predecessor(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    predecessor: Option<&RendererOutputFence>,
) -> bool {
    let Some(predecessor) = predecessor else {
        return true;
    };
    while !scheduler
        .state
        .with_state(|state| state.renderer_output_cursor_is_projected(predecessor.cursor()))
        .expect("live protocol actor state")
    {
        if let Some(publication) = scheduler_input_rx.take_buffered_renderer_publication() {
            if !ingest_and_flush_renderer_publication(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                publication,
            )
            .await
            {
                return false;
            }
            continue;
        }
        tokio::select! {
            biased;
            _ = scheduler_input_rx.state_events_ready.notified() => {
                scheduler.apply_protocol_state_events();
            }
            completion = scheduler_input_rx.protocol_work_completion_rx.recv() => {
                let Some(completion) = completion else { return false; };
                if !flush_owned_protocol_work(frontend_router, scheduler, pending_runtime_deferred_replies, completion).await { return false; }
            }
            publication = scheduler_input_rx.renderer_publication_rx.recv() => {
                let Some(publication) = publication else { return false; };
                if !ingest_and_flush_renderer_publication(frontend_router, scheduler,
                    pending_runtime_deferred_replies, adapter_scheduler, publication).await { return false; }
            }
        }
    }
    true
}

async fn ingest_and_flush_renderer_publication(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    publication: RendererOutputTransportMessage,
) -> bool {
    let output = adapter_scheduler.ingest_renderer_publication(scheduler, publication);
    flush_protocol_output_with_runtime_deferred_reply_routing(
        frontend_router,
        scheduler,
        pending_runtime_deferred_replies,
        output,
    )
    .await
}

async fn flush_background_completion_input(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    input: SchedulerInput,
) -> bool {
    let (prefix_output, mut completion_output, renderer_output_predecessor) = match input {
        SchedulerInput::BackgroundNavigationCompletion(completion) => {
            materialize_background_navigation_completion_output(
                scheduler,
                completion,
                &mut scheduler_input_rx.background_event_rx,
            )
            .await
        }
        _ => unreachable!("only background completion inputs are routed here"),
    };
    // The prefix contains facts that predate the renderer Page commit,
    // including frameStartedNavigating and an early Page.navigate response.
    // Flush it before waiting on the independent renderer transport. Otherwise
    // the exact commit cursor would incorrectly reorder new-realm output in
    // front of the navigation that created that realm.
    if !prefix_output.is_empty()
        && !flush_protocol_output_with_runtime_deferred_reply_routing(
            frontend_router,
            scheduler,
            pending_runtime_deferred_replies,
            prefix_output,
        )
        .await
    {
        return false;
    }
    if !flush_renderer_publication_predecessor(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        pending_runtime_deferred_replies,
        adapter_scheduler,
        renderer_output_predecessor.as_ref(),
    )
    .await
    {
        return false;
    }
    if let Some(predecessor) = renderer_output_predecessor {
        let mut renderer_prefix =
            scheduler.complete_renderer_output_predecessor_before_runtime_response(&predecessor);
        renderer_prefix.append(completion_output);
        completion_output = renderer_prefix;
    }
    flush_protocol_output_with_runtime_deferred_reply_routing(
        frontend_router,
        scheduler,
        pending_runtime_deferred_replies,
        completion_output,
    )
    .await
}

enum RuntimeDeferredReplyFlushItem {
    Protocol(ProtocolOutputSequence),
    FinishCommand {
        output_release_permit: Option<CommandResponseFlushPermit>,
    },
}

struct RuntimeDeferredReplyCompletion {
    output: CommandTurnOutput,
    output_session_id: Option<String>,
}

impl PendingRuntimeDeferredReplyState {
    fn new(
        pending: PendingCdpCommandDispatch,

        metadata: InFlightCommandMetadata,
        output_release_permit: CommandResponseFlushPermit,
        command_context: CommandDispatchContext,
        response_tx: mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    ) -> Self {
        let output_session_id = pending.session_id().map(str::to_owned);
        Self {
            pending,

            metadata,
            output_release_permit,
            command_context,
            output_session_id,
            response_tx,
            response_task: None,
        }
    }
}

impl RuntimeDeferredReplyCompletion {
    async fn settle_exact_outputs_before_response(mut self, scheduler: &mut CdpScheduler) -> Self {
        for predecessor in self.output.take_renderer_output_dependencies() {
            assert!(
                scheduler
                    .state
                    .with_state(
                        |state| state.renderer_output_cursor_is_projected(predecessor.cursor())
                    )
                    .expect("live protocol actor state"),
                "a deferred Runtime response must not cross its renderer owner edge before its command-turn cursor is projected"
            );
            let output = scheduler
                .complete_renderer_output_predecessor_before_runtime_response(&predecessor);
            self.output.prepend_protocol_output(output);
        }
        let output =
            scheduler.project_protocol_local_command_outputs_now(self.output_session_id.as_deref());
        self.output.prepend_protocol_output(output);
        self
    }

    fn into_parts(
        self,
    ) -> (
        ProtocolOutputSequence,
        Vec<BackgroundProtocolEvent>,
        Option<CommandResponseFlushPermit>,
    ) {
        let (
            completion_output,
            post_renderer_output,
            renderer_output_boundary,
            post_response_events,
            renderer_output_predecessor,
            output_release_permit,
        ) = self.output.into_parts();
        debug_assert!(
            renderer_output_predecessor.is_empty(),
            "deferred Runtime response consumed its renderer output predecessor"
        );
        debug_assert!(
            renderer_output_boundary.is_none() && post_renderer_output.is_empty(),
            "a deferred Runtime reply cannot own a navigation renderer insertion boundary"
        );
        (
            completion_output,
            post_response_events,
            output_release_permit,
        )
    }
}

async fn flush_protocol_output_with_runtime_deferred_reply_routing(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    output: ProtocolOutputSequence,
) -> bool {
    flush_runtime_deferred_reply_queue(
        frontend_router,
        scheduler,
        pending_runtime_deferred_replies,
        VecDeque::from([RuntimeDeferredReplyFlushItem::Protocol(output)]),
    )
    .await
}

async fn flush_runtime_deferred_reply_queue(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    mut pending_flush: VecDeque<RuntimeDeferredReplyFlushItem>,
) -> bool {
    while let Some(item) = pending_flush.pop_front() {
        match item {
            RuntimeDeferredReplyFlushItem::Protocol(mut output) => {
                let command_ids =
                    pending_runtime_deferred_reply_command_ids(pending_runtime_deferred_replies);
                let Some((prefix, reply)) = output.split_next_runtime_deferred_reply(&command_ids)
                else {
                    frontend_router.enqueue_protocol_output_sequence(output);
                    continue;
                };
                frontend_router.enqueue_protocol_output_sequence(prefix);
                let advance = match reply.take_runtime_inspector_response_ready() {
                    Ok(response) => complete_runtime_deferred_reply_for_renderer_response(
                        scheduler,
                        pending_runtime_deferred_replies,
                        response,
                    )
                    .map_err(|response| {
                        route_unmatched_runtime_inspector_response(scheduler, response)
                    }),
                    Err(event) => {
                        let command_id = event
                            .protocol_message_id()
                            .expect("loose deferred reply has a command id");
                        Ok(fail_runtime_deferred_reply_for_loose_protocol_response(
                            scheduler,
                            pending_runtime_deferred_replies,
                            command_id,
                            event,
                        ))
                    }
                };
                match advance {
                    Err(mut routed) => {
                        routed.append(output);
                        pending_flush.push_front(RuntimeDeferredReplyFlushItem::Protocol(routed));
                    }
                    Ok(RuntimeDeferredReplyAdvance::Pending(mut pending)) => {
                        let mut initial =
                            take_runtime_deferred_initial_protocol_output(&mut pending);
                        initial.append(output);
                        pending_flush.push_front(RuntimeDeferredReplyFlushItem::Protocol(initial));
                        enqueue_pending_runtime_deferred_reply_state(
                            pending_runtime_deferred_replies,
                            *pending,
                        );
                    }
                    Ok(RuntimeDeferredReplyAdvance::Complete(completion)) => {
                        let completion = (*completion)
                            .settle_exact_outputs_before_response(scheduler)
                            .await;
                        enqueue_runtime_deferred_reply_completion_flush(
                            &mut pending_flush,
                            completion,
                            output,
                        );
                    }
                }
            }
            RuntimeDeferredReplyFlushItem::FinishCommand {
                output_release_permit,
            } => {
                let followup_output = finish_runtime_deferred_reply_completed_command(
                    scheduler,
                    output_release_permit,
                );
                if !followup_output.is_empty() {
                    pending_flush
                        .push_front(RuntimeDeferredReplyFlushItem::Protocol(followup_output));
                }
            }
        }
    }
    true
}

fn enqueue_runtime_deferred_reply_completion_flush(
    pending_flush: &mut VecDeque<RuntimeDeferredReplyFlushItem>,
    completion: RuntimeDeferredReplyCompletion,
    remaining_output: ProtocolOutputSequence,
) {
    let (completion_output, post_response_events, output_release_permit) = completion.into_parts();
    if !remaining_output.is_empty() {
        pending_flush.push_front(RuntimeDeferredReplyFlushItem::Protocol(remaining_output));
    }
    pending_flush.push_front(RuntimeDeferredReplyFlushItem::FinishCommand {
        output_release_permit,
    });
    if !post_response_events.is_empty() {
        pending_flush.push_front(RuntimeDeferredReplyFlushItem::Protocol(
            ProtocolOutputSequence::from_background_events(post_response_events),
        ));
    }
    pending_flush.push_front(RuntimeDeferredReplyFlushItem::Protocol(completion_output));
}

fn finish_runtime_deferred_reply_completed_command(
    scheduler: &mut CdpScheduler,
    output_release_permit: Option<CommandResponseFlushPermit>,
) -> ProtocolOutputSequence {
    if let Some(permit) = output_release_permit {
        permit.finish();
    }
    scheduler.complete_ready_protocol_residences_after_command()
}

fn pending_runtime_deferred_reply_command_ids(
    pending_runtime_deferred_replies: &VecDeque<PendingRuntimeDeferredReplyState>,
) -> Vec<u64> {
    pending_runtime_deferred_replies
        .iter()
        .filter_map(|pending| pending.pending.command_id())
        .collect()
}

fn fail_runtime_deferred_reply_for_loose_protocol_response(
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    command_id: u64,
    event: BackgroundProtocolEvent,
) -> RuntimeDeferredReplyAdvance {
    let index = pending_runtime_deferred_replies
        .iter()
        .position(|pending| pending.pending.command_id() == Some(command_id))
        .expect("loose reply was selected for a pending command");
    let pending = pending_runtime_deferred_replies
        .remove(index)
        .expect("pending runtime deferred reply index came from position()");
    let event_message = event
        .protocol_message()
        .cloned()
        .unwrap_or_else(|| event.clone().into_protocol_message());
    tracing::warn!(
        command_id,
        message = ?event_message,
        "runtime deferred reply saw a loose protocol response; deferred replies must complete through the typed renderer response receiver"
    );
    let output_session_id = pending.output_session_id;
    scheduler
        .state
        .with_state(|state| state.forget_scheduler_deferred_inspector_reply(pending.pending))
        .expect("live protocol actor state");
    let command_output = (CommandTurnOutput::new(ProtocolOutputSequence::from_background_event(
        BackgroundProtocolEvent::command_error(
            Some(command_id),
            None,
            -32000,
            "RuntimeDeferredReplyLooseProtocolResponse".to_owned(),
            None,
        ),
    )))
    .with_output_release_permit(pending.output_release_permit);
    RuntimeDeferredReplyAdvance::Complete(Box::new(RuntimeDeferredReplyCompletion {
        output: command_output,
        output_session_id,
    }))
}

// An unmatched response goes back to the caller for routing, without boxing.
#[allow(clippy::result_large_err)]
fn complete_runtime_deferred_reply_for_renderer_response(
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    response: RuntimeInspectorResponseReady,
) -> Result<RuntimeDeferredReplyAdvance, RuntimeInspectorResponseReady> {
    let command_id = response.command_id();
    let renderer_output_predecessor = response.renderer_output_predecessor();
    let Some(index) = pending_runtime_deferred_replies
        .iter()
        .position(|pending| pending.pending.command_id() == Some(command_id))
    else {
        return Err(response);
    };
    let mut pending = pending_runtime_deferred_replies
        .remove(index)
        .expect("pending runtime deferred reply index came from position()");
    scheduler
        .state
        .with_state(|state| {
            state.route_scheduler_deferred_inspector_response(&mut pending.pending, response)
        })
        .expect("live protocol actor state");
    Ok(complete_runtime_deferred_reply_state(
        scheduler,
        pending,
        renderer_output_predecessor,
    ))
}

async fn flush_runtime_deferred_reply_advance(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    advance: RuntimeDeferredReplyAdvance,
) -> bool {
    let mut pending_flush = VecDeque::new();
    match advance {
        RuntimeDeferredReplyAdvance::Pending(mut pending) => {
            let initial = take_runtime_deferred_initial_protocol_output(&mut pending);
            enqueue_pending_runtime_deferred_reply_state(
                pending_runtime_deferred_replies,
                *pending,
            );
            pending_flush.push_back(RuntimeDeferredReplyFlushItem::Protocol(initial));
        }
        RuntimeDeferredReplyAdvance::Complete(completion) => {
            let completion = (*completion)
                .settle_exact_outputs_before_response(scheduler)
                .await;
            enqueue_runtime_deferred_reply_completion_flush(
                &mut pending_flush,
                completion,
                ProtocolOutputSequence::empty(),
            );
        }
    }
    flush_runtime_deferred_reply_queue(
        frontend_router,
        scheduler,
        pending_runtime_deferred_replies,
        pending_flush,
    )
    .await
}

enum RuntimeDeferredReplyAdvance {
    Pending(Box<PendingRuntimeDeferredReplyState>),
    Complete(Box<RuntimeDeferredReplyCompletion>),
}

fn complete_runtime_deferred_reply_state(
    scheduler: &mut CdpScheduler,
    mut pending: PendingRuntimeDeferredReplyState,
    renderer_output_predecessor: Option<RendererOutputFence>,
) -> RuntimeDeferredReplyAdvance {
    let command_id = pending.pending.command_id();
    let session_id = pending.pending.session_id().map(str::to_owned);
    let completed = scheduler
        .state
        .with_state(|state| state.complete_scheduler_deferred_inspector_reply(pending.pending))
        .expect("live protocol actor state");
    match scheduler
        .complete_pending_command_dispatch_with_context(completed, &mut pending.command_context)
    {
        CommandTaskStep::Complete(output) => {
            RuntimeDeferredReplyAdvance::Complete(Box::new(RuntimeDeferredReplyCompletion {
                output: (*output)
                    .with_renderer_output_dependencies(
                        pending.command_context.take_renderer_output_dependencies(),
                    )
                    .with_renderer_output_predecessor(renderer_output_predecessor)
                    .with_output_release_permit(pending.output_release_permit),
                output_session_id: pending.output_session_id,
            }))
        }
        CommandTaskStep::Pending(next_pending)
            if next_pending.waits_for_scheduler_deferred_inspector_reply() =>
        {
            let next_state = PendingRuntimeDeferredReplyState::new(
                *next_pending,
                pending.metadata,
                pending.output_release_permit,
                pending.command_context,
                pending.response_tx,
            );
            RuntimeDeferredReplyAdvance::Pending(Box::new(next_state))
        }
        CommandTaskStep::Pending(next_pending) => {
            let pending_kind = next_pending.kind_name();
            tracing::warn!(
                pending_kind,
                "runtime deferred reply completion returned an unexpected pending command"
            );
            RuntimeDeferredReplyAdvance::Complete(Box::new(RuntimeDeferredReplyCompletion {
                output: (runtime_deferred_reply_unexpected_pending_output(
                    command_id,
                    session_id.as_deref(),
                    pending_kind,
                ))
                .with_renderer_output_dependencies(
                    pending.command_context.take_renderer_output_dependencies(),
                )
                .with_renderer_output_predecessor(renderer_output_predecessor)
                .with_output_release_permit(pending.output_release_permit),
                output_session_id: pending.output_session_id,
            }))
        }
    }
}

fn runtime_deferred_reply_unexpected_pending_output(
    command_id: Option<u64>,
    session_id: Option<&str>,
    pending_kind: &str,
) -> CommandTurnOutput {
    CommandTurnOutput::new(ProtocolOutputSequence::from_background_event(
        BackgroundProtocolEvent::command_error(
            command_id,
            session_id,
            -32000,
            "RuntimeDeferredReplyUnexpectedPending".to_owned(),
            Some(json!({
                "pendingKind": pending_kind,
            })),
        ),
    ))
}

async fn handle_adapter_scheduler_input(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    input: ProtocolAdapterSchedulerInput,
) -> bool {
    let advance = adapter_scheduler.advance_input(scheduler, input);
    deliver_adapter_scheduler_advance(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        adapter_scheduler,
        pending_runtime_deferred_replies,
        advance,
    )
    .await
}

async fn deliver_adapter_scheduler_advance(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    advance: ProtocolAdapterSchedulerAdvance<CdpReply>,
) -> bool {
    let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
    let (kind, ok) = match advance {
        ProtocolAdapterSchedulerAdvance::Idle => ("idle", true),
        ProtocolAdapterSchedulerAdvance::ProtocolResidenceCompleted(output) => {
            let ok = flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await;
            ("protocol_residence_completed", ok)
        }
        ProtocolAdapterSchedulerAdvance::Delivery(delivery) => {
            let FencedDelivery {
                dependencies: _dependencies,
                payload,
            } = delivery;
            let ok = match payload {
                CdpReply::Command(command) => {
                    deliver_completed_command_output(
                        frontend_router,
                        scheduler,
                        scheduler_input_rx,
                        pending_runtime_deferred_replies,
                        adapter_scheduler,
                        &command.metadata,
                        command.output,
                    )
                    .await
                }
                CdpReply::RuntimeInspector(response) => {
                    handle_deferred_runtime_inspector_response_result(
                        frontend_router,
                        scheduler,
                        pending_runtime_deferred_replies,
                        *response,
                    )
                    .await
                }
            };
            ("cdp_reply_delivered", ok)
        }
    };
    if let Some(started) = trace_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "protocol_adapter_input_done",
            advance = kind,
            ok,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
    ok
}

fn enqueue_pending_runtime_deferred_reply_state(
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    mut pending: PendingRuntimeDeferredReplyState,
) {
    if let Some(command_id) = pending.pending.command_id()
        && let Some(response_rx) = pending
            .pending
            .take_scheduler_deferred_inspector_reply_receiver()
    {
        let session_id = pending.pending.session_id().map(str::to_owned);
        pending.response_task = Some(start_deferred_runtime_inspector_response_wait(
            command_id,
            session_id,
            response_rx,
            &pending.response_tx,
        ));
    }
    pending_runtime_deferred_replies.push_back(pending);
}

fn take_runtime_deferred_initial_protocol_output(
    pending: &mut PendingRuntimeDeferredReplyState,
) -> ProtocolOutputSequence {
    ProtocolOutputSequence::from_background_events(
        pending
            .pending
            .take_scheduler_deferred_inspector_reply_events(),
    )
}

fn start_deferred_runtime_inspector_response_wait(
    command_id: u64,
    session_id: Option<String>,
    response_rx: RuntimeInspectorAsyncCompletionReceiver,
    response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
) -> CommandWaitTask {
    let response_tx = response_tx.clone();
    spawn_owned_wait(response_rx, move |response| {
        let response = match response {
            Ok(response) => response.map_err(|error| {
                anyhow::Error::new(error).context("RuntimeDeferredInspectorResponseCanceled")
            }),
            Err(failure) => Err(failure.into()),
        };
        let _ = response_tx.send(RuntimeInspectorResponseReady::new(
            command_id,
            session_id.as_deref(),
            response,
        ));
    })
}

async fn handle_deferred_runtime_inspector_response_result(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    result: RuntimeInspectorResponseReady,
) -> bool {
    match complete_runtime_deferred_reply_for_renderer_response(
        scheduler,
        pending_runtime_deferred_replies,
        result,
    ) {
        Ok(advance) => {
            flush_runtime_deferred_reply_advance(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                advance,
            )
            .await
        }
        Err(response) => {
            let output = route_unmatched_runtime_inspector_response(scheduler, response);
            if output.is_empty() {
                return true;
            }
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
    }
}

fn route_unmatched_runtime_inspector_response(
    scheduler: &mut CdpScheduler,
    response: RuntimeInspectorResponseReady,
) -> ProtocolOutputSequence {
    let command_id = response.command_id();
    let output = scheduler.route_registered_runtime_inspector_response(response);
    if output.is_empty() {
        tracing::debug!(
            command_id,
            "dropping renderer runtime response without pending command or registered listener"
        );
    }
    output
}

fn command_metadata(command: &ParsedCdpCommand) -> InFlightCommandMetadata {
    let request = command.request();
    InFlightCommandMetadata {
        method: Some(command.method().to_owned()),
        id: Some(request.id()),
        session_id: request.session_id().map(str::to_owned),
        started: moli_trace::cdp_runtime_trace_enabled().then(Instant::now),
        command_output_session_id: command.command_output_session_id().map(str::to_owned),
        internal_response: None,
    }
}

fn take_next_in_flight_command_token(next_token: &mut u64) -> u64 {
    let token = *next_token;
    *next_token = next_token
        .checked_add(1)
        .expect("in-flight CDP command token space exhausted");
    token
}

fn start_pending_command_wait(
    token: u64,
    turn: u64,
    pending: PendingCdpCommandDispatch,
    completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
) -> CommandWaitTask {
    spawn_command_wait(
        CommandWaitIdentity { token, turn },
        async move { CompletedActorWork::Command(pending.wait().await) },
        completion_tx,
    )
}

fn trace_in_flight_command(
    metadata: &InFlightCommandMetadata,
    stage: &'static str,
    elapsed: Option<std::time::Duration>,
    messages: Option<usize>,
    ok: Option<bool>,
) {
    if !moli_trace::cdp_runtime_trace_enabled() {
        return;
    }
    let elapsed_us = elapsed.map(|duration| duration.as_micros());
    tracing::info!(
        target: "moli_cdp_runtime",
        stage = stage,
        method = metadata.method.as_deref().unwrap_or("<parse-error>"),
        id = ?metadata.id,
        session_id = ?metadata.session_id,
        elapsed_us = ?elapsed_us,
        messages = ?messages,
        ok = ?ok,
    );
}

#[allow(clippy::too_many_arguments)]
async fn handle_frontend_command(
    frontend_command: CdpFrontendCommand,
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    blocked_commands: &mut VecDeque<BlockedCommandDispatch>,
    next_in_flight_command_token: &mut u64,
    owner_lifecycle: Option<&CdpOwnerActorLifecycle>,
) -> bool {
    let CdpFrontendCommand {
        frontend_id,
        command,
    } = frontend_command;
    let Some(prepared) = frontend_router.prepare_command(frontend_id, command) else {
        return true;
    };
    let command = match prepared {
        CdpPreparedFrontendCommand::Command(command) => command,
        CdpPreparedFrontendCommand::TargetMessage {
            frontend_id,
            acknowledgements,
            command,
        } => {
            for message in acknowledgements {
                frontend_router.enqueue_immediate_response(frontend_id, message);
            }
            let Some(command) = command else {
                return true;
            };
            command
        }
        CdpPreparedFrontendCommand::ImmediateResponse {
            frontend_id,
            message,
        } => {
            frontend_router.enqueue_immediate_response(frontend_id, message);
            return true;
        }
    };
    trace_command(&command, "frontend_command_received", None, None, None);
    if let Some(owner_lifecycle) = owner_lifecycle
        && super::instance_command::handle_instance_command(
            &command,
            frontend_router,
            &owner_lifecycle.instance_control,
        )
        .await
    {
        return true;
    }
    let metadata = command_metadata(&command);
    handle_client_command_with_interleaved_output(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        command,
        metadata,
        pending_runtime_deferred_replies,
        deferred_runtime_response_tx,
        adapter_scheduler,
        pending_command_completion_tx,
        in_flight_commands,
        blocked_commands,
        next_in_flight_command_token,
    )
    .await
}

async fn handle_client_command_with_interleaved_output(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    command: ParsedCdpCommand,
    metadata: InFlightCommandMetadata,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    blocked_commands: &mut VecDeque<BlockedCommandDispatch>,
    next_in_flight_command_token: &mut u64,
) -> bool {
    let probe_method = moli_trace::command_probe_enabled().then(|| command.method().to_owned());
    if let Some(method) = probe_method.as_deref() {
        tracing::info!(method, "CMD_PROBE_COMMAND_RECEIVED");
    }
    if command.renderer_access() == moli_protocol_cdp::CdpRendererCommandAccess::MainThread
        && blocked_commands
            .iter()
            .any(|blocked| blocked.command.session_id() == command.session_id())
    {
        trace_command(
            &command,
            "command_queued_behind_background_navigation_blocked_command",
            None,
            None,
            None,
        );
        blocked_commands.push_back(BlockedCommandDispatch { command, metadata });
        return drain_blocked_commands_after_navigation_gate(
            frontend_router,
            scheduler,
            scheduler_input_rx,
            pending_runtime_deferred_replies,
            deferred_runtime_response_tx,
            adapter_scheduler,
            pending_command_completion_tx,
            in_flight_commands,
            blocked_commands,
            next_in_flight_command_token,
        )
        .await;
    }
    match scheduler.start_command_or_request_background_navigation_flush(&command) {
        CommandStartAction::NeedsBackgroundNavigationFlush => {
            trace_command(
                &command,
                "command_blocked_by_background_navigation",
                None,
                None,
                None,
            );
            blocked_commands.push_back(BlockedCommandDispatch { command, metadata });
            true
        }
        CommandStartAction::Dispatch {
            step,
            output_release_permit,
            command_context,
        } => {
            start_ready_command_dispatch(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                &command,
                metadata,
                step,
                output_release_permit,
                command_context,
                pending_runtime_deferred_replies,
                deferred_runtime_response_tx,
                adapter_scheduler,
                pending_command_completion_tx,
                in_flight_commands,
                next_in_flight_command_token,
            )
            .await
        }
    }
}

async fn start_ready_command_dispatch(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    command: &ParsedCdpCommand,
    metadata: InFlightCommandMetadata,
    step: CommandTaskStep,
    output_release_permit: CommandResponseFlushPermit,
    mut command_context: CommandDispatchContext,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    next_in_flight_command_token: &mut u64,
) -> bool {
    trace_command(command, "command_dispatch_selected", None, None, None);
    match step {
        CommandTaskStep::Complete(output) => {
            trace_command(command, "command_dispatch_complete_sync", None, None, None);
            let output = (*output)
                .with_renderer_output_dependencies(
                    command_context.take_renderer_output_dependencies(),
                )
                .with_output_release_permit(output_release_permit);
            flush_completed_command_output(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                &metadata,
                output,
            )
            .await
        }
        CommandTaskStep::Pending(pending)
            if pending.waits_for_scheduler_deferred_inspector_reply() =>
        {
            trace_command(
                command,
                "command_dispatch_pending_deferred_runtime_reply",
                None,
                None,
                None,
            );
            let mut pending = PendingRuntimeDeferredReplyState::new(
                *pending,
                metadata,
                output_release_permit,
                command_context,
                deferred_runtime_response_tx.clone(),
            );
            let session_id = pending.pending.session_id().map(str::to_owned);
            let mut output = take_runtime_deferred_initial_protocol_output(&mut pending);
            output.append(
                scheduler.project_protocol_local_command_outputs_now(session_id.as_deref()),
            );
            enqueue_pending_runtime_deferred_reply_state(pending_runtime_deferred_replies, pending);
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
        CommandTaskStep::Pending(pending) => {
            trace_command(command, "command_dispatch_pending", None, None, None);
            let token = take_next_in_flight_command_token(next_in_flight_command_token);
            let owner_session_id = if pending.continues_after_session_detachment() {
                None
            } else {
                pending
                    .session_id()
                    .map(str::to_owned)
                    .or_else(|| metadata.session_id.clone())
            };
            let wait_lifetime = pending.wait_lifetime();
            let wait_task =
                start_pending_command_wait(token, 0, *pending, pending_command_completion_tx);
            in_flight_commands.insert(
                token,
                InFlightWork::Command(Box::new(InFlightCommandState {
                    metadata,

                    output_release_permit,
                    command_context,
                    pending_turn: 0,
                    owner_session_id,
                    wait_lifetime,
                    wait_task,
                })),
            );
            true
        }
    }
}

async fn drain_blocked_commands_after_navigation_gate(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    blocked_commands: &mut VecDeque<BlockedCommandDispatch>,
    next_in_flight_command_token: &mut u64,
) -> bool {
    // Preserve each Session's Main-thread admission order, without making a
    // suspended Session the predecessor of every other Session in this actor.
    let mut waiting_sessions = std::collections::HashSet::new();
    for _ in 0..blocked_commands.len() {
        let blocked = blocked_commands
            .pop_front()
            .expect("bounded admission snapshot");
        let session = blocked.command.session_id().map(str::to_owned);
        if waiting_sessions.contains(&session)
            || scheduler.command_waits_for_navigation_flush(&blocked.command)
        {
            trace_command(
                &blocked.command,
                "blocked_command_still_waiting_for_background_navigation",
                None,
                None,
                None,
            );
            waiting_sessions.insert(session);
            blocked_commands.push_back(blocked);
            continue;
        }
        match scheduler.start_command_or_request_background_navigation_flush(&blocked.command) {
            CommandStartAction::NeedsBackgroundNavigationFlush => {
                trace_command(
                    &blocked.command,
                    "blocked_command_still_waiting_for_background_navigation",
                    None,
                    None,
                    None,
                );
                waiting_sessions.insert(session);
                blocked_commands.push_back(blocked);
                continue;
            }
            CommandStartAction::Dispatch {
                step,
                output_release_permit,
                command_context,
            } => {
                if !start_ready_command_dispatch(
                    frontend_router,
                    scheduler,
                    scheduler_input_rx,
                    &blocked.command,
                    blocked.metadata,
                    step,
                    output_release_permit,
                    command_context,
                    pending_runtime_deferred_replies,
                    deferred_runtime_response_tx,
                    adapter_scheduler,
                    pending_command_completion_tx,
                    in_flight_commands,
                    next_in_flight_command_token,
                )
                .await
                {
                    return false;
                }
            }
        }
    }
    true
}

async fn flush_completed_command_output(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    metadata: &InFlightCommandMetadata,
    mut output: CommandTurnOutput,
) -> bool {
    if !output.renderer_output_dependencies().is_empty() {
        scheduler.queues.enqueue_delivery(FencedDelivery {
            dependencies: output.take_renderer_output_dependencies(),
            payload: CdpReply::Command(Box::new(CompletedCommandReply {
                metadata: metadata.clone(),
                output,
            })),
        });
        return true;
    }
    deliver_completed_command_output(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        pending_runtime_deferred_replies,
        adapter_scheduler,
        metadata,
        output,
    )
    .await
}

async fn deliver_completed_command_output(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    metadata: &InFlightCommandMetadata,
    mut output: CommandTurnOutput,
) -> bool {
    // Hold the renderer leases through delivery of the reply.
    let _renderer_output_dependencies = output.take_renderer_output_dependencies();
    output.prepend_protocol_output(
        scheduler.project_protocol_local_command_outputs_now(
            metadata.command_output_session_id.as_deref(),
        ),
    );
    let after_delivery = output.take_after_delivery();
    let (
        mut protocol_output,
        post_renderer_output,
        renderer_output_boundary,
        post_response_events,
        renderer_output_predecessor,
        output_release_permit,
    ) = output.into_parts();
    debug_assert!(
        renderer_output_predecessor.is_empty(),
        "command response consumed its exact renderer output predecessor before decomposition"
    );
    let internal_response =
        take_internal_command_response(metadata, &mut protocol_output, frontend_router, scheduler);
    let messages = protocol_output.len();
    let post_response_event_count = post_response_events.len();
    let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
    if trace_started.is_some() {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "command_output_flush_start",
            messages,
            post_response_events = post_response_event_count,
        );
    }
    if !flush_protocol_output_with_runtime_deferred_reply_routing(
        frontend_router,
        scheduler,
        pending_runtime_deferred_replies,
        protocol_output,
    )
    .await
    {
        return false;
    }
    if !flush_renderer_publication_predecessor(
        frontend_router,
        scheduler,
        scheduler_input_rx,
        pending_runtime_deferred_replies,
        adapter_scheduler,
        renderer_output_boundary.as_ref(),
    )
    .await
    {
        return false;
    }
    if let Some(renderer_output_boundary) = renderer_output_boundary {
        let boundary_output = scheduler
            .complete_renderer_output_predecessor_before_runtime_response(
                &renderer_output_boundary,
            );
        if !boundary_output.is_empty()
            && !flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                boundary_output,
            )
            .await
        {
            return false;
        }
    }
    if !post_renderer_output.is_empty()
        && !flush_protocol_output_with_runtime_deferred_reply_routing(
            frontend_router,
            scheduler,
            pending_runtime_deferred_replies,
            post_renderer_output,
        )
        .await
    {
        return false;
    }
    if !post_response_events.is_empty()
        && !flush_protocol_output_with_runtime_deferred_reply_routing(
            frontend_router,
            scheduler,
            pending_runtime_deferred_replies,
            ProtocolOutputSequence::from_background_events(post_response_events),
        )
        .await
    {
        return false;
    }
    if let Some(permit) = output_release_permit {
        permit.finish();
    }
    let followup_output = scheduler.complete_ready_protocol_residences_after_command();
    if !followup_output.is_empty()
        && !flush_protocol_output_with_runtime_deferred_reply_routing(
            frontend_router,
            scheduler,
            pending_runtime_deferred_replies,
            followup_output,
        )
        .await
    {
        return false;
    }
    if let Some(started) = trace_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "command_output_flush_done",
            messages,
            post_response_events = post_response_event_count,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
    if let Some(mut response) = internal_response
        && let Some(completion) = metadata
            .internal_response
            .as_ref()
            .and_then(|slot| slot.borrow_mut().take())
    {
        if let Ok(result) = &mut response {
            result.registration = completion.registration.map(|registration| {
                register_internal_command_frontend(
                    registration,
                    &result.response,
                    frontend_router,
                    scheduler,
                )
            });
        }
        let _ = completion.sender.send(response);
    }
    if let Some(complete) = after_delivery {
        complete();
    }
    trace_in_flight_command(
        metadata,
        "command_done",
        metadata.started.map(|started| started.elapsed()),
        None,
        Some(true),
    );
    true
}

fn register_internal_command_frontend(
    registration: CdpFrontendRegistration,
    response: &Value,
    router: &CdpFrontendRouter,
    scheduler: &CdpScheduler,
) -> Result<()> {
    let session = response
        .pointer("/result/sessionId")
        .and_then(Value::as_str)
        .context("CDP frontend attach returned no session")?;
    anyhow::ensure!(
        scheduler
            .state
            .with_state(|state| state.has_attached_devtools_session(session))
            .expect("live protocol actor state")
            && !scheduler
                .state
                .with_state(|state| state.session_is_closing(session))
                .expect("live protocol actor state"),
        "CDP frontend session closed before registration"
    );
    match registration {
        CdpFrontendRegistration::Browser { frontend_id, sink } => {
            router.register_browser_frontend(frontend_id, session.to_owned(), sink)
        }
        CdpFrontendRegistration::Target {
            frontend_id,
            target_id,
            sink,
        } => router.register_target_frontend(frontend_id, target_id, session.to_owned(), sink),
    }
}

fn take_internal_command_response(
    metadata: &InFlightCommandMetadata,
    output: &mut ProtocolOutputSequence,
    frontend_router: &CdpFrontendRouter,
    scheduler: &CdpScheduler,
) -> Option<Result<CdpInternalCommandResult>> {
    metadata.internal_response.as_ref()?;
    let mut response = None;
    let mut passthrough = Vec::new();
    for event in std::mem::take(output).into_background_events() {
        if event.protocol_message_id() == metadata.id {
            assert!(response.is_none(), "an internal command completes once");
            response = Some(event.into_protocol_message());
        } else {
            passthrough.push(event);
        }
    }
    *output = ProtocolOutputSequence::from_background_events(passthrough);
    Some((|| {
        let response = response.context("CDP internal command returned no response")?;
        let resource = match metadata.method.as_deref() {
            Some("Target.attachToBrowserTarget" | "Target.attachToTarget") => response
                .pointer("/result/sessionId")
                .and_then(Value::as_str)
                .map(|session| CdpControlResource::Session(session.to_owned())),
            Some("Target.createTarget") => response
                .pointer("/result/targetId")
                .and_then(Value::as_str)
                .map(|target| CdpControlResource::Target(target.to_owned())),
            _ => None,
        };
        let rollback = resource.map(|resource| {
            let completion = metadata.internal_response.as_ref().unwrap().borrow();
            let completion = completion.as_ref().unwrap();
            let resource = match (resource, completion.registration.as_ref()) {
                (
                    CdpControlResource::Session(session_id),
                    Some(CdpFrontendRegistration::Browser { frontend_id, .. }),
                ) => CdpControlResource::BrowserFrontend {
                    session_id,
                    frontend_id: *frontend_id,
                },
                (
                    CdpControlResource::Session(session_id),
                    Some(CdpFrontendRegistration::Target { frontend_id, .. }),
                ) => CdpControlResource::TargetFrontend {
                    session_id,
                    frontend_id: *frontend_id,
                },
                (resource, _) => resource,
            };
            CdpControlResourceLease::new(completion.owner.clone(), resource)
        });
        if metadata.method.as_deref() == Some("Target.attachToBrowserTarget")
            && let Some(session) = response
                .pointer("/result/sessionId")
                .and_then(Value::as_str)
        {
            frontend_router
                .register_private_session(session.to_owned())
                .context("failed to register CDP internal control session")?;
        }
        let created_target = if metadata.method.as_deref() == Some("Target.createTarget") {
            response
                .pointer("/result/targetId")
                .and_then(Value::as_str)
                .map(|target_id| {
                    let tab_target_id = scheduler
                        .state
                        .with_state(|state| state.tab_target_id_for_page_target_id(target_id))
                        .expect("live protocol actor state")
                        .context("created page target has no tab target")?;
                    Ok::<_, anyhow::Error>(CdpCreatedTarget {
                        page_target_id: target_id.to_owned(),
                        tab_target_id: tab_target_id.to_owned(),
                    })
                })
                .transpose()?
        } else {
            None
        };
        Ok(CdpInternalCommandResult {
            response,
            created_target,
            registration: None,
            rollback,
        })
    })())
}

async fn handle_pending_command_completion(
    frontend_router: &CdpFrontendRouter,
    scheduler: &mut CdpScheduler,
    scheduler_input_rx: &mut SchedulerInputReceivers,
    pending_runtime_deferred_replies: &mut VecDeque<PendingRuntimeDeferredReplyState>,
    deferred_runtime_response_tx: &mpsc::UnboundedSender<RuntimeInspectorResponseReady>,
    adapter_scheduler: &mut ProtocolAdapterScheduler,
    pending_command_completion_tx: &mpsc::UnboundedSender<PendingCommandCompletion>,
    in_flight_commands: &mut InFlightCommands,
    completion: PendingCommandCompletion,
) -> bool {
    let identity = completion.identity;
    if in_flight_commands
        .get(&identity.token)
        .is_none_or(|state| state.turn() != identity.turn)
    {
        tracing::debug!(
            token = identity.token,
            turn = identity.turn,
            "dropping stale pending command completion without matching actor state"
        );
        return true;
    }
    let work = in_flight_commands
        .remove(&identity.token)
        .expect("matching in-flight work");
    let mut state = match work {
        InFlightWork::FrontendControl(_) => {
            if let Err(error) = completion.result {
                tracing::warn!(token = identity.token, %error, "frontend control workflow failed");
            }
            return true;
        }
        #[cfg(feature = "ace-protocol")]
        InFlightWork::AcePageTask(state) => {
            return ace_page_tasks::complete(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                pending_command_completion_tx,
                in_flight_commands,
                state,
                completion,
            )
            .await;
        }
        InFlightWork::Command(state) => state,
    };
    let completion = CommandWaitCompletion {
        identity,
        result: completion.result.map(|completed| match completed {
            CompletedActorWork::Command(completed) => completed,
            CompletedActorWork::FrontendControl => {
                unreachable!("command wait completed as control work")
            }
            #[cfg(feature = "ace-protocol")]
            CompletedActorWork::AcePageTask(_) => {
                unreachable!("command wait completed as ACE page task work")
            }
        }),
    };
    // A successful result may already be queued when its handler is disabled.
    // Aborting a finished task cannot revoke that result; validate the same
    // lifetime again before any domain completion can mutate protocol state.
    let result = if state
        .wait_lifetime
        .as_ref()
        .is_some_and(|lifetime| !lifetime.is_active())
    {
        drop(completion.result);
        Err(CommandWaitFailure::Cancelled)
    } else {
        completion.result
    };
    let completion_kind = result
        .as_ref()
        .map_or("WaitFailure", |completed| completed.kind_name());
    if moli_trace::cdp_runtime_trace_enabled() {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "command_pending_wait_done",
            pending_turn = state.pending_turn,
            pending_kind = completion_kind,
        );
    }
    let complete_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
    let step = match result {
        Ok(completed) => scheduler
            .complete_pending_command_dispatch_with_context(completed, &mut state.command_context),
        Err(failure) => scheduler.complete_failed_command_wait_with_context(
            state.metadata.id,
            state.metadata.session_id.as_deref(),
            failure.message(),
            &mut state.command_context,
        ),
    };
    if let Some(started) = complete_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "command_pending_complete_done",
            pending_turn = state.pending_turn,
            pending_kind = completion_kind,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
    match step {
        CommandTaskStep::Pending(pending)
            if pending.waits_for_scheduler_deferred_inspector_reply() =>
        {
            let mut pending = PendingRuntimeDeferredReplyState::new(
                *pending,
                state.metadata,
                state.output_release_permit,
                state.command_context,
                deferred_runtime_response_tx.clone(),
            );
            let session_id = pending.pending.session_id().map(str::to_owned);
            let mut output = take_runtime_deferred_initial_protocol_output(&mut pending);
            output.append(
                scheduler.project_protocol_local_command_outputs_now(session_id.as_deref()),
            );
            enqueue_pending_runtime_deferred_reply_state(pending_runtime_deferred_replies, pending);
            flush_protocol_output_with_runtime_deferred_reply_routing(
                frontend_router,
                scheduler,
                pending_runtime_deferred_replies,
                output,
            )
            .await
        }
        CommandTaskStep::Pending(pending) => {
            if moli_trace::cdp_runtime_trace_enabled() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "command_pending_requeued",
                    pending_turn = state.pending_turn,
                    pending_kind = pending.kind_name(),
                );
            }
            state.pending_turn = state
                .pending_turn
                .checked_add(1)
                .expect("pending command turn space exhausted");
            if pending.continues_after_session_detachment() {
                state.owner_session_id = None;
            }
            // A protected completion/recovery owns its admitted resources.
            // Do not keep cancelling it with the previous wait's retired owner.
            state.wait_lifetime = pending.wait_lifetime();
            let token = identity.token;
            state.wait_task = start_pending_command_wait(
                token,
                state.pending_turn,
                *pending,
                pending_command_completion_tx,
            );
            in_flight_commands.insert(token, InFlightWork::Command(state));
            true
        }
        CommandTaskStep::Complete(output) => {
            if moli_trace::cdp_runtime_trace_enabled() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "command_pending_complete_final",
                    pending_turn = state.pending_turn,
                );
            }
            let output = (*output)
                .with_renderer_output_dependencies(
                    state.command_context.take_renderer_output_dependencies(),
                )
                .with_output_release_permit(state.output_release_permit);
            flush_completed_command_output(
                frontend_router,
                scheduler,
                scheduler_input_rx,
                pending_runtime_deferred_replies,
                adapter_scheduler,
                &state.metadata,
                output,
            )
            .await
        }
    }
}

async fn materialize_background_navigation_completion_output(
    scheduler: &mut CdpScheduler,
    completion: BackgroundNavigationCompletion,
    background_event_rx: &mut CdpBackgroundEventReceiver,
) -> (
    ProtocolOutputSequence,
    ProtocolOutputSequence,
    Option<moli_core::RendererOutputFence>,
) {
    let timing_started = moli_trace::cdp_nav_timing_enabled().then(Instant::now);
    if timing_started.is_some() {
        tracing::info!(
            target: "moli_cdp_nav_timing",
            url = %completion.requested_url(),
            kind = completion.kind(),
            stage = "background_completion_actor_recv",
        );
    }
    let (prefix, completion, renderer_output_predecessor) = scheduler
        .materialize_background_navigation_completion_with_progress_barrier(
            completion,
            background_event_rx,
        );
    if let Some(started) = timing_started {
        tracing::info!(
            target: "moli_cdp_nav_timing",
            stage = "background_completion_actor_materialized",
            prefix_messages = prefix.len(),
            completion_messages = completion.len(),
            phase_ms = started.elapsed().as_millis(),
        );
    }
    (prefix, completion, renderer_output_predecessor)
}

fn trace_scheduler_input(input: &SchedulerInput, stage: &'static str) {
    if !moli_trace::cdp_runtime_trace_enabled() {
        return;
    }
    tracing::info!(
        target: "moli_cdp_runtime",
        stage = stage,
        input = scheduler_input_kind(input),
    );
}

fn scheduler_input_kind(input: &SchedulerInput) -> &'static str {
    match input {
        SchedulerInput::ProtocolStateEventsReady => "protocol_state_events_ready",
        SchedulerInput::ProtocolWorkCompletion(_) => "protocol_work_completion",
        SchedulerInput::DocumentActivityCompletion(_) => "document_activity_completion",
        SchedulerInput::BackgroundNavigationCompletion(_) => "background_navigation_completion",
        SchedulerInput::BackgroundEvent(_) => "background_event",
        SchedulerInput::DeferredRuntimeInspectorResponse(_) => {
            "deferred_runtime_inspector_response"
        }
        SchedulerInput::RendererPublication(_) => "renderer_publication",
        SchedulerInput::AdapterScheduler(ProtocolAdapterSchedulerInput::Turn) => {
            "protocol_adapter_turn"
        }
    }
}

fn trace_command(
    command: &ParsedCdpCommand,
    stage: &'static str,
    elapsed: Option<std::time::Duration>,
    messages: Option<usize>,
    ok: Option<bool>,
) {
    if !moli_trace::cdp_runtime_trace_enabled() {
        return;
    }
    let request = command.request();
    let method = command.method();
    let id = request.id();
    let session_id = request.session_id();
    let elapsed_us = elapsed.map(|duration| duration.as_micros());
    tracing::info!(
        target: "moli_cdp_runtime",
        stage = stage,
        method = method,
        id = ?id,
        session_id = ?session_id,
        elapsed_us = ?elapsed_us,
        messages = ?messages,
        ok = ?ok,
    );
}

#[cfg(test)]
mod tests {
    use moli_core::RendererRuntimeInspectorAsyncCompletion;
    use moli_protocol::CdpConnection;
    use moli_protocol_cdp::CdpFrontendRequest;
    use serde_json::json;

    use super::*;
    use crate::cdp_scheduler::command_task::CommandWaitFailure;

    fn empty_scheduler_inputs() -> SchedulerInputReceivers {
        let (_background_event_tx, background_event_rx) = mpsc::unbounded_channel();
        let (_navigation_tx, background_navigation_completion_rx) = mpsc::unbounded_channel();
        let (_renderer_tx, renderer_publication_rx) =
            moli_core::renderer_output_transport_channel();
        let (_activity_tx, document_activity_completion_rx) = mpsc::unbounded_channel();
        SchedulerInputReceivers::new(CdpSchedulerEventReceivers {
            state_events_ready: Default::default(),
            protocol_work_completion_rx: mpsc::unbounded_channel().1,
            document_activity_completion_rx,
            background_event_rx,
            background_navigation_completion_rx,
            renderer_publication_rx,
        })
    }

    #[tokio::test]
    async fn actor_delivers_ready_fenced_reply_before_draining_input_backlogs() {
        use moli_core::{
            PageId, RendererOutputCursor, RendererOutputItem, RendererOutputPublication,
            RendererOutputRecord, RendererOutputStreamControl, RendererOutputStreamIdentity,
            RendererProtocolObservation,
        };
        const BACKLOG: u64 = 32;
        const BACKGROUND_METHOD: &str = "Runtime.bindingCalled";
        const REPLY_ID: i64 = -100;
        tokio::task::LocalSet::new()
            .run_until(async {
                for (command_backlog, renderer_backlog, background_backlog, depends_on_another_stream) in [
                    (true, false, false, false),
                    (false, true, false, false),
                    (true, true, false, false),
                    (true, true, false, true),
                    (false, false, true, false),
                    (false, true, true, false),
                    (true, true, true, false),
                ] {
                    let stream = RendererOutputStreamIdentity::new_page_for_protocol_test(
                        PageId::new_for_testing(181),
                    );
                    let cursor = move |sequence| RendererOutputCursor::new_for_test(stream, sequence);
                    let publication = |sequence| {
                        RendererOutputPublication::new_for_test(
                            cursor(sequence),
                            vec![RendererOutputRecord::new_for_test(
                                RendererOutputItem::Observation(
                                    RendererProtocolObservation::RuntimeLifecycleError {
                                        text: "fixture Renderer output".to_owned(),
                                        execution_context_id: None,
                                    },
                                ),
                            )],
                        )
                        .into()
                    };
                    let mut connection = CdpConnection::new();
                    moli_protocol::test_support::bind_renderer_page_output_stream_to_retired_owner(
                        &mut connection,
                        stream,
                    );
                    let (mut scheduler, protocol_work_completion_rx) =
                        CdpScheduler::new_with_delivery(connection);
                    scheduler.ingest_renderer_publication(
                        RendererOutputStreamControl::Opened { stream }.into(),
                    );
                    if !renderer_backlog || depends_on_another_stream {
                        scheduler.ingest_renderer_publication(publication(1));
                    }
                    if depends_on_another_stream {
                        let predecessor = RendererOutputCursor::new_for_test(
                            RendererOutputStreamIdentity::new_page_for_protocol_test(
                                PageId::new_for_testing(182),
                            ),
                            1,
                        );
                        let event = |method| {
                            ProtocolOutputSequence::from_background_event(
                                BackgroundProtocolEvent::inspector_message(
                                    json!({"method": method, "sessionId": "browser-session"}),
                                    None,
                                ),
                            )
                        };
                        scheduler.queues.enqueue_renderer_output_publication(
                            cursor(1),
                            event("Runtime.consoleAPICalled"),
                        );
                        scheduler.queues.enqueue_renderer_output_publication(
                            predecessor,
                            event("Page.frameNavigated"),
                        );
                        scheduler.queues.bind_renderer_delivery_predecessor(
                            cursor(1),
                            Some(predecessor),
                        );
                    }
                    let state = scheduler.state.handle();
                    let (permit, flush_context) = state
                        .with_state(|state| state.begin_command_response_flush_permit())
                        .unwrap();
                    let flushed = moli_protocol::test_support::command_response_flush_observer(
                        &flush_context,
                    );
                    let (after_delivery, delivered) = oneshot::channel();
                    let router = CdpFrontendRouter::new();
                    let (sink, mut writer) =
                        crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(
                            2 * BACKLOG as usize + 3,
                        );
                    router
                        .register_browser_frontend(1, "browser-session".into(), sink)
                        .unwrap();
                    let request = CdpFrontendRequest::parse_str(
                        &json!({"id": REPLY_ID, "method": "Browser.getVersion"}).to_string(),
                    );
                    let Some(CdpPreparedFrontendCommand::Command(command)) =
                        router.prepare_command(1, request)
                    else {
                        panic!("fixture command has a registered frontend");
                    };
                    let metadata = command_metadata(&command);
                    let mut output = CommandTurnOutput::new(
                        ProtocolOutputSequence::from_background_event(
                            BackgroundProtocolEvent::command_success(
                                metadata.id,
                                metadata.session_id.as_deref(),
                                json!({}),
                            ),
                        ),
                    )
                    .with_renderer_output_predecessor(Some(RendererOutputFence::new_for_test(
                        cursor(1),
                    )))
                    .with_output_release_permit(permit)
                    .with_after_delivery(move || {
                        let tail_projected = state
                            .with_state(|state| state.renderer_output_cursor_is_projected(cursor(BACKLOG)))
                            .unwrap();
                        after_delivery.send(tail_projected).expect("fixture waits for the callback");
                    });
                    scheduler.queues.enqueue_delivery(FencedDelivery {
                        dependencies: output.take_renderer_output_dependencies(),
                        payload: CdpReply::Command(Box::new(CompletedCommandReply {
                            metadata,
                            output,
                        })),
                    });

                    let (control_tx, control_rx) = mpsc::unbounded_channel();
                    let (command_tx, command_rx) = mpsc::channel(BACKLOG as usize);
                    let (renderer_tx, renderer_publication_rx) =
                        moli_core::renderer_output_transport_channel();
                    if command_backlog {
                        for id in 1..=BACKLOG {
                            command_tx
                                .try_send(CdpFrontendCommand {
                                    frontend_id: 1,
                                    command: CdpFrontendRequest::parse_str(
                                        &json!({"id": id, "method": "Browser.getVersion"}).to_string(),
                                    ),
                                })
                                .unwrap_or_else(|_| panic!("fixture command queue has capacity"));
                        }
                    }
                    if renderer_backlog {
                        let first = if depends_on_another_stream { 2 } else { 1 };
                        for sequence in first..=BACKLOG {
                            renderer_tx
                                .send(publication(sequence))
                                .expect("fixture renderer stream is open");
                        }
                    }
                    let (events_tx, background_event_rx) = mpsc::unbounded_channel();
                    if background_backlog {
                        for _ in 0..BACKLOG {
                            events_tx
                                .send(BackgroundProtocolEvent::inspector_message(
                                    json!({"method": BACKGROUND_METHOD, "sessionId": "browser-session"}),
                                    None,
                                ))
                                .expect("fixture background queue is open");
                        }
                    }
                    let (_navigation_tx, background_navigation_completion_rx) =
                        mpsc::unbounded_channel();
                    let (_activity_tx, document_activity_completion_rx) = mpsc::unbounded_channel();
                    let receivers = CdpSchedulerEventReceivers {
                        state_events_ready: scheduler.state.scheduler_events_ready(),
                        protocol_work_completion_rx,
                        document_activity_completion_rx,
                        background_event_rx,
                        background_navigation_completion_rx,
                        renderer_publication_rx,
                    };
                    let actor = spawn_cdp_scheduler_actor(
                        scheduler,
                        receivers,
                        router,
                        CdpFrontendReceivers {
                            control_tx: control_tx.downgrade(),
                            control_rx,
                            command_rx,
                        },
                        None,
                    );
                    let result = tokio::time::timeout(std::time::Duration::from_secs(5), delivered).await;
                    control_tx
                        .send(CdpFrontendControlRequest::Shutdown)
                        .unwrap_or_else(|_| panic!("fixture actor is alive"));
                    actor.await.unwrap();
                    let tail_projected = result
                        .expect("the queued reply and its callback are delivered")
                        .expect("the reply invokes its callback");
                    assert!(*flushed.borrow(), "the reply releases its flush permit");
                    let mut preceding_messages = Vec::new();
                    loop {
                        let message = writer.take_message();
                        if message["id"] == REPLY_ID {
                            break;
                        }
                        preceding_messages.push(message);
                    }
                    let preceding_replies = preceding_messages
                        .iter()
                        .filter(|message| message["id"].is_u64())
                        .count();
                    let preceding_background = preceding_messages
                        .iter()
                        .filter(|message| message["method"] == BACKGROUND_METHOD)
                        .count();
                    assert!(
                        preceding_background < BACKLOG as usize,
                        "the fenced reply waited behind all {preceding_background} background events"
                    );
                    if depends_on_another_stream {
                        assert_eq!(
                            preceding_messages.iter().filter_map(|message| message["method"].as_str()).collect::<Vec<_>>(),
                            ["Page.frameNavigated", "Runtime.consoleAPICalled"],
                        );
                    }
                    assert!(
                        preceding_replies < BACKLOG as usize,
                        "the Renderer publication and fenced reply waited behind all {preceding_replies} client commands"
                    );
                    assert!(
                        !tail_projected,
                        "the reply completes before the Renderer backlog is projected"
                    );
                }
            })
            .await;
    }

    #[tokio::test]
    async fn multi_stream_command_keeps_response_and_flush_permit_until_every_dependency() {
        use moli_core::{
            PageId, RendererOutputCursor, RendererOutputItem, RendererOutputPublication,
            RendererOutputRecord, RendererOutputStreamControl, RendererOutputStreamIdentity,
            RendererProtocolObservation,
        };
        use moli_protocol::RendererOutputDependencies;

        tokio::task::LocalSet::new().run_until(async {
            for internal in [false, true] {
                let router = CdpFrontendRouter::new();
                let (sink, mut writer) = crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(8);
                router.register_browser_frontend(1, "browser-session".into(), sink).unwrap();
                let raw = r#"{"id":42,"method":"Target.detachFromTarget"}"#;
                let command = if internal {
                    ParsedCdpCommand::parse_str(raw).unwrap()
                } else {
                    let Some(CdpPreparedFrontendCommand::Command(command)) = router.prepare_command(1, CdpFrontendRequest::parse_str(raw)) else {
                        panic!("frontend command must be admitted");
                    };
                    command
                };
                let mut metadata = command_metadata(&command);
                let (internal_tx, mut internal_rx) = oneshot::channel();
                let (owner, _owner_rx) = mpsc::unbounded_channel();
                if internal {
                    metadata.internal_response = Some(Rc::new(RefCell::new(Some(InternalCommandResponse {
                        sender: internal_tx,
                        registration: None,
                        owner: owner.downgrade(),
                    }))));
                }
                let streams = [71, 72].map(|page| RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(page)));
                let mut connection = CdpConnection::new();
                for stream in streams {
                    moli_protocol::test_support::bind_renderer_page_output_stream_to_retired_owner(&mut connection, stream);
                }
                let (mut scheduler, protocol_completions) = CdpScheduler::new_with_delivery(connection);
                let state = scheduler.state.handle();
                let (permit, context) = state.with_state(|state| state.begin_command_response_flush_permit()).unwrap();
                let flushed = moli_protocol::test_support::command_response_flush_observer(&context);
                for stream in streams {
                    assert!(scheduler.ingest_renderer_publication(RendererOutputStreamControl::Opened { stream }.into()).is_empty());
                }
                let first = RendererOutputCursor::new_for_test(streams[0], 3);
                let second = RendererOutputCursor::new_for_test(streams[1], 1);
                let mut dependencies = RendererOutputDependencies::default();
                dependencies.extend([first, second].map(RendererOutputFence::new_for_test));
                let output = CommandTurnOutput::new(
                    ProtocolOutputSequence::from_background_event(BackgroundProtocolEvent::command_success(metadata.id, metadata.session_id.as_deref(), json!({}))),
                ).with_renderer_output_dependencies(dependencies)
                    .with_output_release_permit(permit);
                let publication = |cursor| RendererOutputTransportMessage::Publication(RendererOutputPublication::new_for_test(
                    cursor,
                    vec![RendererOutputRecord::new_for_test(RendererOutputItem::Observation(RendererProtocolObservation::RuntimeLifecycleError {
                        text: "historical renderer output".into(), execution_context_id: None,
                    }))],
                ));
                let (renderer_tx, renderer_rx) = moli_core::renderer_output_transport_channel();
                for sequence in 1..=3 {
                    renderer_tx.send(publication(RendererOutputCursor::new_for_test(streams[0], sequence))).unwrap();
                }
                let mut inputs = empty_scheduler_inputs();
                inputs.state_events_ready = scheduler.state.scheduler_events_ready();
                inputs.protocol_work_completion_rx = protocol_completions;
                inputs.renderer_publication_rx = renderer_rx;
                let mut deferred = VecDeque::new();
                let mut adapter = ProtocolAdapterScheduler::default();
                assert!(flush_completed_command_output(&router, &mut scheduler, &mut inputs, &mut deferred, &mut adapter, &metadata, output).await);
                for _ in 0..3 {
                    let publication = inputs.renderer_publication_rx.recv().await.unwrap();
                    assert!(ingest_and_flush_renderer_publication(&router, &mut scheduler, &mut deferred, &mut adapter, publication).await);
                }
                assert!(state.with_state(|state| state.renderer_output_cursor_is_projected(first)).unwrap());
                assert!(handle_adapter_scheduler_input(&router, &mut scheduler, &mut inputs, &mut adapter, &mut deferred, ProtocolAdapterSchedulerInput::Turn).await);
                assert!(!*flushed.borrow(), "the command still owns its flush permit");
                assert!(writer.is_empty(), "no response may reach the frontend yet");
                if internal {
                    assert!(matches!(internal_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
                }
                renderer_tx.send(publication(second)).unwrap();
                let publication = inputs.renderer_publication_rx.recv().await.unwrap();
                assert!(ingest_and_flush_renderer_publication(&router, &mut scheduler, &mut deferred, &mut adapter, publication).await);
                assert!(handle_adapter_scheduler_input(&router, &mut scheduler, &mut inputs, &mut adapter, &mut deferred, ProtocolAdapterSchedulerInput::Turn).await);
                assert!(*flushed.borrow());
                if internal {
                    let result = internal_rx.try_recv().expect("internal response is delivered before flush completes").expect("internal command retains its original response");
                    assert_eq!(result.response, json!({"id": 42, "result": {}}));
                    assert!(writer.is_empty(), "private response must not leak to the frontend");
                } else {
                    assert_eq!(writer.take_message(), json!({"id": 42, "result": {}}));
                    assert!(writer.is_empty(), "the command response is emitted once");
                }
            }
        }).await;
    }

    #[tokio::test]
    async fn command_reply_waits_for_renderer_delivery_predecessor() {
        use moli_core::{
            PageId, RendererOutputCursor, RendererOutputItem, RendererOutputPublication,
            RendererOutputRecord, RendererOutputStreamControl, RendererOutputStreamIdentity,
            RendererProtocolObservation,
        };

        let router = CdpFrontendRouter::new();
        let (sink, mut writer) = crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(8);
        router
            .register_browser_frontend(1, "browser-session".into(), sink)
            .unwrap();
        let request =
            CdpFrontendRequest::parse_str(r#"{"id":42,"method":"Input.dispatchKeyEvent"}"#);
        let Some(CdpPreparedFrontendCommand::Command(command)) = router.prepare_command(1, request)
        else {
            panic!("frontend command must be admitted");
        };
        let metadata = command_metadata(&command);
        let stream =
            RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(71));
        let peer =
            RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(72));
        let load = RendererOutputCursor::new_for_test(stream, 1);
        let console = RendererOutputCursor::new_for_test(stream, 2);
        let mut connection = CdpConnection::new();
        moli_protocol::test_support::bind_renderer_page_output_stream_to_retired_owner(
            &mut connection,
            stream,
        );
        let (mut scheduler, _) = CdpScheduler::new_with_delivery(connection);
        assert!(
            scheduler
                .ingest_renderer_publication(RendererOutputStreamControl::Opened { stream }.into())
                .is_empty()
        );
        for cursor in [load, console] {
            assert!(
                scheduler
                    .ingest_renderer_publication(RendererOutputTransportMessage::Publication(
                        RendererOutputPublication::new_for_test(
                            cursor,
                            vec![RendererOutputRecord::new_for_test(
                                RendererOutputItem::Observation(
                                    RendererProtocolObservation::RuntimeLifecycleError {
                                        text: "historical renderer output".into(),
                                        execution_context_id: None,
                                    },
                                ),
                            )],
                        ),
                    ))
                    .is_empty()
            );
        }

        let event = |method| {
            BackgroundProtocolEvent::inspector_message(
                json!({"method": method, "sessionId": "browser-session"}),
                None,
            )
        };
        let parent =
            RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(73));
        let creation = RendererOutputCursor::new_for_test(parent, 1);
        scheduler
            .queues
            .enqueue_pending_renderer_output_projection(creation);
        scheduler.queues.enqueue_renderer_output_publication(
            load,
            ProtocolOutputSequence::from_background_event(event("Page.loadEventFired")),
        );
        scheduler
            .queues
            .bind_renderer_delivery_predecessor(load, Some(creation));
        scheduler.queues.enqueue_renderer_output_publication(
            console,
            ProtocolOutputSequence::from_background_event(event("Runtime.consoleAPICalled")),
        );
        scheduler.queues.enqueue_renderer_output_publication(
            RendererOutputCursor::new_for_test(peer, 1),
            ProtocolOutputSequence::from_background_event(event("Debugger.scriptParsed")),
        );
        let (permit, context) = scheduler
            .state
            .with_state(|state| state.begin_command_response_flush_permit())
            .unwrap();
        let flushed = moli_protocol::test_support::command_response_flush_observer(&context);
        let output = CommandTurnOutput::new(ProtocolOutputSequence::from_background_event(
            BackgroundProtocolEvent::command_success(
                metadata.id,
                metadata.session_id.as_deref(),
                json!({}),
            ),
        ))
        .with_renderer_output_predecessor(Some(RendererOutputFence::new_for_test(console)))
        .with_output_release_permit(permit);
        let mut inputs = empty_scheduler_inputs();
        let mut deferred = VecDeque::new();
        let mut adapter = ProtocolAdapterScheduler::default();
        assert!(
            flush_completed_command_output(
                &router,
                &mut scheduler,
                &mut inputs,
                &mut deferred,
                &mut adapter,
                &metadata,
                output
            )
            .await
        );
        assert!(writer.is_empty());
        assert!(!*flushed.borrow());
        assert!(
            handle_adapter_scheduler_input(
                &router,
                &mut scheduler,
                &mut inputs,
                &mut adapter,
                &mut deferred,
                ProtocolAdapterSchedulerInput::Turn
            )
            .await
        );
        assert!(!*flushed.borrow());
        assert_eq!(writer.take_message()["method"], "Debugger.scriptParsed");

        assert!(scheduler.queues.complete_renderer_output_projection(
            creation,
            ProtocolOutputSequence::from_background_event(event("Page.frameNavigated")),
        ));
        router
            .enqueue_protocol_output_sequence(scheduler.deliver_renderer_output_through(creation));
        router.enqueue_protocol_output_sequence(scheduler.deliver_renderer_output_through(console));
        assert!(
            handle_adapter_scheduler_input(
                &router,
                &mut scheduler,
                &mut inputs,
                &mut adapter,
                &mut deferred,
                ProtocolAdapterSchedulerInput::Turn
            )
            .await
        );
        assert!(*flushed.borrow());
        for method in [
            "Page.frameNavigated",
            "Page.loadEventFired",
            "Runtime.consoleAPICalled",
        ] {
            assert_eq!(writer.take_message()["method"], method);
        }
        assert_eq!(writer.take_message(), json!({"id": 42, "result": {}}));
        assert!(writer.is_empty());
        assert_eq!(scheduler.queues.protocol_residence_len(), 0);
    }

    #[tokio::test]
    async fn internal_attach_registers_only_a_session_still_open_at_flush_confirmation() {
        for phase in ["open", "closing", "closed"] {
            let (scheduler, _protocol_completions) =
                CdpScheduler::new_with_delivery(CdpConnection::new());
            let attached = scheduler
                .state
                .handle()
                .process_message_for_test(
                    &json!({"id": 1, "method": "Target.attachToBrowserTarget", "params": {}})
                        .to_string(),
                )
                .await
                .unwrap();
            let response = attached
                .into_protocol_event_parts()
                .0
                .into_iter()
                .find(|event| event.protocol_message_id() == Some(1))
                .unwrap()
                .into_protocol_message();
            let session_id = response["result"]["sessionId"].as_str().unwrap();
            if phase == "closed" {
                let _ = scheduler.state.handle().process_message_for_test(
                    &json!({"id": 2, "method": "Target.detachFromTarget", "params": {"sessionId": session_id}}).to_string(),
                ).await.unwrap();
            } else if phase == "closing" {
                let command = ParsedCdpCommand::parse_str(json!({"id": 2, "method": "Target.detachFromTarget", "params": {"sessionId": session_id}}).to_string()).unwrap();
                let mut context = CommandDispatchContext::default();
                let step = scheduler
                    .state
                    .with_state(|state| {
                        state.start_parsed_command_dispatch_with_context(&command, &mut context)
                    })
                    .expect("live protocol actor state");
                assert!(matches!(
                    step,
                    moli_protocol::CdpCommandTaskStep::Complete(_)
                ));
            }
            let router = CdpFrontendRouter::new();
            let (sink, _writer) = crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(8);
            let registration = register_internal_command_frontend(
                CdpFrontendRegistration::Browser {
                    frontend_id: 1,
                    sink,
                },
                &response,
                &router,
                &scheduler,
            );
            assert_eq!(registration.is_ok(), phase == "open");
            assert_eq!(
                router.unregister_browser_frontend(1).is_some(),
                phase == "open"
            );
        }
    }

    #[tokio::test]
    async fn failed_wait_uses_normal_response_routing_and_finishes_once() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for (failure, writer_available) in [
                    (CommandWaitFailure::Panicked, true),
                    (CommandWaitFailure::Cancelled, true),
                    (CommandWaitFailure::Panicked, false),
                    (CommandWaitFailure::Cancelled, false),
                ] {
                    let router = CdpFrontendRouter::new();
                    let (sink, writer) =
                        crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(8);
                    let mut writer = writer_available.then_some(writer);
                    router
                        .register_browser_frontend(1, "browser-session".to_owned(), sink)
                        .unwrap();
                    let request =
                        CdpFrontendRequest::parse_str(r#"{"id":42,"method":"Browser.getVersion"}"#);
                    let Some(CdpPreparedFrontendCommand::Command(command)) =
                        router.prepare_command(1, request)
                    else {
                        panic!("frontend command must be admitted");
                    };
                    let metadata = command_metadata(&command);
                    let (mut scheduler, _protocol_completions) =
                        CdpScheduler::new_with_delivery(CdpConnection::new());
                    let (permit, context) = scheduler
                        .state
                        .with_state(|state| state.begin_command_response_flush_permit())
                        .expect("live protocol actor state");
                    let identity = CommandWaitIdentity { token: 10, turn: 2 };
                    let (completion_tx, mut completion_rx) = mpsc::unbounded_channel();
                    let wait_task = spawn_command_wait(
                        identity,
                        std::future::pending::<CompletedActorWork>(),
                        &completion_tx,
                    );
                    let mut in_flight = InFlightCommands::from([(
                        identity.token,
                        InFlightWork::Command(Box::new(InFlightCommandState {
                            metadata,

                            output_release_permit: permit,
                            command_context: CommandDispatchContext::new(context),
                            pending_turn: identity.turn,
                            owner_session_id: None,
                            wait_lifetime: None,
                            wait_task,
                        })),
                    )]);
                    let mut inputs = empty_scheduler_inputs();
                    let mut deferred = VecDeque::new();
                    let (response_tx, _response_rx) = mpsc::unbounded_channel();
                    let mut adapter = ProtocolAdapterScheduler::default();
                    let continued = handle_pending_command_completion(
                        &router,
                        &mut scheduler,
                        &mut inputs,
                        &mut deferred,
                        &response_tx,
                        &mut adapter,
                        &completion_tx,
                        &mut in_flight,
                        CommandWaitCompletion {
                            identity,
                            result: Err(failure),
                        },
                    )
                    .await;
                    assert!(
                        continued,
                        "a disconnected frontend must not stop other clients"
                    );
                    assert!(in_flight.is_empty());
                    if let Some(writer) = &mut writer {
                        let message = writer.take_message();
                        assert_eq!(message["id"], 42);
                        assert_eq!(message["error"]["code"], -32000);
                        assert_eq!(message["error"]["message"], failure.message());
                    }

                    // Retiring the entry aborts its wait. Its cancellation report
                    // is now stale and cannot publish a second command response.
                    let late = completion_rx.recv().await.unwrap();
                    assert!(
                        handle_pending_command_completion(
                            &router,
                            &mut scheduler,
                            &mut inputs,
                            &mut deferred,
                            &response_tx,
                            &mut adapter,
                            &completion_tx,
                            &mut in_flight,
                            late,
                        )
                        .await
                    );
                    assert!(in_flight.is_empty());
                }
            })
            .await;
    }

    #[tokio::test]
    async fn stale_wait_round_cannot_consume_current_in_flight_state() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let router = CdpFrontendRouter::new();
                let (mut scheduler, _protocol_completions) =
                    CdpScheduler::new_with_delivery(CdpConnection::new());
                let (permit, context) = scheduler
                    .state
                    .with_state(|state| state.begin_command_response_flush_permit())
                    .expect("live protocol actor state");
                let (completion_tx, _completion_rx) = mpsc::unbounded_channel();
                let identity = CommandWaitIdentity { token: 10, turn: 2 };
                let wait_task = spawn_command_wait(
                    identity,
                    std::future::pending::<CompletedActorWork>(),
                    &completion_tx,
                );
                let mut in_flight = InFlightCommands::from([(
                    identity.token,
                    InFlightWork::Command(Box::new(InFlightCommandState {
                        metadata: InFlightCommandMetadata {
                            method: Some("Browser.getVersion".to_owned()),
                            id: Some(42),
                            session_id: None,
                            started: None,
                            command_output_session_id: None,
                            internal_response: None,
                        },

                        output_release_permit: permit,
                        command_context: CommandDispatchContext::new(context),
                        pending_turn: identity.turn,
                        owner_session_id: None,
                        wait_lifetime: None,
                        wait_task,
                    })),
                )]);
                let mut inputs = empty_scheduler_inputs();
                let mut deferred = VecDeque::new();
                let (response_tx, _response_rx) = mpsc::unbounded_channel();
                let mut adapter = ProtocolAdapterScheduler::default();
                assert!(
                    handle_pending_command_completion(
                        &router,
                        &mut scheduler,
                        &mut inputs,
                        &mut deferred,
                        &response_tx,
                        &mut adapter,
                        &completion_tx,
                        &mut in_flight,
                        CommandWaitCompletion {
                            identity: CommandWaitIdentity {
                                turn: 1,
                                ..identity
                            },
                            result: Err(CommandWaitFailure::Cancelled),
                        },
                    )
                    .await
                );
                assert_eq!(in_flight.len(), 1);
                assert_eq!(in_flight[&identity.token].turn(), 2);
            })
            .await;
    }

    #[test]
    #[should_panic(expected = "in-flight CDP command token space exhausted")]
    fn in_flight_command_tokens_never_wrap() {
        let mut next = u64::MAX;
        let _ = take_next_in_flight_command_token(&mut next);
    }

    #[tokio::test]
    async fn revoked_fetch_handler_rejects_a_success_already_queued_before_reenable() {
        tokio::task::LocalSet::new().run_until(async {
            for legacy_transport in [false, true] {
            let (mut scheduler, receivers) = CdpScheduler::new_with_default_target_runtime_initialization(
                moli_protocol::CdpInitialStoragePartition::memory(),
                moli_core::runtime::NavigationRuntimeConfig::default(),
                None,
                crate::cdp_scheduler::DefaultTargetRuntimeInitialization::Materialized,
                crate::config::DEFAULT_SCREENCAST_INTERVAL_MS,
            );
            let (attached, initial_work, predecessor) = scheduler.state.handle().process_message_for_test(&json!({
                "id": 1, "method": "Target.attachToTarget",
                "params": {"targetId": moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID, "flatten": true},
            }).to_string()).await.unwrap().into_protocol_event_parts();
            assert!(predecessor.is_empty());
            let attached: Vec<_> = attached.into_iter().map(BackgroundProtocolEvent::into_protocol_message).collect();
            let session_id = attached.iter().find(|message| message["id"] == 1).unwrap()["result"]["sessionId"].as_str().unwrap().to_owned();
            for work in initial_work {
                let moli_protocol::CdpSchedulerEvent::ProtocolTaskPrepared { pending } = work else {
                    scheduler.apply_scheduler_events(vec![work]);
                    continue;
                };
                let completed = pending.wait().await;
                let outcome = scheduler.state.with_state(|state| {
                    state.complete_owned_protocol_scheduler_work(completed)
                }).unwrap();
                scheduler.apply_scheduler_events(outcome.into_protocol_event_parts().1);
            }
            let enable = json!({"id": 2, "sessionId": session_id, "method": "Fetch.enable", "params": {
                "patterns": [{"urlPattern": "*held", "requestStage": "Request"}],
            }});
            let _ = scheduler.state.handle().process_message_for_test(&enable.to_string()).await.unwrap();
            let (paused, _, predecessor) = scheduler.state.handle().process_message_for_test(&json!({
                "id": 3, "sessionId": session_id, "method": "Page.navigate",
                "params": {"url": "http://unused.example/held"},
            }).to_string()).await.unwrap().into_protocol_event_parts();
            assert!(predecessor.is_empty());
            let paused: Vec<_> = paused.into_iter().map(BackgroundProtocolEvent::into_protocol_message).collect();
            let request_id = paused.iter().find(|message| message["method"] == "Fetch.requestPaused").unwrap()["params"]["requestId"].clone();
            let mut command = json!({
                "id": 4, "sessionId": session_id, "method": "Fetch.fulfillRequest", "params": {
                    "requestId": request_id, "responseCode": 200,
                    "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                    "body": "PGh0bWw+PHRpdGxlPnF1ZXVlZDwvdGl0bGU+PC9odG1sPg==",
                },
            });
            if legacy_transport {
                command.as_object_mut().unwrap().remove("sessionId");
                command = json!({"id": 4,"method":"Target.sendMessageToTarget","params":{
                    "sessionId":session_id,"message":command.to_string(),
                }});
            }
            let command = ParsedCdpCommand::parse_str(command.to_string()).unwrap();
            let (step, output_release_permit, command_context) = scheduler.start_command_dispatch(&command);
            let CommandTaskStep::Pending(pending) = step else { panic!("continuation must own a wait"); };
            let lifetime = pending.wait_lifetime().expect("Fetch handler lifetime");
            let completed = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                let wait = pending.wait();
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        completed = &mut wait => break completed,
                        _ = receivers.state_events_ready.notified() => {
                            scheduler.apply_protocol_state_events();
                        }
                    }
                }
            }).await.expect("the owned fulfillment completes while state requests are driven");
            // The wait already succeeded. Abort cannot remove this queued
            // completion, and the same wire session will immediately re-enable.
            let _ = scheduler.state.handle().process_message_for_test(&json!({
                "id": 5, "sessionId": session_id, "method": "Fetch.disable",
            }).to_string()).await.unwrap();
            let _ = scheduler.state.handle().process_message_for_test(&enable.to_string()).await.unwrap();
            assert!(!lifetime.is_active());
            let identity = CommandWaitIdentity { token: 10, turn: 0 };
            let (completion_tx, mut completion_rx) = mpsc::unbounded_channel();
            let wait_task = spawn_command_wait(identity, std::future::pending::<CompletedActorWork>(), &completion_tx);
            let mut in_flight = InFlightCommands::from([(identity.token, InFlightWork::Command(Box::new(InFlightCommandState {
                metadata: command_metadata(&command),

                output_release_permit, command_context, pending_turn: identity.turn,
                owner_session_id: Some(session_id.clone()), wait_lifetime: Some(lifetime), wait_task,
            })))]);
            let mut inputs = SchedulerInputReceivers::new(receivers);
            let mut deferred = VecDeque::new();
            let (response_tx, _response_rx) = mpsc::unbounded_channel();
            let mut adapter = ProtocolAdapterScheduler::default();
            assert!(handle_pending_command_completion(
                &CdpFrontendRouter::new(), &mut scheduler, &mut inputs, &mut deferred,
                &response_tx, &mut adapter, &completion_tx, &mut in_flight,
                CommandWaitCompletion { identity, result: Ok(CompletedActorWork::Command(completed)) },
            ).await);
            if legacy_transport {
                let InFlightWork::Command(recovery) = &in_flight[&identity.token] else { panic!("the same entry owns recovery"); };
                assert!(recovery.wait_lifetime.is_none(), "protected cleanup must not inherit the revoked Fetch lifetime");
                assert!(recovery.owner_session_id.is_none());
                let recovery = tokio::time::timeout(std::time::Duration::from_secs(30),async {
                    loop {
                        tokio::select! {
                            completion = completion_rx.recv() => {
                                let completion = completion.unwrap();
                                // Dropping the obsolete dummy waiter reports its old turn.
                                if completion.identity.turn != identity.turn { break completion; }
                            }
                            _ = inputs.state_events_ready.notified() => scheduler.apply_protocol_state_events(),
                        }
                    }
                }).await.expect("protected cleanup finishes even while the old lifetime stays revoked");
                assert!(handle_pending_command_completion(
                    &CdpFrontendRouter::new(),&mut scheduler,&mut inputs,&mut deferred,&response_tx,
                    &mut adapter,&completion_tx,&mut in_flight,recovery,
                ).await);
            }
            assert!(in_flight.is_empty(), "a revoked queued success cannot start another network wait or cancel recovery forever");
            if legacy_transport {
                // The adapter's ordinary workflow already committed the
                // source before its completed outer reply was queued. Recovery
                // must release that reply, without inventing a second failure.
                assert!(!scheduler.state.with_state(|state| state.has_pending_document_navigation_for_session_owner(Some(&session_id))).expect("live protocol actor state"));
                assert!(inputs.background_navigation_completion_rx.try_recv().is_err());
            } else {
                let failed_navigation = inputs.background_navigation_completion_rx.try_recv().expect("dropping the revoked result must settle its source navigation");
                assert_eq!(failed_navigation.requested_url(), "http://unused.example/held");
            }
            }
        }).await;
    }

    #[tokio::test]
    async fn ready_background_events_precede_runtime_response_without_starving_it() {
        let (background_event_tx, background_event_rx) = mpsc::unbounded_channel();
        let (_background_navigation_tx, background_navigation_completion_rx) =
            mpsc::unbounded_channel();
        let (_renderer_publication_tx, renderer_publication_rx) =
            moli_core::renderer_output_transport_channel();
        let (_activity_tx, document_activity_completion_rx) = mpsc::unbounded_channel();
        let mut receivers = SchedulerInputReceivers::new(CdpSchedulerEventReceivers {
            state_events_ready: Default::default(),
            protocol_work_completion_rx: mpsc::unbounded_channel().1,
            document_activity_completion_rx,
            background_event_rx,
            background_navigation_completion_rx,
            renderer_publication_rx,
        });
        let (runtime_response_tx, mut runtime_response_rx) = mpsc::unbounded_channel();
        let mut adapter_scheduler = ProtocolAdapterScheduler::default();

        background_event_tx
            .send(BackgroundProtocolEvent::inspector_message(
                json!({
                    "method": "Network.requestWillBeSent",
                    "params": {}
                }),
                None,
            ))
            .expect("background event receiver should be alive");
        runtime_response_tx
            .send(RuntimeInspectorResponseReady::new(
                42,
                None,
                Err(moli_protocol::OwnedProtocolWaitFailure::Cancelled.into()),
            ))
            .expect("runtime response receiver should be alive");

        let first = receivers
            .recv(
                &mut runtime_response_rx,
                true,
                &mut adapter_scheduler,
                false,
            )
            .await
            .expect("ready background event should be received");
        assert!(matches!(first, SchedulerInput::BackgroundEvent(_)));

        background_event_tx
            .send(BackgroundProtocolEvent::inspector_message(
                json!({
                    "method": "Network.responseReceived",
                    "params": {}
                }),
                None,
            ))
            .expect("background event receiver should remain alive");
        let second = receivers
            .recv(
                &mut runtime_response_rx,
                true,
                &mut adapter_scheduler,
                false,
            )
            .await
            .expect("snapshotted runtime response should be received");
        let SchedulerInput::DeferredRuntimeInspectorResponse(response) = second else {
            panic!("new events must not starve the snapshotted runtime response");
        };
        assert_eq!(response.command_id(), 42);

        let third = receivers
            .recv(
                &mut runtime_response_rx,
                false,
                &mut adapter_scheduler,
                false,
            )
            .await
            .expect("later background event should remain queued");
        assert!(matches!(third, SchedulerInput::BackgroundEvent(_)));
    }

    #[tokio::test]
    async fn deferred_runtime_reply_admits_renderer_during_background_backlog() {
        use moli_core::runtime::NavigationRuntimeConfig;
        use moli_protocol::CdpInitialStoragePartition;

        async fn dispatch(
            scheduler: &mut CdpScheduler,
            command: &ParsedCdpCommand,
        ) -> (
            CommandTaskStep,
            CommandResponseFlushPermit,
            CommandDispatchContext,
        ) {
            let (permit, response_flush) = scheduler
                .state
                .with_state(|state| state.begin_command_response_flush_permit())
                .unwrap();
            let mut context =
                moli_protocol::test_support::adapter_reply_dispatch_context(response_flush);
            let step = scheduler
                .state
                .with_state(|state| {
                    state.start_parsed_command_dispatch_with_context(command, &mut context)
                })
                .unwrap();
            let mut step = scheduler.materialize_command_dispatch_step(step);
            while let CommandTaskStep::Pending(pending) = step {
                if pending.waits_for_scheduler_deferred_inspector_reply() {
                    return (CommandTaskStep::Pending(pending), permit, context);
                }
                step = scheduler.complete_pending_command_dispatch_with_context(
                    pending.wait().await,
                    &mut context,
                );
            }
            (step, permit, context)
        }

        async fn command_result(
            scheduler: &mut CdpScheduler,
            receivers: &mut CdpSchedulerEventReceivers,
            request: Value,
        ) -> Value {
            let id = request["id"].clone();
            let output = scheduler
                .execute_internal_protocol_message(receivers, request)
                .await
                .unwrap_or_else(|failure| {
                    panic!("fixture command {id} failed: {:?}", failure.into_parts().1)
                })
                .into_messages();
            output
                .iter()
                .find(|message| message["id"] == id)
                .and_then(|message| message.get("result"))
                .cloned()
                .unwrap_or_else(|| panic!("fixture command {id} did not succeed: {output:?}"))
        }

        const BACKLOG: usize = 32;
        const REPLY_ID: u64 = 42;
        let local = tokio::task::LocalSet::new();
        let exercise = local.run_until(async {
            let (mut scheduler, mut receivers) =
                CdpScheduler::new_with_deferred_default_target_runtime_and_screencast_interval(
                    CdpInitialStoragePartition::memory(),
                    NavigationRuntimeConfig::default(),
                    None,
                    1000,
                );
            let target = command_result(
                &mut scheduler,
                &mut receivers,
                json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}),
            )
            .await;
            let target_id = target["targetId"].as_str().unwrap();
            let attached = command_result(
                &mut scheduler,
                &mut receivers,
                json!({"id": 2, "method": "Target.attachToTarget",
                       "params": {"targetId": target_id, "flatten": true}}),
            )
            .await;
            let session_id = attached["sessionId"].as_str().unwrap();
            command_result(
                &mut scheduler,
                &mut receivers,
                json!({"id": 3, "method": "Runtime.enable", "sessionId": session_id}),
            )
            .await;

            let router = CdpFrontendRouter::new();
            let (sink, mut writer) =
                crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(BACKLOG + 16);
            router
                .register_target_frontend(1, target_id.into(), session_id.into(), sink)
                .unwrap();
            let request = json!({"id": REPLY_ID, "method": "Runtime.evaluate", "params": {
                "expression": "new Promise(resolve => globalThis.finishDeferredTest = resolve)",
                "awaitPromise": true, "returnByValue": true,
            }});
            let Some(CdpPreparedFrontendCommand::Command(command)) =
                router.prepare_command(1, CdpFrontendRequest::parse_str(&request.to_string()))
            else {
                panic!("fixture Runtime command has a registered frontend");
            };
            let (response_tx, mut response_rx) = mpsc::unbounded_channel();
            scheduler
                .state
                .with_state(|state| {
                    state.set_runtime_inspector_response_ready_sender(response_tx.clone());
                })
                .unwrap();
            let (step, permit, context) = dispatch(&mut scheduler, &command).await;
            let pending = match step {
                CommandTaskStep::Pending(pending) => pending,
                CommandTaskStep::Complete(output) => panic!(
                    "the unresolved Promise must leave a deferred reply: {:?}",
                    output.into_parts().0.into_messages()
                ),
            };
            let mut deferred_replies = VecDeque::new();
            enqueue_pending_runtime_deferred_reply_state(
                &mut deferred_replies,
                PendingRuntimeDeferredReplyState::new(
                    *pending,
                    command_metadata(&command),
                    permit,
                    context,
                    response_tx.clone(),
                ),
            );

            // Settle the Native reply while its Renderer publication is still unread.
            let resolve = json!({"id": 43, "method": "Runtime.evaluate", "sessionId": session_id,
                "params": {"expression": "console.log('before reply'); finishDeferredTest(42)"}});
            let resolve = ParsedCdpCommand::parse_str(resolve.to_string()).unwrap();
            let (CommandTaskStep::Complete(output), _resolver_permit, _) =
                dispatch(&mut scheduler, &resolve).await
            else {
                panic!("the resolver completes without an Inspector wait");
            };
            drop(output);
            let response = response_rx
                .recv()
                .await
                .expect("the Renderer settled the deferred reply");
            let fence = response
                .renderer_output_predecessor()
                .expect("the reply owns a Renderer fence");
            response_tx.send(response).unwrap();

            let (events_tx, events_rx) = mpsc::unbounded_channel();
            receivers.background_event_rx = events_rx;
            let mut inputs = SchedulerInputReceivers::new(receivers);
            let event = |marker| {
                BackgroundProtocolEvent::inspector_message(
                    json!({"method": "Runtime.bindingCalled", "sessionId": session_id,
                           "params": {"marker": marker}}),
                    None,
                )
            };
            events_tx.send(event("snapshot")).unwrap();
            let (completion_tx, _completion_rx) = mpsc::unbounded_channel();
            let mut adapter = ProtocolAdapterScheduler::default();
            let mut in_flight = InFlightCommands::new();
            let mut blocked_commands = VecDeque::new();
            let mut next_in_flight_command_token = 0;
            let mut preceding_background = 0;
            let mut saw_snapshot = false;
            let mut saw_console = false;
            loop {
                let input = inputs
                    .recv(&mut response_rx, !deferred_replies.is_empty(), &mut adapter, false)
                    .await
                    .expect("fixture inputs remain open");
                let response_received = matches!(input, SchedulerInput::DeferredRuntimeInspectorResponse(_));
                assert!(handle_scheduler_input(
                    &router, &mut scheduler, &mut inputs, &mut deferred_replies,
                    &response_tx, &mut adapter, &completion_tx, &mut in_flight,
                    &mut blocked_commands, &mut next_in_flight_command_token, input,
                ).await);
                if response_received {
                    assert!(!scheduler
                        .state
                        .with_state(|state| state.renderer_output_cursor_is_projected(fence.cursor()))
                        .unwrap());
                    // The fresh backlog is outside the already-snapshotted prefix.
                    for _ in 0..BACKLOG {
                        events_tx.send(event("later")).unwrap();
                    }
                }
                assert!(handle_adapter_scheduler_input(
                    &router, &mut scheduler, &mut inputs, &mut adapter,
                    &mut deferred_replies, ProtocolAdapterSchedulerInput::Turn,
                ).await);
                while !writer.is_empty() {
                    let message = writer.take_message();
                    if message["id"] == REPLY_ID {
                        assert_eq!(message["result"]["result"]["value"], REPLY_ID);
                        assert!(saw_snapshot, "the already-ready background prefix precedes the reply");
                        assert!(saw_console, "the Renderer output precedes the reply");
                        return;
                    }
                    saw_snapshot |= message["params"]["marker"] == "snapshot";
                    saw_console |= message["method"] == "Runtime.consoleAPICalled"
                        && message["params"]["args"][0]["value"] == "before reply";
                    if message["params"]["marker"] == "later" {
                        preceding_background += 1;
                        assert!(preceding_background < BACKLOG,
                            "the deferred reply waited behind all {preceding_background} later events");
                    }
                }
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), exercise)
            .await
            .expect("the deferred reply is written while later background events are still queued");
    }

    #[tokio::test]
    async fn unmatched_runtime_completion_preserves_earlier_protocol_output() {
        let router = CdpFrontendRouter::new();
        let (sink, mut writer) = crate::cdp_writer::CdpSocketSink::with_stalled_writer_for_test(4);
        router
            .register_browser_frontend(1, "audit-browser-session".to_owned(), sink)
            .unwrap();
        let (mut scheduler, _receivers) = CdpScheduler::new_with_delivery(CdpConnection::new());
        let event = |message| {
            BackgroundProtocolEvent::inspector_message(
                json!({"method": "Runtime.consoleAPICalled", "sessionId": "audit-browser-session",
                       "params": {"marker": message}}),
                None,
            )
        };
        let output = ProtocolOutputSequence::from_background_events(vec![
            event("earlier"),
            BackgroundProtocolEvent::runtime_inspector_response_ready(
                RuntimeInspectorResponseReady::new(
                    42,
                    None,
                    Err(moli_protocol::OwnedProtocolWaitFailure::Cancelled.into()),
                ),
            ),
            event("later"),
        ]);
        assert!(
            flush_protocol_output_with_runtime_deferred_reply_routing(
                &router,
                &mut scheduler,
                &mut VecDeque::new(),
                output,
            )
            .await
        );
        let mut markers = Vec::new();
        while !writer.is_empty() {
            markers.push(writer.take_message()["params"]["marker"].clone());
        }
        assert_eq!(markers, [json!("earlier"), json!("later")]);
    }

    #[test]
    fn unmatched_runtime_inspector_response_is_not_downgraded_to_protocol_output() {
        let (mut scheduler, _protocol_completions) =
            CdpScheduler::new_with_delivery(CdpConnection::new());

        let output = route_unmatched_runtime_inspector_response(
            &mut scheduler,
            RuntimeInspectorResponseReady::new(
                42,
                None,
                Ok(
                    RendererRuntimeInspectorAsyncCompletion::from_protocol_message(
                        42,
                        json!({
                            "id": 42,
                            "result": {}
                        }),
                    ),
                ),
            ),
        );

        assert!(
            output.is_empty(),
            "typed runtime inspector completions without a pending command or registered await must stay internal"
        );
    }
}
