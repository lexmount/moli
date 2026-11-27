use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use moli_core::page::RendererVisualStateToken;
use moli_core::{
    RendererOutputTransportMessage, page::RendererDocumentLifecycleMilestone,
    runtime::NavigationRuntimeConfig,
};
use moli_protocol::{
    BackgroundNavigationCompletion, BackgroundProtocolEvent, CdpCommandTaskStep, CdpConnection,
    CdpInitialStoragePartition, CdpRendererCommandAccess, CdpSchedulerEvent,
    CdpTargetHostLifecycleObserver, CommandDispatchContext, CompletedCdpCommandDispatch,
    DeferredMainDocumentLoadCompletionOutputAction, DeferredMainDocumentLoadObservationId,
    DeferredMainDocumentLoadPredecessorCandidate, DevToolsDocumentResidenceIdentity,
    PageScreencastCaptureCompletion, PageScreencastCaptureStart, PageScreencastRegistration,
    PageScreencastSubscriptionStatus, ParsedCdpCommand, PendingCdpCommandDispatch,
    PendingPageScreencastCapture, ProtocolSchedulerWork, ProtocolSchedulerWorkKind,
    automation::{
        AutomationCommand, AutomationResult, DevToolsError, DevToolsNavigationWait,
        FrontendProtocol,
    },
    conn::{RuntimeInspectorResponseReady, RuntimeInspectorResponseReadySender},
};
use serde_json::Value;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant as TokioInstant;

use crate::config::DEFAULT_SCREENCAST_INTERVAL_MS;

const PAGE_SCREENCAST_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const PAGE_SCREENCAST_IDLE_POLL_INTERVAL: Duration = Duration::from_millis(64);

mod actor;
mod adapter_scheduler;
mod command_dispatch;
mod command_task;
mod frontend_control;
mod instance_command;
mod protocol_residence;
mod protocol_task;
pub(crate) use protocol_task::ProtocolWorkCompletion;
mod automation_dispatch;
mod runtime_command_barrier;

pub(crate) use actor::spawn_cdp_scheduler_actor;
pub(crate) use adapter_scheduler::{
    ProtocolAdapterScheduler, ProtocolAdapterSchedulerAdvance, ProtocolAdapterSchedulerInput,
};
pub(crate) use automation_dispatch::{
    AutomationCommandProgress, AutomationWorkflowReady, PendingAutomationExecution,
};
pub(crate) use command_dispatch::CommandTurnOutput;
pub(crate) use frontend_control::CdpOwnerActorLifecycle;
use protocol_residence::{ProtocolSchedulerResidence, ProtocolSchedulerStep, SchedulerQueues};
use runtime_command_barrier::CommandOutputReleasePermit;

pub(crate) struct CdpTargetHostIntegration {
    lifecycle_observer: CdpTargetHostLifecycleObserver,
}

impl CdpTargetHostIntegration {
    pub(crate) fn new(lifecycle_observer: CdpTargetHostLifecycleObserver) -> Self {
        Self { lifecycle_observer }
    }

    fn install(self, conn: &mut CdpConnection) {
        conn.set_target_id_generator(random_devtools_target_id);
        conn.set_target_host_lifecycle_observer(self.lifecycle_observer);
    }
}

fn random_devtools_target_id() -> String {
    // Chromium's page and tab agent hosts use UnguessableToken identities:
    // independent random 128-bit values, rendered as 32 uppercase hex digits.
    loop {
        let token = rand::random::<u128>();
        if token != 0 {
            return format!("{token:032X}");
        }
    }
}

pub(crate) enum CommandTaskStep {
    Pending(Box<PendingCdpCommandDispatch>),
    Complete(Box<CommandTurnOutput>),
}

pub(crate) struct AutomationExecution {
    pub(crate) result: Result<AutomationResult, DevToolsError>,
    pub(crate) protocol_output: ProtocolOutputSequence,
}

pub(crate) struct AutomationDocumentExecution {
    pub(crate) execution: AutomationExecution,
    pub(crate) page_residence: Option<DevToolsDocumentResidenceIdentity>,
}

// `Dispatch` is the common, short-lived command-start result. Boxing it only
// to match the rare no-payload variant would add one allocation to every
// dispatched protocol command; the bounded stack value is intentional.
#[allow(clippy::large_enum_variant)]
pub(crate) enum CommandStartAction {
    NeedsBackgroundNavigationFlush,
    Dispatch {
        step: CommandTaskStep,
        output_release_permit: CommandOutputReleasePermit,
        command_context: CommandDispatchContext,
    },
}

pub(crate) struct CdpScheduler {
    state: moli_protocol::ProtocolStateOwner,
    protocol_tasks: protocol_task::ProtocolTaskSupervisor,
    pending_navigation_background_events: VecDeque<PendingNavigationBackgroundEvent>,
    queues: SchedulerQueues,
    page_screencasts: HashMap<Option<String>, PageScreencastSchedule>,
    page_screencast_ready: Option<Arc<Notify>>,
    page_screencast_interval_ms: u32,
}

#[derive(Clone, Copy)]
enum DefaultTargetRuntimeInitialization {
    Materialized,
    Deferred,
}

impl CdpScheduler {
    pub(crate) fn webdriver_node_reference(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
        shared_id: &str,
        kind: moli_protocol::automation::WebDriverNodeKind,
    ) -> Result<
        Option<moli_protocol::WebDriverNodeReference>,
        moli_protocol::automation::DevToolsError,
    > {
        self.state
            .with_state(|state| state.webdriver_node_reference(context, shared_id, kind))
            .expect("live protocol actor state")
    }

    pub(crate) fn document_residence_identity_for_devtools_context(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
    ) -> Option<DevToolsDocumentResidenceIdentity> {
        self.state
            .with_state(|state| state.document_residence_identity_for_devtools_context(context))
            .expect("live protocol actor state")
    }
}

#[derive(Debug)]
struct PendingNavigationBackgroundEvent {
    target_id: Option<String>,
    event: BackgroundProtocolEvent,
}

#[derive(Debug)]
struct PageScreencastSchedule {
    registration: PageScreencastRegistration,
    interval: Duration,
    next_due_at: TokioInstant,
    known_visual_state: Option<RendererVisualStateToken>,
    presentation: Option<ScreencastPresentation>,
}

#[derive(Debug)]
struct ScreencastPresentation {
    latest: watch::Receiver<Option<Instant>>,
    next_eligible: Option<TokioInstant>,
}

impl PageScreencastSchedule {
    fn capture_deadline(&self) -> TokioInstant {
        let presented = self.presentation.as_ref().and_then(|presentation| {
            if !presentation.latest.has_changed().unwrap_or(false) {
                return None;
            }
            let deadline = (*presentation.latest.borrow()).map(TokioInstant::from_std)?;
            presentation
                .next_eligible
                .is_none_or(|next| deadline >= next)
                .then_some(deadline)
        });
        presented.map_or(self.next_due_at, |deadline| deadline.min(self.next_due_at))
    }

    fn observe_presentation(&mut self) -> Option<TokioInstant> {
        let presentation = self.presentation.as_mut()?;
        if !presentation.latest.has_changed().unwrap_or(false) {
            return None;
        }
        (*presentation.latest.borrow_and_update()).map(TokioInstant::from_std)
    }

    fn note_started(&mut self, now: TokioInstant, sampled_before: Option<TokioInstant>) {
        let interval = if let Some(presentation) = &mut self.presentation {
            // Pace render-driven captures against the sampled rendering tick.
            // Before the first tick, a timer-started capture still sets a limit.
            let next = sampled_before.unwrap_or(now) + self.interval;
            if presentation
                .next_eligible
                .is_none_or(|previous| next > previous)
            {
                presentation.next_eligible = Some(next);
            }
            let fallback = self.interval.max(PAGE_SCREENCAST_IDLE_POLL_INTERVAL);
            if sampled_before.is_some() {
                self.next_due_at = now + fallback;
                return;
            }
            fallback
        } else {
            self.interval
        };
        // Preserve cadence across jitter, skipping elapsed opportunities.
        let next_tick = self.next_due_at + interval;
        self.next_due_at = if now < next_tick {
            next_tick
        } else {
            now + interval
        };
    }

    fn retry_at(&mut self, deadline: TokioInstant) {
        self.next_due_at = deadline;
        if let Some(presentation) = &mut self.presentation {
            presentation.next_eligible = Some(deadline);
        }
    }
}

pub(crate) struct ScheduledPageScreencastFrame {
    event: BackgroundProtocolEvent,
    session_id: Option<String>,
    generation: i32,
    visual_state: RendererVisualStateToken,
}

fn page_screencast_interval(interval_ms: u32, every_nth_frame: u32) -> Duration {
    debug_assert!(interval_ms > 0);
    debug_assert!(every_nth_frame > 0);
    Duration::from_millis(u64::from(interval_ms)) * every_nth_frame
}

fn append_unique_target_ids(target_ids: &mut Vec<String>, additional: Vec<String>) {
    for target_id in additional {
        if !target_ids.contains(&target_id) {
            target_ids.push(target_id);
        }
    }
}

#[derive(Debug, Default)]
struct ForegroundNavigationNetworkBarrier {
    wait_for_document_response_started: bool,
    pending_subresource_events: VecDeque<BackgroundProtocolEvent>,
}

impl ForegroundNavigationNetworkBarrier {
    fn for_navigation_wait(wait: Option<DevToolsNavigationWait>) -> Self {
        Self {
            wait_for_document_response_started: matches!(wait, Some(DevToolsNavigationWait::Load)),
            pending_subresource_events: VecDeque::new(),
        }
    }

    fn route_event(&mut self, event: BackgroundProtocolEvent) -> ProtocolOutputSequence {
        if !self.wait_for_document_response_started {
            return ProtocolOutputSequence::from_background_event(event);
        }
        if event.is_document_network_response_started() {
            self.wait_for_document_response_started = false;
            let mut output = ProtocolOutputSequence::from_background_event(event);
            output.append(self.drain_pending());
            return output;
        }
        if event.is_non_document_network_event() {
            self.pending_subresource_events.push_back(event);
            return ProtocolOutputSequence::empty();
        }
        ProtocolOutputSequence::from_background_event(event)
    }

    fn route_output(&mut self, output: ProtocolOutputSequence) -> ProtocolOutputSequence {
        let mut routed = ProtocolOutputSequence::empty();
        for event in output.into_background_events() {
            routed.append(self.route_event(event));
        }
        routed
    }

    fn drain_pending(&mut self) -> ProtocolOutputSequence {
        ProtocolOutputSequence::from_background_events(
            self.pending_subresource_events.drain(..).collect(),
        )
    }

    fn finish(mut self) -> ProtocolOutputSequence {
        self.wait_for_document_response_started = false;
        self.drain_pending()
    }
}

pub(crate) type CdpBackgroundEventReceiver = mpsc::UnboundedReceiver<BackgroundProtocolEvent>;
pub(crate) type CdpBackgroundNavigationCompletionReceiver =
    mpsc::UnboundedReceiver<BackgroundNavigationCompletion>;
pub(crate) type CdpRendererPublicationReceiver = moli_core::RendererOutputTransportReceiver;
pub(crate) struct CdpSchedulerEventReceivers {
    pub(crate) state_events_ready: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) protocol_work_completion_rx:
        mpsc::UnboundedReceiver<protocol_task::ProtocolWorkCompletion>,
    pub(crate) document_activity_completion_rx:
        mpsc::UnboundedReceiver<moli_protocol::conn::CompletedDocumentActivityUpdate>,
    pub(crate) background_event_rx: CdpBackgroundEventReceiver,
    pub(crate) background_navigation_completion_rx: CdpBackgroundNavigationCompletionReceiver,
    pub(crate) renderer_publication_rx: CdpRendererPublicationReceiver,
}

/// One move-owned scheduler input selected from the independent producer
/// channels used by direct CDP/WebDriver command execution.
///
/// Receiving an input and applying it are deliberately separate operations.
/// Several command waits race input readiness against a renderer reply or a
/// deadline. If such a race also awaited projection inside the selected
/// future, a later-ready reply could cancel that future after `recv()` had
/// removed a concrete publication from its channel. Keeping the selected
/// value in the caller makes ownership unambiguous: once dequeued, the input
/// is completed before the command wait selects again.
pub(crate) enum CdpSchedulerInterleavedInput {
    ProtocolWorkCompletion(protocol_task::ProtocolWorkCompletion),
    ProtocolStateEventsReady,
    DocumentActivityCompletion(moli_protocol::conn::CompletedDocumentActivityUpdate),
    BackgroundNavigationCompletion(BackgroundNavigationCompletion),
    BackgroundEvent(BackgroundProtocolEvent),
    RendererPublication(RendererOutputTransportMessage),
}

impl CdpSchedulerEventReceivers {
    pub(crate) async fn recv_interleaved_input(&mut self) -> Option<CdpSchedulerInterleavedInput> {
        tokio::select! {
            biased;
            completion = self.protocol_work_completion_rx.recv(), if !self.protocol_work_completion_rx.is_closed() => {
                completion.map(CdpSchedulerInterleavedInput::ProtocolWorkCompletion)
            }
            _ = self.state_events_ready.notified() => {
                Some(CdpSchedulerInterleavedInput::ProtocolStateEventsReady)
            }
            maybe_completion = self.document_activity_completion_rx.recv() => {
                maybe_completion.map(CdpSchedulerInterleavedInput::DocumentActivityCompletion)
            }
            maybe_completion = self.background_navigation_completion_rx.recv() => {
                maybe_completion.map(
                    CdpSchedulerInterleavedInput::BackgroundNavigationCompletion,
                )
            }
            maybe_event = self.background_event_rx.recv() => {
                maybe_event.map(CdpSchedulerInterleavedInput::BackgroundEvent)
            }
            maybe_publication = self.renderer_publication_rx.recv() => {
                maybe_publication.map(CdpSchedulerInterleavedInput::RendererPublication)
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ProtocolOutputSequence {
    events: Vec<BackgroundProtocolEvent>,
}

/// Terminal renderer transport together with the concrete protocol prefix
/// already projected before that boundary.
///
/// Direct CDP/WebDriver paths buffer their protocol output until the command
/// boundary. Dropping that prefix while returning the terminal error would
/// violate the same notification-before-response rule enforced by the actor.
pub(crate) struct RendererOutputTransportFailure {
    protocol_output: ProtocolOutputSequence,
    error: DevToolsError,
}

impl RendererOutputTransportFailure {
    fn new(protocol_output: ProtocolOutputSequence, error: DevToolsError) -> Self {
        Self {
            protocol_output,
            error,
        }
    }

    pub(crate) fn into_parts(self) -> (ProtocolOutputSequence, DevToolsError) {
        (self.protocol_output, self.error)
    }

    fn without_output(error: DevToolsError) -> Self {
        Self::new(ProtocolOutputSequence::empty(), error)
    }
}

impl ProtocolOutputSequence {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    pub(crate) fn from_background_event(event: BackgroundProtocolEvent) -> Self {
        Self {
            events: vec![event],
        }
    }

    pub(crate) fn from_background_events(events: Vec<BackgroundProtocolEvent>) -> Self {
        Self { events }
    }

    #[cfg(test)]
    pub(crate) fn from_messages(messages: Vec<Value>) -> Self {
        Self {
            events: messages
                .into_iter()
                .map(|message| BackgroundProtocolEvent::inspector_message(message, None))
                .collect(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn contains_document_load_for_since(
        &self,
        key: &moli_protocol::DevToolsDocumentLifecycleWaitKey,
        start_index: usize,
    ) -> bool {
        self.events
            .iter()
            .skip(start_index)
            .any(|event| event.matches_document_load_wait_key(key))
    }

    fn contains_download_start_for_frame_since(&self, frame_id: &str, start_index: usize) -> bool {
        self.events.iter().skip(start_index).any(|event| {
            event
                .download_will_begin_frame_id()
                .is_some_and(|event_frame_id| event_frame_id == frame_id)
        })
    }

    pub(crate) fn append(&mut self, mut other: Self) {
        self.events.append(&mut other.events);
    }

    fn navigation_gate_target_ids(
        &self,
        conn: &moli_protocol::ProtocolWorkflowState<'_>,
    ) -> Vec<String> {
        let mut target_ids = Vec::new();
        for event in &self.events {
            let Some(target_id) = conn.background_navigation_target_id_for_event(event) else {
                // Missing attribution is not a dependency on every Target.
                // Keep the batch atomic and retain any exact owners it has.
                continue;
            };
            if !target_ids.contains(&target_id) {
                target_ids.push(target_id);
            }
        }
        target_ids
    }

    fn split_network_observations(self) -> (Self, Self) {
        let mut network = Vec::new();
        let mut remaining = Vec::new();
        for event in self.events {
            if event.is_network_protocol_observation() {
                network.push(event);
            } else {
                remaining.push(event);
            }
        }
        (
            Self::from_background_events(network),
            Self::from_background_events(remaining),
        )
    }

    pub(crate) fn take_protocol_events_with_id(
        &mut self,
        command_id: u64,
    ) -> Vec<BackgroundProtocolEvent> {
        let mut retained = Vec::new();
        let mut matches = Vec::new();
        for event in self.events.drain(..) {
            if event.protocol_message_id() == Some(command_id) {
                matches.push(event);
            } else {
                retained.push(event);
            }
        }
        self.events = retained;
        matches
    }

    pub(crate) fn split_next_protocol_message_with_any_id(
        &mut self,
        command_ids: &[u64],
    ) -> Option<(Self, u64, BackgroundProtocolEvent)> {
        let mut events = std::mem::take(&mut self.events).into_iter();
        let mut prefix = Vec::new();
        while let Some(event) = events.next() {
            if let Some(command_id) = event.protocol_message_id()
                && command_ids.contains(&command_id)
            {
                self.events = events.collect();
                return Some((Self::from_background_events(prefix), command_id, event));
            }
            prefix.push(event);
        }
        self.events = prefix;
        None
    }

    pub(crate) fn split_next_runtime_response_ready(
        &mut self,
    ) -> Option<(Self, RuntimeInspectorResponseReady)> {
        let mut events = std::mem::take(&mut self.events).into_iter();
        let mut prefix = Vec::new();
        while let Some(event) = events.next() {
            match event.take_runtime_inspector_response_ready() {
                Ok(response) => {
                    self.events = events.collect();
                    return Some((Self::from_background_events(prefix), response));
                }
                Err(event) => prefix.push(event),
            }
        }
        self.events = prefix;
        None
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }

    #[cfg(test)]
    pub(crate) fn into_messages(self) -> Vec<Value> {
        self.events
            .into_iter()
            .filter_map(|event| {
                event
                    .has_protocol_wire_message()
                    .then(|| event.into_protocol_message())
            })
            .collect()
    }

    pub(crate) fn into_deliveries(self) -> Vec<BackgroundProtocolEvent> {
        self.events
    }

    pub(crate) fn into_background_events(self) -> Vec<BackgroundProtocolEvent> {
        self.events
    }
}

#[cfg(test)]
pub(crate) fn drain_pending_background_events(
    background_event_rx: &mut CdpBackgroundEventReceiver,
) -> ProtocolOutputSequence {
    let mut events = Vec::new();
    while let Ok(event) = background_event_rx.try_recv() {
        events.push(event);
    }
    ProtocolOutputSequence::from_background_events(events)
}

impl CdpScheduler {
    pub(crate) fn register_automation_javascript_dialog_handler(
        &mut self,
        protocol: FrontendProtocol,
        wait_enabled: bool,
    ) -> bool {
        self.state
            .with_state(|state| {
                state.register_automation_javascript_dialog_handler(protocol, wait_enabled)
            })
            .expect("live protocol actor state")
    }

    pub(crate) fn unregister_automation_javascript_dialog_handler(
        &mut self,
        protocol: FrontendProtocol,
    ) -> ProtocolOutputSequence {
        let events = self
            .state
            .with_state(|state| state.unregister_automation_javascript_dialog_handler(protocol))
            .expect("live protocol actor state");
        ProtocolOutputSequence::from_background_events(events)
    }

    pub(crate) fn register_bidi_javascript_dialog_handler(
        &mut self,
        handlers: moli_protocol::automation::DevToolsJavaScriptDialogHandlers,
    ) {
        self.state
            .with_state(|state| state.register_bidi_javascript_dialog_handler(handlers))
            .expect("live protocol actor state");
    }

    #[cfg(test)]
    pub(crate) fn has_automation_javascript_dialog_handler(&self) -> bool {
        self.state
            .with_state(|state| state.has_automation_javascript_dialog_handler())
            .expect("live protocol actor state")
    }

    pub(crate) fn set_runtime_inspector_response_ready_sender(
        &mut self,
        sender: RuntimeInspectorResponseReadySender,
    ) {
        self.state
            .with_state(|state| state.set_runtime_inspector_response_ready_sender(sender))
            .expect("live protocol actor state");
    }

    fn register_page_screencast(
        &mut self,
        registration: PageScreencastRegistration,
        now: TokioInstant,
    ) {
        let session_id = registration.session_id().map(str::to_owned);
        let interval = page_screencast_interval(
            self.page_screencast_interval_ms,
            registration.every_nth_frame(),
        );
        let ready = &mut self.page_screencast_ready;
        let presentation = self
            .state
            .with_state(|state| {
                state.page_screencast_frame_updates(&registration, || {
                    Arc::clone(ready.get_or_insert_with(Default::default))
                })
            })
            .expect("live protocol actor state")
            .map(|latest| ScreencastPresentation {
                latest,
                next_eligible: None,
            });
        self.page_screencasts.insert(
            session_id,
            PageScreencastSchedule {
                registration,
                interval,
                next_due_at: now,
                known_visual_state: None,
                presentation,
            },
        );
    }

    pub(crate) fn page_screencast_ready_notifier(&self) -> Option<Arc<Notify>> {
        self.page_screencast_ready.clone()
    }

    fn page_screencast_schedule_matches(
        &self,
        session_id: &Option<String>,
        generation: i32,
    ) -> bool {
        self.page_screencasts
            .get(session_id)
            .is_some_and(|schedule| schedule.registration.generation() == generation)
    }

    pub(crate) fn next_page_screencast_deadline(&mut self) -> Option<TokioInstant> {
        let schedules = self
            .page_screencasts
            .iter()
            .map(|(session_id, schedule)| {
                (
                    session_id.clone(),
                    schedule.registration.clone(),
                    schedule.capture_deadline(),
                )
            })
            .collect::<Vec<_>>();
        let mut next_deadline = None;
        for (session_id, registration, deadline) in schedules {
            match self
                .state
                .with_state(|state| state.page_screencast_subscription_status(&registration))
                .expect("live protocol actor state")
            {
                PageScreencastSubscriptionStatus::Inactive => {
                    if self.page_screencast_schedule_matches(&session_id, registration.generation())
                    {
                        self.page_screencasts.remove(&session_id);
                    }
                }
                PageScreencastSubscriptionStatus::Ready => {
                    next_deadline = Some(
                        next_deadline
                            .map_or(deadline, |current: TokioInstant| current.min(deadline)),
                    );
                }
                PageScreencastSubscriptionStatus::CaptureInProgress
                | PageScreencastSubscriptionStatus::AwaitingAck => {}
            }
        }
        next_deadline
    }

    pub(crate) fn start_due_page_screencast_captures(
        &mut self,
        now: TokioInstant,
    ) -> Vec<PendingPageScreencastCapture> {
        let due = self
            .page_screencasts
            .iter()
            .filter(|(_, schedule)| schedule.capture_deadline() <= now)
            .map(|(session_id, schedule)| {
                (
                    session_id.clone(),
                    schedule.registration.clone(),
                    schedule.known_visual_state.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut pending = Vec::with_capacity(due.len());
        for (session_id, registration, known_visual_state) in due {
            match self
                .state
                .with_state(|state| state.page_screencast_subscription_status(&registration))
                .expect("live protocol actor state")
            {
                PageScreencastSubscriptionStatus::Inactive => {
                    if self.page_screencast_schedule_matches(&session_id, registration.generation())
                    {
                        self.page_screencasts.remove(&session_id);
                    }
                }
                PageScreencastSubscriptionStatus::CaptureInProgress
                | PageScreencastSubscriptionStatus::AwaitingAck => {}
                PageScreencastSubscriptionStatus::Ready => {
                    let presented = self
                        .page_screencasts
                        .get_mut(&session_id)
                        .expect("due screencast schedule must exist")
                        .observe_presentation();
                    match self
                        .state
                        .with_state(|state| {
                            state.start_page_screencast_frame_capture(
                                &registration,
                                known_visual_state,
                            )
                        })
                        .expect("live protocol actor state")
                    {
                        PageScreencastCaptureStart::Pending(capture) => {
                            let schedule = self
                                .page_screencasts
                                .get_mut(&session_id)
                                .expect("due screencast schedule must exist");
                            schedule.note_started(now, presented);
                            pending.push(capture);
                        }
                        PageScreencastCaptureStart::Retry => {
                            if let Some(schedule) = self.page_screencasts.get_mut(&session_id)
                                && schedule.registration.generation() == registration.generation()
                            {
                                schedule.retry_at(now + PAGE_SCREENCAST_RETRY_INTERVAL);
                            }
                        }
                        PageScreencastCaptureStart::Stale => {
                            if self.page_screencast_schedule_matches(
                                &session_id,
                                registration.generation(),
                            ) {
                                self.page_screencasts.remove(&session_id);
                            }
                        }
                    }
                }
            }
        }
        pending
    }

    pub(crate) fn complete_page_screencast_capture(
        &mut self,
        completed: moli_protocol::CompletedPageScreencastCapture,
        now: TokioInstant,
    ) -> Option<ScheduledPageScreencastFrame> {
        let session_id = completed.session_id().map(str::to_owned);
        let generation = completed.generation();
        let completion = self
            .state
            .with_state(|state| state.complete_page_screencast_frame_capture(completed))
            .expect("live protocol actor state");
        if !self.page_screencast_schedule_matches(&session_id, generation) {
            return None;
        }
        match completion {
            PageScreencastCaptureCompletion::Frame {
                event,
                visual_state,
            } => Some(ScheduledPageScreencastFrame {
                event,
                session_id,
                generation,
                visual_state,
            }),
            PageScreencastCaptureCompletion::Unchanged => None,
            PageScreencastCaptureCompletion::Retry => {
                let schedule = self
                    .page_screencasts
                    .get_mut(&session_id)
                    .expect("matching screencast schedule must exist");
                schedule.retry_at(now + PAGE_SCREENCAST_RETRY_INTERVAL);
                None
            }
            PageScreencastCaptureCompletion::Stale => {
                self.page_screencasts.remove(&session_id);
                None
            }
        }
    }

    pub(crate) fn note_page_screencast_frame_emitted(
        &mut self,
        session_id: &Option<String>,
        generation: i32,
        visual_state: RendererVisualStateToken,
    ) {
        if let Some(schedule) = self.page_screencasts.get_mut(session_id)
            && schedule.registration.generation() == generation
        {
            schedule.known_visual_state = Some(visual_state);
        }
    }

    pub(crate) fn route_registered_runtime_inspector_response(
        &mut self,
        response: RuntimeInspectorResponseReady,
    ) -> ProtocolOutputSequence {
        let mut response_events = Vec::new();
        let mut background_events = Vec::new();
        self.state
            .with_state(|state| {
                state.route_registered_runtime_inspector_response_into(
                    response,
                    &mut response_events,
                    &mut background_events,
                )
            })
            .expect("live protocol actor state");
        let mut output = ProtocolOutputSequence::from_background_events(background_events);
        output.append(ProtocolOutputSequence::from_background_events(
            response_events,
        ));
        output
    }

    fn new_with_screencast_interval(
        conn: CdpConnection,
        page_screencast_interval_ms: u32,
        protocol_tasks: protocol_task::ProtocolTaskSupervisor,
    ) -> Self {
        Self {
            state: moli_protocol::ProtocolStateOwner::new(conn),
            protocol_tasks,
            pending_navigation_background_events: VecDeque::new(),
            queues: SchedulerQueues::default(),
            page_screencasts: HashMap::new(),
            page_screencast_ready: None,
            page_screencast_interval_ms,
        }
    }

    #[cfg(test)]
    pub(crate) fn new(
        conn: CdpConnection,
    ) -> (
        Self,
        mpsc::UnboundedReceiver<protocol_task::ProtocolWorkCompletion>,
    ) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (
            Self::new_with_screencast_interval(
                conn,
                DEFAULT_SCREENCAST_INTERVAL_MS,
                protocol_task::ProtocolTaskSupervisor::new(sender),
            ),
            receiver,
        )
    }

    pub(crate) fn new_with_initial_state_runtime_config(
        initial_storage_partition: CdpInitialStoragePartition,
        navigation_runtime_config: NavigationRuntimeConfig,
    ) -> (Self, CdpSchedulerEventReceivers) {
        Self::new_with_initial_state_runtime_config_and_target_host_integration(
            initial_storage_partition,
            navigation_runtime_config,
            None,
        )
    }

    pub(crate) fn new_with_initial_state_runtime_config_and_target_host_integration(
        initial_storage_partition: CdpInitialStoragePartition,
        navigation_runtime_config: NavigationRuntimeConfig,
        target_host_integration: Option<CdpTargetHostIntegration>,
    ) -> (Self, CdpSchedulerEventReceivers) {
        Self::new_with_default_target_runtime_initialization(
            initial_storage_partition,
            navigation_runtime_config,
            target_host_integration,
            DefaultTargetRuntimeInitialization::Materialized,
            DEFAULT_SCREENCAST_INTERVAL_MS,
        )
    }

    pub(crate) fn new_with_deferred_default_target_runtime_and_screencast_interval(
        initial_storage_partition: CdpInitialStoragePartition,
        navigation_runtime_config: NavigationRuntimeConfig,
        target_host_integration: Option<CdpTargetHostIntegration>,
        page_screencast_interval_ms: u32,
    ) -> (Self, CdpSchedulerEventReceivers) {
        Self::new_with_default_target_runtime_initialization(
            initial_storage_partition,
            navigation_runtime_config,
            target_host_integration,
            DefaultTargetRuntimeInitialization::Deferred,
            page_screencast_interval_ms,
        )
    }

    fn new_with_default_target_runtime_initialization(
        initial_storage_partition: CdpInitialStoragePartition,
        navigation_runtime_config: NavigationRuntimeConfig,
        target_host_integration: Option<CdpTargetHostIntegration>,
        initialization: DefaultTargetRuntimeInitialization,
        page_screencast_interval_ms: u32,
    ) -> (Self, CdpSchedulerEventReceivers) {
        let mut conn = match initialization {
            DefaultTargetRuntimeInitialization::Materialized => {
                CdpConnection::new_with_initial_storage_partition_and_runtime_config(
                    initial_storage_partition,
                    navigation_runtime_config,
                )
            }
            DefaultTargetRuntimeInitialization::Deferred => {
                CdpConnection::new_with_deferred_navigation_runtime(
                    initial_storage_partition,
                    navigation_runtime_config,
                )
            }
        };
        if let Some(target_host_integration) = target_host_integration {
            target_host_integration.install(&mut conn);
        }
        match initialization {
            DefaultTargetRuntimeInitialization::Materialized => {
                conn.install_default_browser_target();
            }
            DefaultTargetRuntimeInitialization::Deferred => {
                conn.publish_default_browser_target();
            }
        }
        conn.enable_default_target_on_auto_attach();

        let (protocol_work_completion_tx, protocol_work_completion_rx) = mpsc::unbounded_channel();

        let (background_event_tx, background_event_rx) = mpsc::unbounded_channel();
        conn.set_background_event_sender(background_event_tx);
        let (document_activity_completion_tx, document_activity_completion_rx) =
            mpsc::unbounded_channel();
        conn.set_document_activity_completion_sender(document_activity_completion_tx);
        let (background_navigation_completion_tx, background_navigation_completion_rx) =
            mpsc::unbounded_channel();
        conn.set_background_navigation_completion_sender(background_navigation_completion_tx);
        let (renderer_publication_tx, renderer_publication_rx) =
            moli_core::renderer_output_transport_channel();
        conn.set_renderer_publication_sender(renderer_publication_tx);
        let scheduler = Self::new_with_screencast_interval(
            conn,
            page_screencast_interval_ms,
            protocol_task::ProtocolTaskSupervisor::new(protocol_work_completion_tx),
        );
        let state_events_ready = scheduler.state.scheduler_events_ready();
        (
            scheduler,
            CdpSchedulerEventReceivers {
                state_events_ready,
                protocol_work_completion_rx,
                document_activity_completion_rx,
                background_event_rx,
                background_navigation_completion_rx,
                renderer_publication_rx,
            },
        )
    }

    pub(crate) fn start_command_or_request_background_navigation_flush(
        &mut self,
        command: &ParsedCdpCommand,
    ) -> CommandStartAction {
        if self.command_waits_for_navigation_flush(command) {
            return CommandStartAction::NeedsBackgroundNavigationFlush;
        }
        let (step, output_release_permit, command_context) = self.start_command_dispatch(command);
        CommandStartAction::Dispatch {
            step,
            output_release_permit,
            command_context,
        }
    }

    fn start_command_dispatch(
        &mut self,
        command: &ParsedCdpCommand,
    ) -> (
        CommandTaskStep,
        CommandOutputReleasePermit,
        CommandDispatchContext,
    ) {
        let (response_flush_permit, response_flush_context) = self
            .state
            .with_state(|state| state.begin_command_response_flush_permit())
            .expect("live protocol actor state");
        let mut command_context = CommandDispatchContext::new(response_flush_context);
        let dispatch_step = self
            .state
            .with_state(|state| {
                state.start_parsed_command_dispatch_with_context(command, &mut command_context)
            })
            .expect("live protocol actor state");
        // Dispatch registers a session-local renderer call id before the
        // renderer task can be observed by this actor. The response barrier
        // must use that exact id rather than infer one from the frontend CDP
        // request id.
        let runtime_output_barrier = if command.runtime_command_executes_page_javascript() {
            self.state
                .with_state(|state| {
                    state.admit_runtime_command_output_barrier(
                        command.request().id(),
                        command.command_output_session_id(),
                    )
                })
                .expect("live protocol actor state")
        } else {
            None
        };
        let output_release_permit =
            CommandOutputReleasePermit::new(response_flush_permit, runtime_output_barrier);
        let step = self.materialize_command_dispatch_step(dispatch_step);
        (step, output_release_permit, command_context)
    }

    pub(crate) fn complete_pending_command_dispatch_with_context(
        &mut self,
        completed: CompletedCdpCommandDispatch,
        command_context: &mut CommandDispatchContext,
    ) -> CommandTaskStep {
        // Production admission always supplies revocable state access. Every
        // external wait has an owned continuation; this actor turn only joins
        // a ready result and may return the next owned task.
        let step = self
            .state
            .with_state(|state| {
                state.complete_command_dispatch_with_context(completed, command_context)
            })
            .expect("live protocol actor state");
        self.materialize_command_dispatch_step(step)
    }

    pub(crate) fn complete_failed_command_wait_with_context(
        &mut self,
        command_id: Option<u64>,
        session_id: Option<&str>,
        message: &str,
        command_context: &mut CommandDispatchContext,
    ) -> CommandTaskStep {
        let step = self
            .state
            .with_state(|state| {
                state.complete_failed_command_wait_with_context(
                    command_id,
                    session_id,
                    message,
                    command_context,
                )
            })
            .expect("live protocol actor state");
        self.materialize_command_dispatch_step(step)
    }

    fn materialize_command_dispatch_step(&mut self, step: CdpCommandTaskStep) -> CommandTaskStep {
        match step {
            CdpCommandTaskStep::Pending(mut pending) => {
                let scheduler_events = pending.take_scheduler_events();
                self.apply_scheduler_events(scheduler_events);
                CommandTaskStep::Pending(pending)
            }
            CdpCommandTaskStep::Complete(result) => {
                let (
                    events,
                    post_renderer_output_events,
                    renderer_output_boundary,
                    post_response_events,
                    scheduler_events,
                    renderer_output_predecessor,
                ) = result.into_renderer_owner_turn_parts();
                // Outcomes carry wakes only; concrete work remains in the
                // connection-owned FIFO until this common admission boundary.
                self.apply_scheduler_events(scheduler_events);
                CommandTaskStep::Complete(Box::new(
                    CommandTurnOutput::new_with_post_response_events(
                        self.route_background_events_around_inflight_navigation(events),
                        self.route_background_events_around_inflight_navigation(
                            post_response_events,
                        )
                        .into_background_events(),
                    )
                    .with_renderer_output_boundary(
                        renderer_output_boundary,
                        self.route_background_events_around_inflight_navigation(
                            post_renderer_output_events,
                        ),
                    )
                    .with_renderer_output_dependencies(renderer_output_predecessor),
                ))
            }
        }
    }

    pub(crate) async fn execute_automation_command_with_protocol_messages(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: AutomationCommand,
    ) -> AutomationExecution {
        self.execute_owned_automation_command_with_interleaved_progress(
            receivers, command, None, None,
        )
        .await
    }

    pub(crate) fn execute_immediate_automation_command(
        &mut self,
        command: AutomationCommand,
    ) -> AutomationExecution {
        let outcome = match self
            .state
            .with_state(|state| state.try_execute_immediate_automation_command(command))
            .expect("live protocol actor state")
        {
            Ok(outcome) => outcome,
            Err(_) => {
                return AutomationExecution {
                    result: Err(DevToolsError::new(
                        moli_protocol::automation::DevToolsErrorKind::Internal,
                        AutomationCommandRequiresOwnedWait,
                    )),
                    protocol_output: ProtocolOutputSequence::empty(),
                };
            }
        };
        let (result, scheduler, events, predecessor) = outcome.into_complete_parts();
        assert!(
            predecessor.is_none(),
            "finite automation has no renderer wait"
        );
        self.apply_scheduler_events(scheduler);
        AutomationExecution {
            result,
            protocol_output: self.route_background_events_around_inflight_navigation(events),
        }
    }

    pub(crate) async fn execute_internal_protocol_message(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        message: Value,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut context = CommandDispatchContext::default();
        let step = self
            .state
            .with_state(|state| {
                state.start_internal_protocol_command_with_context(
                    &message.to_string(),
                    &mut context,
                )
            })
            .expect("live protocol actor state");
        self.execute_owned_internal_command(receivers, step, context)
            .await
    }

    pub(crate) fn browsing_context_owner(
        &self,
        context: &str,
    ) -> Option<moli_protocol::frame_index::FrameRecord> {
        self.state
            .with_state(|state| state.browsing_context_owner(context))
            .expect("live protocol actor state")
    }

    pub(crate) fn frame_index_snapshot(&self) -> moli_protocol::frame_index::FrameIndex {
        self.state
            .with_state(|state| state.frame_index_snapshot())
            .expect("live protocol actor state")
    }

    async fn execute_owned_internal_command(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        mut step: CdpCommandTaskStep,
        mut context: CommandDispatchContext,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut output = ProtocolOutputSequence::empty();
        let mut failure = None;
        loop {
            match step {
                CdpCommandTaskStep::Complete(outcome) => {
                    match self
                        .apply_renderer_owner_turn_outcome(receivers, outcome)
                        .await
                    {
                        Ok(completed) => output.append(completed),
                        Err(error) => {
                            let (prefix, error) = error.into_parts();
                            output.append(prefix);
                            failure.get_or_insert(error);
                        }
                    }
                    return match failure {
                        Some(error) => Err(RendererOutputTransportFailure::new(output, error)),
                        None => Ok(output),
                    };
                }
                CdpCommandTaskStep::Pending(mut pending) => {
                    self.apply_scheduler_events(pending.take_scheduler_events());
                    let (sender, mut completed) = tokio::sync::oneshot::channel();
                    let _task = command_task::spawn_owned_wait(pending.wait(), move |result| {
                        let _ = sender.send(result);
                    });
                    let result = loop {
                        output.append(self.complete_ready_protocol_residences_after_command());
                        tokio::select! {
                            biased;
                            result = &mut completed => break result.unwrap_or(Err(moli_protocol::OwnedProtocolWaitFailure::Cancelled)),
                            input = receivers.recv_interleaved_input() => {
                                let Some(input) = input else { break Err(moli_protocol::OwnedProtocolWaitFailure::Cancelled); };
                                match self.complete_interleaved_scheduler_input(receivers, input).await {
                                    Ok(events) => output.append(events),
                                    Err(error) => {
                                        let (prefix, error) = error.into_parts();
                                        output.append(prefix);
                                        failure.get_or_insert(error);
                                        break Err(moli_protocol::OwnedProtocolWaitFailure::Cancelled);
                                    }
                                }
                            }
                        }
                    };
                    step = match result {
                        Ok(completed) => self
                            .state
                            .with_state(|state| {
                                state
                                    .complete_command_dispatch_with_context(completed, &mut context)
                            })
                            .expect("live protocol actor state"),
                        Err(error) => self
                            .state
                            .with_state(|state| {
                                state.complete_failed_command_wait_with_context(
                                    None,
                                    None,
                                    error.message(),
                                    &mut context,
                                )
                            })
                            .expect("live protocol actor state"),
                    };
                }
            }
        }
    }

    pub(crate) fn enable_network_listener_for_target(&mut self, target_id: &str) -> bool {
        self.state
            .with_state(|state| state.enable_network_listener_for_target(target_id))
            .expect("live protocol actor state")
    }

    pub(crate) fn disable_network_listener_for_target(&mut self, target_id: &str) -> bool {
        self.state
            .with_state(|state| state.disable_network_listener_for_target(target_id))
            .expect("live protocol actor state")
    }

    pub(crate) fn enable_file_dialog_opened_listener_for_target(
        &mut self,
        target_id: &str,
    ) -> bool {
        self.state
            .with_state(|state| state.enable_file_dialog_opened_listener_for_target(target_id))
            .expect("live protocol actor state")
    }

    pub(crate) fn disable_file_dialog_opened_listener_for_target(
        &mut self,
        target_id: &str,
    ) -> bool {
        self.state
            .with_state(|state| state.disable_file_dialog_opened_listener_for_target(target_id))
            .expect("live protocol actor state")
    }

    pub(crate) fn enable_webdriver_bidi_download_events(&mut self) -> bool {
        self.state
            .with_state(|state| state.enable_webdriver_bidi_download_events())
            .expect("live protocol actor state")
    }

    pub(crate) fn disable_webdriver_bidi_download_events(&mut self) -> bool {
        self.state
            .with_state(|state| state.disable_webdriver_bidi_download_events())
            .expect("live protocol actor state")
    }

    pub(crate) fn worker_target_id_for_session(&self, session_id: Option<&str>) -> Option<String> {
        self.state
            .with_state(|state| state.worker_target_id_for_session(session_id))
            .expect("live protocol actor state")
    }

    pub(crate) async fn enable_runtime_listener_for_target(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        target_id: &str,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        self.set_runtime_listener_for_target(receivers, target_id, true)
            .await
    }

    pub(crate) async fn disable_runtime_listener_for_target(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        target_id: &str,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        self.set_runtime_listener_for_target(receivers, target_id, false)
            .await
    }

    async fn set_runtime_listener_for_target(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        target_id: &str,
        enabled: bool,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut context = CommandDispatchContext::default();
        let Some(step) = self
            .state
            .with_state(|state| {
                state.start_runtime_listener_for_target_with_context(
                    target_id,
                    enabled,
                    &mut context,
                )
            })
            .expect("live protocol actor state")
        else {
            return Ok(ProtocolOutputSequence::empty());
        };
        self.execute_owned_internal_command(receivers, step, context)
            .await
    }

    pub(crate) fn navigation_completion_key(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
        wait: Option<DevToolsNavigationWait>,
        result: &Result<AutomationResult, DevToolsError>,
    ) -> Option<moli_protocol::DevToolsDocumentLifecycleWaitKey> {
        let milestone = devtools_navigation_lifecycle_milestone(wait)?;
        let loader = devtools_navigation_result_loader_id(result)?;
        self.state
            .with_state(|state| {
                state.capture_devtools_document_lifecycle_wait_key(context, &loader, milestone)
            })
            .expect("live protocol actor state")
    }

    pub(crate) fn poll_navigation_completion(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
        key: &moli_protocol::DevToolsDocumentLifecycleWaitKey,
    ) -> Option<Result<(), DevToolsError>> {
        let state = self
            .state
            .with_state(|state| state.devtools_document_lifecycle_wait_state(context, key))
            .expect("live protocol actor state");
        let dialog = self
            .state
            .with_state(|state| state.has_pending_javascript_dialog_for_devtools_context(context))
            .expect("live protocol actor state");
        if dialog {
            return Some(Ok(()));
        }
        if state == moli_protocol::DevToolsDocumentLifecycleWaitState::Pending
            || (state == moli_protocol::DevToolsDocumentLifecycleWaitState::Reached
                && key.milestone() == RendererDocumentLifecycleMilestone::Load
                && self.has_main_document_post_load_work_for_devtools_context(context))
        {
            return None;
        }
        Some(devtools_document_lifecycle_wait_error(state, key.milestone()).map_or(Ok(()), Err))
    }

    pub(crate) fn release_navigation_completion(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
        key: &moli_protocol::DevToolsDocumentLifecycleWaitKey,
    ) {
        self.state
            .with_state(|state| state.release_devtools_document_lifecycle_wait_key(context, key))
            .expect("live protocol actor state");
    }

    pub(crate) async fn execute_automation_command_with_external_load_wait(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: AutomationCommand,
    ) -> Result<AutomationResult, DevToolsError> {
        self.execute_automation_command_with_external_load_wait_and_protocol_messages(
            receivers, command,
        )
        .await
        .result
    }

    pub(crate) async fn execute_automation_command_with_external_load_wait_and_protocol_messages(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: AutomationCommand,
    ) -> AutomationExecution {
        self.execute_automation_command_with_external_load_wait_and_protocol_messages_inner(
            receivers, command, None, None, None,
        )
        .await
        .execution
    }

    pub(crate) async fn execute_automation_command_with_external_load_wait_and_document_residence(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: AutomationCommand,
        timeout: Option<std::time::Duration>,
        expected_page: Option<&DevToolsDocumentResidenceIdentity>,
    ) -> AutomationDocumentExecution {
        self.execute_automation_command_with_external_load_wait_and_protocol_messages_inner(
            receivers,
            command,
            timeout,
            None,
            expected_page,
        )
        .await
    }

    async fn execute_automation_command_with_external_load_wait_and_protocol_messages_inner(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: AutomationCommand,
        timeout: Option<std::time::Duration>,
        background_command_id: Option<u64>,
        expected_page: Option<&DevToolsDocumentResidenceIdentity>,
    ) -> AutomationDocumentExecution {
        let navigation_wait = devtools_navigation_wait(&command);
        let navigation_lifecycle_milestone =
            devtools_navigation_lifecycle_milestone(navigation_wait);
        let navigation_context = command.context().clone();
        let validate_root_document_lifecycle = navigation_lifecycle_milestone.is_some()
            && self
                .state
                .with_state(|state| {
                    state.devtools_context_routes_to_top_level_target(&navigation_context)
                })
                .expect("live protocol actor state");
        let mut foreground_navigation_network_barrier =
            ForegroundNavigationNetworkBarrier::for_navigation_wait(navigation_wait);
        let mut protocol_output = match self
            .drain_inflight_background_navigation_before_internal_command(
                receivers,
                &command,
                &navigation_context,
                timeout,
            )
            .await
        {
            Ok(output) => output,
            Err(failure) => {
                let (protocol_output, error) = failure.into_parts();
                return AutomationDocumentExecution {
                    execution: AutomationExecution {
                        result: Err(error),
                        protocol_output,
                    },
                    page_residence: None,
                };
            }
        };
        // Document commands may have drained an earlier navigation. Capture
        // and authorize their Document afterwards, so a DOM reference cannot
        // pass a pre-drain check then reach a replacement in the same Page.
        let page_residence =
            self.document_residence_identity_for_devtools_context(&navigation_context);
        if expected_page.is_some_and(|expected| page_residence.as_ref() != Some(expected)) {
            return AutomationDocumentExecution {
                execution: AutomationExecution {
                    result: Err(DevToolsError::new(
                        moli_protocol::automation::DevToolsErrorKind::NoSuchNode,
                        "DOM reference belongs to a replaced Document",
                    )),
                    protocol_output,
                },
                page_residence,
            };
        }
        let navigation_command_output_start = protocol_output.len();
        let mut execution = self
            .execute_owned_automation_command_with_interleaved_progress(
                receivers,
                command,
                timeout,
                background_command_id,
            )
            .await;
        let expected_document_loader_id = devtools_navigation_result_loader_id(&execution.result);
        let mut document_lifecycle_wait_key =
            if validate_root_document_lifecycle && execution.result.is_ok() {
                expected_document_loader_id
                    .as_deref()
                    .zip(navigation_lifecycle_milestone)
                    .and_then(|(loader_id, milestone)| {
                        self.state
                            .with_state(|state| {
                                state.capture_devtools_document_lifecycle_wait_key(
                                    &navigation_context,
                                    loader_id,
                                    milestone,
                                )
                            })
                            .expect("live protocol actor state")
                    })
            } else {
                None
            };
        protocol_output
            .append(foreground_navigation_network_barrier.route_output(execution.protocol_output));
        execution.protocol_output = protocol_output;
        let output = self.complete_ready_protocol_residences_after_command();
        execution
            .protocol_output
            .append(foreground_navigation_network_barrier.route_output(output));
        if execution.result.is_ok()
            && validate_root_document_lifecycle
            && document_lifecycle_wait_key.is_none()
        {
            document_lifecycle_wait_key = expected_document_loader_id
                .as_deref()
                .zip(navigation_lifecycle_milestone)
                .and_then(|(loader_id, milestone)| {
                    self.state
                        .with_state(|state| {
                            state.capture_devtools_document_lifecycle_wait_key(
                                &navigation_context,
                                loader_id,
                                milestone,
                            )
                        })
                        .expect("live protocol actor state")
                });
        }
        if execution.result.is_ok()
            && let Some(key) = document_lifecycle_wait_key.as_ref()
        {
            let output = self
                .wait_for_document_lifecycle(receivers, &navigation_context, key)
                .await;
            let output = match output {
                Ok(output) => output,
                Err(failure) => {
                    let (output, error) = failure.into_parts();
                    execution.result = Err(error);
                    output
                }
            };
            execution
                .protocol_output
                .append(foreground_navigation_network_barrier.route_output(output));
        }
        if execution.result.is_ok() && matches!(navigation_wait, Some(DevToolsNavigationWait::Load))
        {
            let output = self
                .drain_main_document_post_load_work_until_complete(receivers, &navigation_context)
                .await;
            let output = match output {
                Ok(output) => output,
                Err(failure) => {
                    let (output, error) = failure.into_parts();
                    execution.result = Err(error);
                    output
                }
            };
            execution
                .protocol_output
                .append(foreground_navigation_network_barrier.route_output(output));
            let output = self.complete_ready_protocol_residences_after_command();
            execution
                .protocol_output
                .append(foreground_navigation_network_barrier.route_output(output));
        }
        if execution.result.is_ok() && validate_root_document_lifecycle {
            let expected_download_frame_id = document_lifecycle_wait_key
                .as_ref()
                .map(|key| key.frame_id())
                .or_else(|| {
                    navigation_context
                        .target_id
                        .as_ref()
                        .map(|target_id| target_id.as_str())
                });
            let observed_download = expected_download_frame_id.is_some_and(|frame_id| {
                execution
                    .protocol_output
                    .contains_download_start_for_frame_since(
                        frame_id,
                        navigation_command_output_start,
                    )
            });
            let observed_lifecycle_protocol_event =
                matches!(
                    navigation_lifecycle_milestone,
                    Some(RendererDocumentLifecycleMilestone::Load)
                ) && document_lifecycle_wait_key.as_ref().is_some_and(|key| {
                    execution
                        .protocol_output
                        .contains_document_load_for_since(key, navigation_command_output_start)
                });
            // A pre-commit navigation can legitimately have no renderer key yet
            // (for example while an auth challenge owns the response). Its
            // background command response remains the completion authority.
            if !observed_download
                && !observed_lifecycle_protocol_event
                && !self
                    .state
                    .with_state(|state| {
                        state
                            .has_pending_javascript_dialog_for_devtools_context(&navigation_context)
                    })
                    .expect("live protocol actor state")
            {
                if let Some(key) = document_lifecycle_wait_key.as_ref() {
                    let wait_state = self
                        .state
                        .with_state(|state| {
                            state.devtools_document_lifecycle_wait_state(&navigation_context, key)
                        })
                        .expect("live protocol actor state");
                    if let Some(error) =
                        devtools_document_lifecycle_wait_error(wait_state, key.milestone())
                    {
                        execution.result = Err(error);
                    }
                } else if !self
                    .state
                    .with_state(|state| {
                        state.devtools_context_routes_to_top_level_target(&navigation_context)
                    })
                    .expect("live protocol actor state")
                {
                    execution.result = Err(DevToolsError::new(
                        moli_protocol::automation::DevToolsErrorKind::NoSuchTarget,
                        "Target closed before navigation load",
                    ));
                }
            }
            if let Some(key) = document_lifecycle_wait_key.as_ref() {
                self.state
                    .with_state(|state| {
                        state.release_devtools_document_lifecycle_wait_key(&navigation_context, key)
                    })
                    .expect("live protocol actor state");
            }
        }
        execution
            .protocol_output
            .append(foreground_navigation_network_barrier.finish());
        AutomationDocumentExecution {
            execution,
            // Script may itself replace the Document with document.open().
            // Any returned DOM references belong to the resulting Document.
            // A command that removes its own frame can still return a value;
            // retain its original identity when the route no longer exists.
            // That retired identity cannot authorize a later DOM command.
            page_residence: self
                .document_residence_identity_for_devtools_context(&navigation_context)
                .or(page_residence),
        }
    }

    async fn drain_inflight_background_navigation_before_internal_command(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        command: &AutomationCommand,
        context: &moli_protocol::automation::AutomationContext,
        timeout: Option<Duration>,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut out = ProtocolOutputSequence::empty();
        // Dialog operations are finite Page-owned operations. Classic adds its
        // own navigation wait, interrupted by a live dialog just as ChromeDriver's
        // ExecuteAlertCommand permits UnexpectedAlertOpen. BiDi has no such wait.
        let classic_dialog = context.protocol == FrontendProtocol::WebDriverClassic
            && devtools_command_is_javascript_dialog_operation(command);
        if !classic_dialog && devtools_command_bypasses_document_admission(command) {
            return Ok(out);
        }
        let deadline = classic_dialog
            .then(|| timeout.map(|timeout| TokioInstant::now() + timeout))
            .flatten();
        while self
            .state
            .with_state(|state| {
                state.has_inflight_background_navigation_for_devtools_context(context)
                    && !(classic_dialog
                        && state.has_current_javascript_dialog_for_devtools_context(context))
            })
            .expect("live protocol actor state")
        {
            let input = match deadline {
                Some(deadline) => tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(deadline) => Err(()),
                    input = receivers.recv_interleaved_input() => Ok(input),
                },
                None => Ok(receivers.recv_interleaved_input().await),
            };
            let input = match input {
                Ok(input) => input,
                Err(()) => {
                    // StopLoading acknowledges finite browser-side cancellation;
                    // its exact Native cleanup is owned by the task supervisor,
                    // so a blocked Renderer cannot withhold this timeout reply.
                    let stopped = self
                        .execute_owned_automation_command_with_interleaved_progress(
                            receivers,
                            AutomationCommand::StopLoading(
                                moli_protocol::automation::DevToolsStopLoadingCommand {
                                    context: context.clone(),
                                },
                            ),
                            None,
                            None,
                        )
                        .await;
                    out.append(stopped.protocol_output);
                    let error = stopped.result.err().unwrap_or_else(|| {
                        DevToolsError::new(
                            moli_protocol::automation::DevToolsErrorKind::Timeout,
                            "navigation wait timed out",
                        )
                    });
                    return Err(RendererOutputTransportFailure::new(out, error));
                }
            };
            let Some(input) = input else {
                return Err(RendererOutputTransportFailure::new(
                    out,
                    renderer_output_transport_terminal_error(
                        &receivers.renderer_publication_rx,
                        "the in-flight navigation completed",
                    ),
                ));
            };
            // Selection may race the deadline; once taken, the move-owned
            // input is completed outside that race, never abandoned halfway.
            out.append(
                self.complete_interleaved_scheduler_input(receivers, input)
                    .await?,
            );
        }
        Ok(out)
    }

    async fn wait_for_document_lifecycle(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        context: &moli_protocol::automation::AutomationContext,
        key: &moli_protocol::DevToolsDocumentLifecycleWaitKey,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut out = ProtocolOutputSequence::empty();
        while self
            .state
            .with_state(|state| state.devtools_document_lifecycle_wait_state(context, key))
            .expect("live protocol actor state")
            == moli_protocol::DevToolsDocumentLifecycleWaitState::Pending
            && !self
                .state
                .with_state(|state| {
                    state.has_pending_javascript_dialog_for_devtools_context(context)
                })
                .expect("live protocol actor state")
        {
            // Waiting observes the journal; it must still let ready owner
            // actions (including a script-requested navigation) progress.
            // These actions no longer run beside a load-waiting workflow.
            let ready = self.complete_ready_protocol_residences_for_external_load_wait();
            let made_output = !ready.is_empty();
            out.append(ready);
            if made_output
                || self
                    .state
                    .with_state(|state| {
                        state.devtools_document_lifecycle_wait_state(context, key)
                            != moli_protocol::DevToolsDocumentLifecycleWaitState::Pending
                    })
                    .expect("live protocol actor state")
                || self
                    .state
                    .with_state(|state| {
                        state.has_pending_javascript_dialog_for_devtools_context(context)
                    })
                    .expect("live protocol actor state")
            {
                continue;
            }
            let Some(input) = receivers.recv_interleaved_input().await else {
                return Err(RendererOutputTransportFailure::new(
                    out,
                    renderer_output_transport_terminal_error(
                        &receivers.renderer_publication_rx,
                        "the document lifecycle observation completed",
                    ),
                ));
            };
            out.append(
                self.complete_interleaved_scheduler_input(receivers, input)
                    .await?,
            );
        }
        Ok(out)
    }

    /// Waits for one exact target's current Document to reach `milestone`.
    ///
    /// This is the protocol-neutral equivalent of ChromeDriver's
    /// `WaitForPendingNavigations`: first wait until any in-flight navigation
    /// commits, then register against that exact committed Document. If a
    /// successor Document replaces it before the milestone, restart from the
    /// target route instead of observing or commanding the stale renderer.
    pub(crate) async fn wait_for_devtools_context_document_lifecycle(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        context: &moli_protocol::automation::AutomationContext,
        milestone: RendererDocumentLifecycleMilestone,
        timeout: Option<std::time::Duration>,
    ) -> AutomationExecution {
        use moli_protocol::automation::DevToolsErrorKind;
        use moli_protocol::{DevToolsDocumentLifecycleWaitState, DevToolsDocumentNavigationState};

        let started = Instant::now();
        let mut protocol_output = ProtocolOutputSequence::empty();

        loop {
            let navigation_state = self
                .state
                .with_state(|state| state.devtools_context_document_navigation_state(context))
                .expect("live protocol actor state");
            let loader_id = match navigation_state.clone() {
                DevToolsDocumentNavigationState::Unavailable => {
                    return AutomationExecution {
                        result: Err(DevToolsError::new(
                            DevToolsErrorKind::NoSuchTarget,
                            "Target closed while waiting for document navigation",
                        )),
                        protocol_output,
                    };
                }
                DevToolsDocumentNavigationState::PendingNavigation
                | DevToolsDocumentNavigationState::AwaitingCommit => {
                    let ready = self.complete_ready_protocol_residences_for_external_load_wait();
                    let ready_was_empty = ready.is_empty();
                    protocol_output.append(ready);
                    if !ready_was_empty
                        || self
                            .state
                            .with_state(|state| {
                                state.devtools_context_document_navigation_state(context)
                            })
                            .expect("live protocol actor state")
                            != navigation_state
                    {
                        continue;
                    }
                    match self
                        .wait_for_interleaved_scheduler_progress_before_deadline(
                            receivers, started, timeout,
                        )
                        .await
                    {
                        Ok(progress) => protocol_output.append(progress),
                        Err(failure) => {
                            let (progress, error) = failure.into_parts();
                            protocol_output.append(progress);
                            return AutomationExecution {
                                result: Err(error),
                                protocol_output,
                            };
                        }
                    }
                    continue;
                }
                DevToolsDocumentNavigationState::Committed { loader_id } => loader_id,
            };

            let Some(key) = self
                .state
                .with_state(|state| {
                    state.capture_devtools_document_lifecycle_wait_key(
                        context, &loader_id, milestone,
                    )
                })
                .expect("live protocol actor state")
            else {
                // The target route and lifecycle journal are published by
                // distinct owner turns. Let ordered ingress settle them, then
                // resolve the target again; never infer a Document from an old
                // loader id.
                let ready = self.complete_ready_protocol_residences_for_external_load_wait();
                let ready_was_empty = ready.is_empty();
                protocol_output.append(ready);
                if !ready_was_empty
                    || self
                        .state
                        .with_state(|state| {
                            state.devtools_context_document_navigation_state(context)
                        })
                        .expect("live protocol actor state")
                        != (DevToolsDocumentNavigationState::Committed {
                            loader_id: loader_id.clone(),
                        })
                {
                    continue;
                }
                match self
                    .wait_for_interleaved_scheduler_progress_before_deadline(
                        receivers, started, timeout,
                    )
                    .await
                {
                    Ok(progress) => protocol_output.append(progress),
                    Err(failure) => {
                        let (progress, error) = failure.into_parts();
                        protocol_output.append(progress);
                        return AutomationExecution {
                            result: Err(error),
                            protocol_output,
                        };
                    }
                }
                continue;
            };

            loop {
                let wait_state = self
                    .state
                    .with_state(|state| state.devtools_document_lifecycle_wait_state(context, &key))
                    .expect("live protocol actor state");
                match wait_state {
                    DevToolsDocumentLifecycleWaitState::Reached => {
                        self.state
                            .with_state(|state| {
                                state.release_devtools_document_lifecycle_wait_key(context, &key)
                            })
                            .expect("live protocol actor state");
                        return AutomationExecution {
                            result: Ok(AutomationResult::Empty),
                            protocol_output,
                        };
                    }
                    DevToolsDocumentLifecycleWaitState::Superseded => {
                        self.state
                            .with_state(|state| {
                                state.release_devtools_document_lifecycle_wait_key(context, &key)
                            })
                            .expect("live protocol actor state");
                        break;
                    }
                    DevToolsDocumentLifecycleWaitState::Interrupted
                    | DevToolsDocumentLifecycleWaitState::Unavailable => {
                        self.state
                            .with_state(|state| {
                                state.release_devtools_document_lifecycle_wait_key(context, &key)
                            })
                            .expect("live protocol actor state");
                        return AutomationExecution {
                            result: Err(devtools_document_lifecycle_wait_error(
                                wait_state, milestone,
                            )
                            .expect("terminal lifecycle wait state should produce an error")),
                            protocol_output,
                        };
                    }
                    DevToolsDocumentLifecycleWaitState::Pending => {}
                }

                let ready = self.complete_ready_protocol_residences_for_external_load_wait();
                let ready_was_empty = ready.is_empty();
                protocol_output.append(ready);
                if !ready_was_empty
                    || self
                        .state
                        .with_state(|state| {
                            state.devtools_document_lifecycle_wait_state(context, &key)
                        })
                        .expect("live protocol actor state")
                        != wait_state
                {
                    continue;
                }
                match self
                    .wait_for_interleaved_scheduler_progress_before_deadline(
                        receivers, started, timeout,
                    )
                    .await
                {
                    Ok(progress) => protocol_output.append(progress),
                    Err(failure) => {
                        let (progress, error) = failure.into_parts();
                        protocol_output.append(progress);
                        self.state
                            .with_state(|state| {
                                state.release_devtools_document_lifecycle_wait_key(context, &key)
                            })
                            .expect("live protocol actor state");
                        return AutomationExecution {
                            result: Err(error),
                            protocol_output,
                        };
                    }
                }
            }
        }
    }

    async fn wait_for_interleaved_scheduler_progress_before_deadline(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        started: Instant,
        timeout: Option<std::time::Duration>,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        use moli_protocol::automation::DevToolsErrorKind;

        let input = match timeout {
            Some(timeout) => {
                let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                    return Err(RendererOutputTransportFailure::without_output(
                        DevToolsError::new(DevToolsErrorKind::Timeout, "navigation wait timed out"),
                    ));
                };
                match tokio::time::timeout(remaining, receivers.recv_interleaved_input()).await {
                    Ok(progress) => progress,
                    Err(_) => {
                        return Err(RendererOutputTransportFailure::without_output(
                            DevToolsError::new(
                                DevToolsErrorKind::Timeout,
                                "navigation wait timed out",
                            ),
                        ));
                    }
                }
            }
            None => receivers.recv_interleaved_input().await,
        };
        let input = input.ok_or_else(|| {
            RendererOutputTransportFailure::without_output(DevToolsError::new(
                DevToolsErrorKind::NoSuchSession,
                "Protocol runtime stopped while waiting for document navigation",
            ))
        })?;
        self.complete_interleaved_scheduler_input(receivers, input)
            .await
    }

    fn drain_main_document_post_load_work_for_wait(
        &mut self,
        context: &moli_protocol::automation::AutomationContext,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        loop {
            if self
                .state
                .with_state(|state| {
                    state.has_inflight_background_navigation_for_devtools_context(context)
                })
                .expect("live protocol actor state")
                || !self.front_protocol_residence_is_post_load_action_for_context(context)
            {
                return out;
            }
            if self.queues.front_has_open_load_binding_window() {
                self.queues.close_front_load_binding_window();
                continue;
            }
            if !self
                .state
                .with_state(|state| self.queues.should_complete_next_residence(&state))
                .expect("live protocol actor state")
                || !self
                    .queues
                    .protocol_residences
                    .front()
                    .is_some_and(|residence| {
                        matches!(
                            residence,
                            ProtocolSchedulerResidence::ProtocolWork { work, .. }
                                if work.kind()
                                    == ProtocolSchedulerWorkKind::MainDocumentLoadOwnerAction
                        )
                    })
            {
                return out;
            }
            let Some(residence) = self.queues.pop_next_protocol_residence() else {
                return out;
            };
            out.append(self.complete_protocol_residence(residence));
        }
    }

    async fn drain_main_document_post_load_work_until_complete(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        context: &moli_protocol::automation::AutomationContext,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut out = ProtocolOutputSequence::empty();
        loop {
            out.append(self.drain_background_events_around_inflight_navigation(
                &mut receivers.background_event_rx,
            ));
            out.append(self.drain_main_document_post_load_work_for_wait(context));
            out.append(self.drain_background_events_around_inflight_navigation(
                &mut receivers.background_event_rx,
            ));
            if !self.has_main_document_post_load_work_for_devtools_context(context) {
                return Ok(out);
            }
            out.append(self.complete_ready_protocol_residences_for_external_load_wait());
            if !self.has_main_document_post_load_work_for_devtools_context(context) {
                return Ok(out);
            }
            if self
                .state
                .with_state(|state| {
                    state.has_pending_javascript_dialog_for_devtools_context(context)
                })
                .expect("live protocol actor state")
            {
                return Ok(out);
            }
            let Some(input) = receivers.recv_interleaved_input().await else {
                return Err(RendererOutputTransportFailure::new(
                    out,
                    renderer_output_transport_terminal_error(
                        &receivers.renderer_publication_rx,
                        "the deferred document load completed",
                    ),
                ));
            };
            out.append(
                self.complete_interleaved_scheduler_input(receivers, input)
                    .await?,
            );
            if !self.has_main_document_post_load_work_for_devtools_context(context) {
                return Ok(out);
            }
        }
    }

    pub(crate) fn complete_ready_protocol_residences_for_external_load_wait(
        &mut self,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        let mut snapshot = self.queues.take_external_load_wait_snapshot();
        let mut retained = VecDeque::new();
        let mut blocked_target_ids = Vec::new();
        while let Some(mut residence) = snapshot.pop_front() {
            self.queues
                .close_checked_out_load_binding_window(&mut residence);
            let target_ids = self.protocol_residence_navigation_gate_target_ids(&residence);
            let has_pending_target_predecessor = target_ids
                .iter()
                .any(|target_id| blocked_target_ids.contains(target_id));
            let has_pending_scheduler_predecessor = !self
                .state
                .with_state(|state| {
                    self.queues
                        .residence_is_ready_to_complete(&residence, &state)
                })
                .expect("live protocol actor state");
            if has_pending_target_predecessor || has_pending_scheduler_predecessor {
                retained.push_back(residence);
                append_unique_target_ids(&mut blocked_target_ids, target_ids);
                continue;
            }
            out.append(self.complete_protocol_residence(residence));
        }
        if !retained.is_empty() {
            self.queues.restore_snapshot_to_front(retained);
        }
        out
    }

    pub(crate) fn complete_ready_protocol_residences_after_command(
        &mut self,
    ) -> ProtocolOutputSequence {
        let snapshot = self.queues.take_command_followup_snapshot();
        self.complete_protocol_residence_snapshot(snapshot)
    }

    /// Completes frozen outputs admitted from one exact renderer stream before
    /// exposing the Runtime response fenced by `predecessor`.
    pub(crate) fn complete_renderer_output_predecessor_before_runtime_response(
        &mut self,
        predecessor: &moli_core::RendererOutputFence,
    ) -> ProtocolOutputSequence {
        let cursor = predecessor.cursor();
        let snapshot = self
            .queues
            .take_renderer_output_predecessor_snapshot(cursor);
        self.complete_protocol_residence_snapshot(snapshot)
    }

    async fn advance_renderer_projection(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        boundary: &'static str,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        tokio::select! {
            biased;
            _ = receivers.state_events_ready.notified() => {
                self.apply_protocol_state_events();
                Ok(ProtocolOutputSequence::empty())
            }
            completion = receivers.protocol_work_completion_rx.recv(), if !receivers.protocol_work_completion_rx.is_closed() => {
                let Some(completion) = completion else { return Ok(ProtocolOutputSequence::empty()); };
                self.complete_protocol_work(completion).map_err(|error| {
                    RendererOutputTransportFailure::without_output(DevToolsError::new(
                        moli_protocol::automation::DevToolsErrorKind::Internal, error.to_string(),
                    ))
                })
            }
            publication = receivers.renderer_publication_rx.recv() => {
                let Some(publication) = publication else {
                    return Err(RendererOutputTransportFailure::without_output(
                        renderer_output_transport_terminal_error(&receivers.renderer_publication_rx, boundary),
                    ));
                };
                Ok(self.ingest_renderer_publication_now(publication))
            }
        }
    }

    /// Projects the exact renderer stream position owned by a DevTools
    /// command before its protocol-neutral result leaves the scheduler.
    ///
    /// The renderer reply and concrete publication use independent channels.
    /// Merely completing the command future therefore does not imply that the
    /// owner actions produced by that turn are visible in protocol state. In
    /// particular, a `window.open()` result must not be serialized for
    /// WebDriver until its popup target has been created. This is the direct
    /// scheduler counterpart of the frontend actor's response fence.
    pub(crate) async fn project_renderer_output_predecessor_before_devtools_result(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        predecessor: &moli_core::RendererOutputFence,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut output = ProtocolOutputSequence::empty();
        while !self
            .state
            .with_state(|state| state.renderer_output_cursor_is_projected(predecessor.cursor()))
            .expect("live protocol actor state")
        {
            match self
                .advance_renderer_projection(receivers, "the command predecessor was projected")
                .await
            {
                Ok(progress) => output.append(progress),
                Err(failure) => {
                    let (prefix, error) = failure.into_parts();
                    output.append(prefix);
                    return Err(RendererOutputTransportFailure::new(output, error));
                }
            }
        }
        output
            .append(self.complete_renderer_output_predecessor_before_runtime_response(predecessor));
        Ok(output)
    }

    fn complete_protocol_residence_snapshot(
        &mut self,
        mut snapshot: VecDeque<ProtocolSchedulerResidence>,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        let mut retained = VecDeque::new();
        let mut blocked_target_ids = Vec::new();
        while let Some(mut residence) = snapshot.pop_front() {
            // This is an execution dependency of this action, not a barrier
            // on later output from its target. Such output can be needed to
            // finish the very command whose permit the action observes.
            if residence.waits_for_command_output() {
                retained.push_back(residence);
                continue;
            }
            let target_ids = self.protocol_residence_navigation_gate_target_ids(&residence);
            if self.protocol_residence_waits_for_navigation(
                &residence,
                &target_ids,
                &blocked_target_ids,
            ) {
                append_unique_target_ids(&mut blocked_target_ids, target_ids);
                retained.push_back(residence);
                continue;
            }
            self.queues
                .close_checked_out_load_binding_window(&mut residence);
            if !self
                .state
                .with_state(|state| {
                    self.queues
                        .residence_is_ready_to_complete(&residence, &state)
                })
                .expect("live protocol actor state")
            {
                append_unique_target_ids(&mut blocked_target_ids, target_ids);
                retained.push_back(residence);
                continue;
            }
            out.append(self.complete_protocol_residence(residence));
        }
        if !retained.is_empty() {
            self.queues.restore_snapshot_to_front(retained);
        }
        out
    }

    fn protocol_residence_navigation_gate_target_ids(
        &self,
        residence: &ProtocolSchedulerResidence,
    ) -> Vec<String> {
        match residence {
            ProtocolSchedulerResidence::RendererOutputPublication(work) => self
                .state
                .with_state(|state| work.output.navigation_gate_target_ids(&state))
                .expect("live protocol actor state"),
            ProtocolSchedulerResidence::ProtocolWork { work, .. } => work
                .navigation_gate_target_id()
                .map(str::to_owned)
                .into_iter()
                .collect(),
        }
    }

    fn protocol_targets_have_inflight_background_navigation(&self, target_ids: &[String]) -> bool {
        target_ids.iter().any(|target_id| {
            self.state
                .with_state(|state| state.has_inflight_background_navigation_for_target(target_id))
                .expect("live protocol actor state")
        })
    }

    /// Share this decision between readiness probing and snapshot draining.
    /// Otherwise a load-blocked observation in front can indirectly reapply
    /// the very gate that a replacement navigation is allowed to bypass.
    fn protocol_residence_waits_for_navigation(
        &self,
        residence: &ProtocolSchedulerResidence,
        target_ids: &[String],
        blocked_target_ids: &[String],
    ) -> bool {
        use moli_protocol::ProtocolNavigationDependency;
        let pending_load = self.protocol_targets_have_inflight_background_navigation(target_ids);
        let dependency = residence.navigation_dependency();
        if dependency == ProtocolNavigationDependency::ReplacesPendingLoad
            && pending_load
            && !target_ids.is_empty()
        {
            return false;
        }
        target_ids
            .iter()
            .any(|target| blocked_target_ids.contains(target))
            || (dependency == ProtocolNavigationDependency::AfterLoad && pending_load)
    }

    fn next_ungated_protocol_residence_index(&self) -> Option<usize> {
        // A target-local navigation is an ordering barrier only for later
        // work from the same target. Keep those lanes ordered while allowing
        // an independent target to advance, matching Chromium's per-frame
        // NavigationRequest ownership.
        let mut blocked_target_ids = Vec::new();
        for (index, residence) in self.queues.protocol_residences.iter().enumerate() {
            if residence.waits_for_command_output() {
                continue;
            }
            if self.queues.renderer_output_source_is_pending(residence) {
                continue;
            }
            let target_ids = self.protocol_residence_navigation_gate_target_ids(residence);
            if self.protocol_residence_waits_for_navigation(
                residence,
                &target_ids,
                &blocked_target_ids,
            ) {
                append_unique_target_ids(&mut blocked_target_ids, target_ids);
                continue;
            }
            if self
                .state
                .with_state(|state| self.queues.residence_scheduler_step(residence, &state))
                .expect("live protocol actor state")
                == ProtocolSchedulerStep::Wait
            {
                append_unique_target_ids(&mut blocked_target_ids, target_ids);
                continue;
            }
            return Some(index);
        }
        None
    }

    pub(crate) async fn complete_interleaved_scheduler_input(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        input: CdpSchedulerInterleavedInput,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        match input {
            CdpSchedulerInterleavedInput::ProtocolWorkCompletion(completion) => {
                self.complete_protocol_work(completion).map_err(|error| {
                    RendererOutputTransportFailure::without_output(DevToolsError::new(
                        moli_protocol::automation::DevToolsErrorKind::Internal,
                        error.to_string(),
                    ))
                })
            }
            CdpSchedulerInterleavedInput::ProtocolStateEventsReady => {
                self.apply_protocol_state_events();
                Ok(ProtocolOutputSequence::default())
            }
            CdpSchedulerInterleavedInput::DocumentActivityCompletion(completion) => {
                let outcome = self
                    .state
                    .with_state(|state| state.complete_document_activity_update(completion))
                    .expect("live protocol actor state");
                self.apply_renderer_owner_turn_outcome(receivers, outcome)
                    .await
            }
            CdpSchedulerInterleavedInput::BackgroundNavigationCompletion(completion) => {
                self.drain_background_navigation_completion_with_progress_barrier(
                    completion, receivers,
                )
                .await
            }
            CdpSchedulerInterleavedInput::BackgroundEvent(event) => {
                Ok(self.route_background_event_around_inflight_navigation(event))
            }
            CdpSchedulerInterleavedInput::RendererPublication(publication) => {
                Ok(self.ingest_renderer_publication_now(publication))
            }
        }
    }

    fn try_start_protocol_work(
        &mut self,
        work: moli_protocol::ProtocolSchedulerWork,
    ) -> Result<(), Box<moli_protocol::ProtocolSchedulerWork>> {
        let tasks = &mut self.protocol_tasks;
        let load = work
            .main_document_load_observation_id()
            .zip(work.main_document_load_output_interest());
        if let Some(pending) = self
            .state
            .with_state(|state| state.try_start_owned_protocol_scheduler_work(work))
            .expect("live protocol actor state")?
        {
            if let Some((observation, interest)) = load {
                self.queues.start_main_document_load(observation, interest);
            }
            tasks.start(pending);
        }
        Ok(())
    }

    /// Complete whole publications with their explicit output dependencies.
    /// Child output waits for delivery of the publication that created its Page.
    /// Independent owner work settles under its own prerequisites.
    pub(crate) fn complete_protocol_work(
        &mut self,
        completion: protocol_task::ProtocolWorkCompletion,
    ) -> Result<ProtocolOutputSequence, command_task::CommandWaitFailure> {
        let completed = self.protocol_tasks.complete(completion)?;
        let Some(completed) = completed else {
            return Ok(ProtocolOutputSequence::empty());
        };
        let source = completed.renderer_output_source();
        let projection = completed.renderer_projection_cursor();
        let load = completed.main_document_load_observation_id();
        let outcome = self
            .state
            .with_state(|state| state.complete_owned_protocol_scheduler_work(completed))
            .expect("live protocol actor state");
        if let Some(observation) = load {
            self.queues.finish_main_document_load(observation);
        }
        let Some(source) = source else {
            return Ok(self.apply_protocol_only_turn_outcome(outcome));
        };
        let (load_predecessors, future_load_predecessor) = self
            .queues
            .renderer_output_order(source)
            .unwrap_or_default();
        let (mut events, after_renderer, boundary, after_response, scheduler) =
            outcome.into_command_turn_parts();
        assert!(
            boundary.is_none(),
            "owned output retains its concrete native fence"
        );
        events.extend(after_renderer);
        events.extend(after_response);
        let output = ProtocolOutputSequence::from_background_events(events);
        let (mut immediate, resident) = if (!load_predecessors.is_empty()
            || future_load_predecessor.is_some())
            && !self.queues.renderer_delivery_is_pending(source)
        {
            output.split_network_observations()
        } else {
            (ProtocolOutputSequence::empty(), output)
        };
        if projection.is_some() {
            assert!(
                self.queues
                    .complete_renderer_output_projection(source, resident),
                "the producing publication retains its scheduler residence"
            );
        } else if let Err(resident) = self
            .queues
            .append_renderer_output_projection(source, resident)
        {
            immediate.append(resident);
        }
        // Load publication closes its own provisional load window when its
        // post-load action is admitted. Apply that before releasing the batch.
        self.apply_scheduler_events_with_load_predecessors(
            scheduler,
            &load_predecessors,
            future_load_predecessor,
        );
        if let Some(output) = self.queues.take_unconstrained_renderer_output(source) {
            immediate.append(output);
        }
        Ok(self
            .route_background_events_around_inflight_navigation(immediate.into_background_events()))
    }

    fn take_protocol_work_tasks(&mut self) -> Vec<command_task::CommandWaitTask> {
        self.protocol_tasks.take_tasks()
    }

    pub(crate) fn apply_protocol_state_events(&mut self) {
        let events = self
            .state
            .with_state(|state| state.take_scheduler_events())
            .expect("live protocol actor state");
        self.apply_scheduler_events(events);
    }

    fn front_protocol_residence_is_post_load_action_for_context(
        &self,
        context: &moli_protocol::automation::AutomationContext,
    ) -> bool {
        matches!(
            self.queues.protocol_residences.front(),
            Some(ProtocolSchedulerResidence::ProtocolWork { work, .. })
                if work.kind() == ProtocolSchedulerWorkKind::MainDocumentLoadOwnerAction
                    && self.state.with_state(|state| state.protocol_work_observes_main_document_load(work, context)).expect("live protocol actor state")
        )
    }

    fn has_main_document_post_load_work_for_devtools_context(
        &self,
        context: &moli_protocol::automation::AutomationContext,
    ) -> bool {
        self.queues.pending_loads.iter().any(|pending| {
            self.state
                .with_state(|state| {
                    state.main_document_load_completion_observes_context(
                        &pending.output_interest,
                        context,
                    )
                })
                .expect("live protocol actor state")
        }) || self.queues.protocol_residences.iter().any(|residence| {
            matches!(
                residence,
                ProtocolSchedulerResidence::ProtocolWork { work, .. }
                    if self.state.with_state(|state| state.protocol_work_observes_main_document_load(work, context)).expect("live protocol actor state")
            )
        })
    }

    pub(crate) fn has_inflight_background_navigation(&self) -> bool {
        self.state
            .with_state(|state| state.has_inflight_background_navigation())
            .expect("live protocol actor state")
    }

    pub(crate) fn command_waits_for_navigation_flush(&self, command: &ParsedCdpCommand) -> bool {
        command.renderer_access() == CdpRendererCommandAccess::MainThread
            && self
                .state
                .with_state(|state| {
                    state.renderer_document_navigation_is_suspended_for_session_owner(
                        command.session_id(),
                    )
                })
                .expect("live protocol actor state")
    }

    pub(crate) fn route_background_event_around_inflight_navigation(
        &mut self,
        event: BackgroundProtocolEvent,
    ) -> ProtocolOutputSequence {
        if !self
            .state
            .with_state(|state| state.background_event_is_current(&event))
            .expect("live protocol actor state")
        {
            return ProtocolOutputSequence::empty();
        }
        let should_wait = event.should_wait_for_background_navigation_completion();
        let navigation_target_id = should_wait
            .then(|| {
                self.state
                    .with_state(|state| state.background_navigation_target_id_for_event(&event))
                    .expect("live protocol actor state")
            })
            .flatten();
        let has_inflight_navigation = should_wait
            && navigation_target_id.as_deref().map_or_else(
                || self.has_inflight_background_navigation(),
                |target_id| {
                    self.state
                        .with_state(|state| {
                            state.has_inflight_background_navigation_for_target(target_id)
                        })
                        .expect("live protocol actor state")
                },
            );
        if moli_trace::cdp_runtime_trace_enabled()
            && let Some((method, resource_type, request_id, url)) = event.trace_network_summary()
        {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "background_network_event_navigation_gate_route",
                method,
                resource_type,
                request_id,
                url,
                has_inflight_navigation,
                should_wait,
                navigation_target_id = ?navigation_target_id,
                source_session_id = ?event.protocol_session_id(),
                global_navigation_fallback = should_wait && navigation_target_id.is_none(),
            );
        }
        if has_inflight_navigation {
            if moli_trace::cdp_runtime_trace_enabled() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "background_event_deferred_for_navigation_completion",
                    pending_background_events = self.pending_navigation_background_events.len() + 1,
                );
            }
            self.pending_navigation_background_events
                .push_back(PendingNavigationBackgroundEvent {
                    target_id: navigation_target_id,
                    event,
                });
            return ProtocolOutputSequence::empty();
        }
        ProtocolOutputSequence::from_background_event(event)
    }

    fn route_background_events_around_inflight_navigation(
        &mut self,
        events: Vec<BackgroundProtocolEvent>,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        for event in events {
            out.append(self.route_background_event_around_inflight_navigation(event));
        }
        out
    }

    pub(crate) fn drain_background_events_around_inflight_navigation(
        &mut self,
        background_event_rx: &mut CdpBackgroundEventReceiver,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        while let Ok(event) = background_event_rx.try_recv() {
            out.append(self.route_background_event_around_inflight_navigation(event));
        }
        out
    }

    fn drain_pending_navigation_background_events(&mut self) -> ProtocolOutputSequence {
        let mut events = Vec::new();
        let mut retained = VecDeque::new();
        while let Some(pending) = self.pending_navigation_background_events.pop_front() {
            // The navigation gate deliberately extends an event's residence
            // beyond its projection turn. Reauthorize its frozen route at
            // the actual release boundary: the in-flight navigation may have
            // replaced the root Document or detached its session meanwhile.
            if !self
                .state
                .with_state(|state| state.background_event_is_current(&pending.event))
                .expect("live protocol actor state")
            {
                continue;
            }
            let remains_gated = pending.target_id.as_deref().map_or_else(
                || self.has_inflight_background_navigation(),
                |target_id| {
                    self.state
                        .with_state(|state| {
                            state.has_inflight_background_navigation_for_target(target_id)
                        })
                        .expect("live protocol actor state")
                },
            );
            if remains_gated {
                retained.push_back(pending);
            } else {
                events.push(pending.event);
            }
        }
        self.pending_navigation_background_events = retained;
        ProtocolOutputSequence::from_background_events(events)
    }

    fn append_navigation_gate_release_before_renderer_boundary(
        &mut self,
        prefix: &mut ProtocolOutputSequence,
    ) {
        prefix.append(self.drain_pending_navigation_background_events());
    }

    fn apply_scheduler_events(&mut self, events: Vec<CdpSchedulerEvent>) {
        self.apply_scheduler_events_with_load_predecessors(events, &[], None);
    }

    fn apply_scheduler_events_with_load_predecessors(
        &mut self,
        events: Vec<CdpSchedulerEvent>,
        load_predecessors: &[DeferredMainDocumentLoadObservationId],
        future_load_predecessor: Option<DeferredMainDocumentLoadPredecessorCandidate>,
    ) {
        for event in events {
            if moli_trace::cdp_runtime_trace_enabled() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "scheduler_event_apply_start",
                    event = ?event,
                    protocol_residence_len = self.queues.protocol_residence_len(),
                );
            }
            match event {
                CdpSchedulerEvent::ProtocolTaskPrepared { pending } => {
                    if let Some(cursor) = pending.renderer_projection_cursor() {
                        self.queues.enqueue_pending_renderer_output_projection(
                            cursor,
                            load_predecessors.to_vec(),
                            future_load_predecessor,
                        );
                    }
                    if let Some(cursor) = pending.renderer_projection_cursor() {
                        self.queues.bind_renderer_delivery_predecessor(
                            cursor,
                            pending.renderer_delivery_predecessor(),
                        );
                    }
                    self.protocol_tasks.start(pending);
                }
                CdpSchedulerEvent::ProtocolWorkReady => {
                    let publications = self
                        .state
                        .with_state(|state| state.take_published_protocol_work())
                        .expect("live protocol actor state");
                    self.apply_protocol_work_publications(publications);
                }
                CdpSchedulerEvent::PageScreencastStarted { registration } => {
                    self.register_page_screencast(registration, TokioInstant::now());
                }
            }
            if moli_trace::cdp_runtime_trace_enabled() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "scheduler_event_apply_done",
                    protocol_residence_len = self.queues.protocol_residence_len(),
                );
            }
        }
    }

    fn apply_protocol_work_publications(&mut self, publications: Vec<ProtocolSchedulerWork>) {
        for work in publications {
            if let Some(output) = work.command_output_dependency() {
                let ready = self.state.scheduler_events_ready();
                output.defer_until_response_settled(move || ready.notify_one());
            }
            // An already-admitted owner continuation declares its own turn.
            // Neither command output handling nor the adapter infers this from
            // the domain's work kind.
            if work.can_start_on_admission() {
                self.queues
                    .admit_protocol_work_publish_sequence(work.publish_sequence());
                self.try_start_protocol_work(work).unwrap_or_else(|work| {
                    panic!("an admission continuation must own its workflow: {work:?}")
                });
                continue;
            }
            if moli_trace::cdp_nav_timing_enabled() {
                tracing::info!(
                    publish_sequence = work.publish_sequence().get(),
                    ?work,
                    stage = "scheduler_protocol_work_published"
                );
            }
            // Renderer-derived dependencies belong to each publication's
            // concrete source, not to whichever wake happens to drain the FIFO.
            self.queues.enqueue_protocol_work(work);
        }
    }

    fn apply_protocol_only_turn_outcome(
        &mut self,
        outcome: moli_protocol::CdpTurnOutcome,
    ) -> ProtocolOutputSequence {
        let (mut output, post_renderer_output, renderer_output_boundary) =
            self.materialize_protocol_only_turn_outcome(outcome);
        assert!(
            renderer_output_boundary.is_none(),
            "non-command turn must consume its renderer insertion boundary at its owner boundary"
        );
        output.append(post_renderer_output);
        output
    }

    async fn apply_automation_command_turn_outcome(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        outcome: moli_protocol::CdpRendererOwnerTurnOutcome,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let (prefix, suffix, boundary, predecessor) =
            self.materialize_renderer_owner_turn_outcome(outcome);
        let mut output = self
            .project_renderer_output_dependencies_before_devtools_result(receivers, predecessor)
            .await?;
        // Fetch can commit a Document owned by a different navigation. Its
        // metadata prefix must remain before that independent renderer boundary.
        output.append(prefix);
        if let Some(boundary) = boundary {
            self.append_navigation_gate_release_before_renderer_boundary(&mut output);
            match self
                .project_renderer_output_predecessor_before_devtools_result(receivers, &boundary)
                .await
            {
                Ok(events) => output.append(events),
                Err(failure) => {
                    let (events, error) = failure.into_parts();
                    output.append(events);
                    return Err(RendererOutputTransportFailure::new(output, error));
                }
            }
            self.append_navigation_gate_release_before_renderer_boundary(&mut output);
        }
        output.append(suffix);
        Ok(output)
    }

    async fn apply_renderer_owner_turn_outcome(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        outcome: moli_protocol::CdpRendererOwnerTurnOutcome,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let (output, post_renderer_output, renderer_output_boundary, renderer_output_predecessor) =
            self.materialize_renderer_owner_turn_outcome(outcome);
        assert!(
            renderer_output_boundary.is_none(),
            "non-navigation owner turn must not carry a renderer insertion boundary"
        );

        let mut causal_output = self
            .project_renderer_output_dependencies_before_devtools_result(
                receivers,
                renderer_output_predecessor,
            )
            .await?;
        causal_output.append(output);
        causal_output.append(post_renderer_output);
        Ok(causal_output)
    }

    async fn project_renderer_output_dependencies_before_devtools_result(
        &mut self,
        receivers: &mut CdpSchedulerEventReceivers,
        dependencies: moli_protocol::RendererOutputDependencies,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let mut output = ProtocolOutputSequence::empty();
        for predecessor in dependencies {
            match self
                .project_renderer_output_predecessor_before_devtools_result(receivers, &predecessor)
                .await
            {
                Ok(events) => output.append(events),
                Err(failure) => {
                    let (events, error) = failure.into_parts();
                    output.append(events);
                    return Err(RendererOutputTransportFailure::new(output, error));
                }
            }
        }
        Ok(output)
    }

    fn materialize_protocol_only_turn_outcome(
        &mut self,
        outcome: moli_protocol::CdpTurnOutcome,
    ) -> (
        ProtocolOutputSequence,
        ProtocolOutputSequence,
        Option<moli_core::RendererOutputFence>,
    ) {
        let (
            events,
            mut post_renderer_output_events,
            renderer_output_boundary,
            mut post_response_events,
            scheduler_events,
        ) = outcome.into_command_turn_parts();
        post_renderer_output_events.append(&mut post_response_events);
        self.apply_scheduler_events(scheduler_events);
        let output = self.route_background_events_around_inflight_navigation(events);
        (
            output,
            self.route_background_events_around_inflight_navigation(post_renderer_output_events),
            renderer_output_boundary,
        )
    }

    fn materialize_renderer_owner_turn_outcome(
        &mut self,
        outcome: moli_protocol::CdpRendererOwnerTurnOutcome,
    ) -> (
        ProtocolOutputSequence,
        ProtocolOutputSequence,
        Option<moli_core::RendererOutputFence>,
        moli_protocol::RendererOutputDependencies,
    ) {
        let (
            events,
            mut post_renderer_output_events,
            renderer_output_boundary,
            mut post_response_events,
            scheduler_events,
            renderer_output_predecessor,
        ) = outcome.into_renderer_owner_turn_parts();
        post_renderer_output_events.append(&mut post_response_events);
        self.apply_scheduler_events(scheduler_events);
        let output = self.route_background_events_around_inflight_navigation(events);
        (
            output,
            self.route_background_events_around_inflight_navigation(post_renderer_output_events),
            renderer_output_boundary,
            renderer_output_predecessor,
        )
    }

    fn ingest_renderer_publication(
        &mut self,
        publication: RendererOutputTransportMessage,
        mut load_predecessors: Vec<DeferredMainDocumentLoadObservationId>,
        mut future_load_predecessor: Option<DeferredMainDocumentLoadPredecessorCandidate>,
    ) -> ProtocolOutputSequence {
        let pending_scheduler_events = self
            .state
            .with_state(|state| state.take_scheduler_events())
            .expect("live protocol actor state");
        self.apply_scheduler_events(pending_scheduler_events);
        let renderer_output_cursor = match &publication {
            RendererOutputTransportMessage::Publication(output) => Some(output.cursor()),
            RendererOutputTransportMessage::StreamControl(_)
            | RendererOutputTransportMessage::PageReservationReleased { .. }
            | RendererOutputTransportMessage::CursorLeaseDeclared { .. }
            | RendererOutputTransportMessage::CursorLeaseReleased { .. } => None,
        };
        for predecessor in self.queued_load_predecessors_for_renderer_output(&publication) {
            if !load_predecessors.contains(&predecessor) {
                load_predecessors.push(predecessor);
            }
        }
        if !load_predecessors.is_empty() {
            // An exact observation supersedes the short command-completion
            // binding window. One residence must never wait on both forms of
            // the same causal boundary.
            future_load_predecessor = None;
        }
        if moli_trace::cdp_runtime_trace_enabled() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "renderer_output_ingress_start",
                residence = ?publication.residence(),
                load_predecessors = load_predecessors.len(),
                protocol_residence_len = self.queues.protocol_residence_len(),
            );
        }
        let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
        let outcome = self
            .state
            .with_state(|state| state.admit_renderer_output(publication))
            .expect("live protocol actor state");
        if let Some(cursor) = renderer_output_cursor
            && self
                .state
                .with_state(|state| state.renderer_output_cursor_is_outstanding(cursor))
                .expect("live protocol actor state")
        {
            self.queues.enqueue_pending_renderer_output_projection(
                cursor,
                load_predecessors.clone(),
                future_load_predecessor,
            );
        }
        let (
            mut events,
            mut post_renderer_output_events,
            renderer_output_boundary,
            mut post_response_events,
            scheduler_events,
        ) = outcome.into_command_turn_parts();
        assert!(
            renderer_output_boundary.is_none(),
            "renderer output ingress cannot recursively insert another renderer cursor"
        );
        events.append(&mut post_renderer_output_events);
        events.append(&mut post_response_events);
        let output = ProtocolOutputSequence::from_background_events(events);
        // The concrete event batch is admitted before work published by the
        // same ingress turn. That preserves the "project frozen output, then
        // run owner continuation" boundary without rescanning its source. A
        // load-ordered event batch and its produced work inherit the exact
        // predecessor; already-observed Network facts are split below because
        // they are prerequisites of browser load visibility, not Page effects
        // produced after that boundary.
        let requires_output_residence =
            !load_predecessors.is_empty() || future_load_predecessor.is_some();
        let (immediate_output, resident_output) = if requires_output_residence {
            // A timer publication can contain both Page-side effects that must
            // remain after the exact load boundary and Network-domain facts
            // that Chromium has already exposed. Keep the load predecessor on
            // the former without delaying the latter behind Page.loadEventFired.
            output.split_network_observations()
        } else {
            (ProtocolOutputSequence::empty(), output)
        };
        if !resident_output.is_empty() && requires_output_residence {
            self.queues.enqueue_renderer_output_publication(
                renderer_output_cursor.expect(
                    "only a concrete renderer publication can produce resident protocol output",
                ),
                resident_output,
                load_predecessors.clone(),
                future_load_predecessor,
            );
            self.apply_scheduler_events_with_load_predecessors(
                scheduler_events,
                &load_predecessors,
                future_load_predecessor,
            );
            let mut immediate_output = immediate_output;
            if let Some(output) = self.queues.take_unconstrained_renderer_output(
                renderer_output_cursor.expect("the concrete publication retains its cursor"),
            ) {
                immediate_output.append(output);
            }
            if let Some(started) = trace_started {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "renderer_output_ingress_deferred",
                    renderer_output_cursor = ?renderer_output_cursor,
                    protocol_residence_len = self.queues.protocol_residence_len(),
                    elapsed_us = %started.elapsed().as_micros(),
                );
            }
            return self.route_background_events_around_inflight_navigation(
                immediate_output.into_background_events(),
            );
        }

        self.apply_scheduler_events_with_load_predecessors(
            scheduler_events,
            &load_predecessors,
            future_load_predecessor,
        );
        let mut output = immediate_output;
        output.append(resident_output);
        let output = self
            .route_background_events_around_inflight_navigation(output.into_background_events());
        if let Some(started) = trace_started {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "renderer_output_ingress_done",
                renderer_output_cursor = ?renderer_output_cursor,
                messages = output.len(),
                protocol_residence_len = self.queues.protocol_residence_len(),
                elapsed_us = %started.elapsed().as_micros(),
            );
        }
        output
    }

    pub(crate) fn ingest_renderer_publication_now(
        &mut self,
        publication: RendererOutputTransportMessage,
    ) -> ProtocolOutputSequence {
        self.ingest_renderer_publication(publication, Vec::new(), None)
    }

    /// Consumes one renderer publication now.
    ///
    /// Only a typed post-load candidate (currently a timer or an exact
    /// after-load lifecycle action output) may briefly wait for the biased
    /// command-completion turn to publish its exact load predecessor. Parser,
    /// module, child-frame, lifecycle-prerequisite and ordinary resource
    /// output is returned from this ingress turn.
    pub(crate) fn ingest_renderer_publication_for_scheduler(
        &mut self,
        publication: RendererOutputTransportMessage,
    ) -> ProtocolOutputSequence {
        let future_load_predecessor =
            DeferredMainDocumentLoadPredecessorCandidate::from_renderer_publication(&publication);
        self.ingest_renderer_publication(publication, Vec::new(), future_load_predecessor)
    }

    pub(crate) fn finish_command_dispatch_output_flush(
        &mut self,
        output_release_permit: Option<CommandOutputReleasePermit>,
    ) -> ProtocolOutputSequence {
        if moli_trace::cdp_runtime_trace_enabled() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "command_output_boundary_finish",
                protocol_residence_len = self.queues.protocol_residence_len(),
            );
        }
        let Some(permit) = output_release_permit else {
            return ProtocolOutputSequence::empty();
        };
        let Some(runtime_barrier) = permit.finish_response() else {
            return ProtocolOutputSequence::empty();
        };
        let completion = self
            .state
            .with_state(|state| state.release_runtime_command_output_barrier_turn(runtime_barrier))
            .expect("live protocol actor state");
        if moli_trace::cdp_runtime_trace_enabled() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "runtime_command_output_barrier_terminal",
                terminal = ?completion.terminal(),
            );
        }
        self.apply_protocol_only_turn_outcome(completion.into_outcome())
    }

    fn next_protocol_scheduler_step(&self) -> ProtocolSchedulerStep {
        let Some(index) = self.next_ungated_protocol_residence_index() else {
            return ProtocolSchedulerStep::Wait;
        };
        let residence = self
            .queues
            .protocol_residences
            .get(index)
            .expect("selected protocol residence must exist");
        self.state
            .with_state(|state| self.queues.residence_scheduler_step(residence, &state))
            .expect("live protocol actor state")
    }

    fn close_protocol_residence_load_binding_window(&mut self) {
        if moli_trace::cdp_runtime_trace_enabled() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "protocol_residence_load_binding_window_closed",
                protocol_residence_len = self.queues.protocol_residence_len(),
            );
        }
        let Some(index) = self.next_ungated_protocol_residence_index() else {
            return;
        };
        self.queues.close_load_binding_window_at(index);
    }

    pub(crate) fn complete_next_protocol_residence(&mut self) -> ProtocolOutputSequence {
        self.queues.close_future_load_predecessor_window();
        let Some(index) = self.next_ungated_protocol_residence_index() else {
            return ProtocolOutputSequence::empty();
        };
        let Some(residence) = self.queues.take_protocol_residence_at(index) else {
            return ProtocolOutputSequence::empty();
        };
        self.complete_protocol_residence(residence)
    }

    pub(crate) fn project_protocol_local_command_outputs_now(
        &mut self,
        session_id: Option<&str>,
    ) -> ProtocolOutputSequence {
        let outcome = self
            .state
            .with_state(|state| state.project_protocol_local_command_outputs_turn(session_id))
            .expect("live protocol actor state");
        self.apply_protocol_only_turn_outcome(outcome)
    }

    fn complete_protocol_residence(
        &mut self,
        residence: ProtocolSchedulerResidence,
    ) -> ProtocolOutputSequence {
        let mut out = ProtocolOutputSequence::empty();
        let runtime_trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
        if runtime_trace_started.is_some() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "protocol_residence_completion_start",
                residence = ?residence,
                protocol_residence_len = self.queues.protocol_residence_len(),
            );
        }
        let probe_started = moli_trace::command_probe_enabled().then(Instant::now);
        if probe_started.is_some() {
            tracing::info!(?residence, "CMD_PROBE_PROTOCOL_RESIDENCE_START");
        }
        if moli_trace::cdp_nav_timing_enabled() {
            tracing::info!(?residence, stage = "scheduler_protocol_residence_start");
        }
        match residence {
            ProtocolSchedulerResidence::RendererOutputPublication(work) => {
                assert!(
                    work.load_predecessors.is_empty(),
                    "scheduler selected renderer output before its exact load predecessor"
                );
                if moli_trace::cdp_runtime_trace_enabled() {
                    tracing::info!(
                        target: "moli_cdp_runtime",
                        stage = "renderer_output_publication_release",
                        renderer_output_cursor = ?work.renderer_output_cursor,
                    );
                }
                out.append(self.route_background_events_around_inflight_navigation(
                    work.output.into_background_events(),
                ));
                self.queues
                    .finish_renderer_output_delivery(work.renderer_output_cursor);
            }
            ProtocolSchedulerResidence::ProtocolWork {
                work,
                load_predecessors,
                ..
            } => {
                assert!(
                    load_predecessors.is_empty(),
                    "scheduler selected protocol work before its exact load predecessor"
                );
                let work = match self.try_start_protocol_work(work) {
                    Ok(()) => return out,
                    Err(work) => *work,
                };
                let load_observation_id = work.main_document_load_observation_id();
                let outcome = match self
                    .state
                    .with_state(|state| state.try_complete_protocol_scheduler_work_turn(work))
                    .expect("live protocol actor state")
                {
                    Ok(outcome) => outcome,
                    Err(work) => panic!(
                        "owner work requires the installed protocol task supervisor: {work:?}"
                    ),
                };
                out.append(self.apply_protocol_only_turn_outcome(outcome));
                if let Some(observation_id) = load_observation_id {
                    self.queues.satisfy_load_predecessor(observation_id);
                }
            }
        }
        if let Some(started) = probe_started {
            tracing::info!(
                elapsed_us = %started.elapsed().as_micros(),
                "CMD_PROBE_PROTOCOL_RESIDENCE_DONE"
            );
        }
        if let Some(started) = runtime_trace_started {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "protocol_residence_completion_done",
                messages = out.len(),
                protocol_residence_len = self.queues.protocol_residence_len(),
                elapsed_us = %started.elapsed().as_micros(),
            );
        }
        out
    }

    /// Returns every exact load observation that must precede output projected
    /// from this renderer publication.
    ///
    /// The publication itself is consumed immediately. The returned identities
    /// are stored on the concrete event batch, so a later scheduler turn never
    /// needs the wake source to rediscover either payload or ordering.
    fn queued_load_predecessors_for_renderer_output(
        &self,
        output: &RendererOutputTransportMessage,
    ) -> Vec<DeferredMainDocumentLoadObservationId> {
        let mut observations: Vec<_> = self
            .queues
            .protocol_residences
            .iter()
            .filter_map(|residence| match residence {
                ProtocolSchedulerResidence::ProtocolWork { work, .. }
                    if work.route_renderer_output_while_main_document_load_waits(output)
                        == Some(DeferredMainDocumentLoadCompletionOutputAction::Queue) =>
                {
                    work.main_document_load_observation_id()
                }
                _ => None,
            })
            .collect();
        observations.extend(self.queues.pending_loads.iter().filter_map(|pending| {
            (pending.output_interest.route_output_while_waiting(output)
                == DeferredMainDocumentLoadCompletionOutputAction::Queue)
                .then_some(pending.observation_id)
        }));
        observations
    }

    pub(crate) fn drain_background_navigation_completion(
        &mut self,
        completion: BackgroundNavigationCompletion,
    ) -> (
        ProtocolOutputSequence,
        ProtocolOutputSequence,
        Option<moli_core::RendererOutputFence>,
        moli_protocol::RendererOutputDependencies,
    ) {
        let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
        let outcome = self
            .state
            .with_state(|state| state.admit_background_navigation_completion(completion))
            .expect("live protocol actor state");
        let (out, post_renderer_output, renderer_output_boundary, renderer_output_predecessor) =
            self.materialize_renderer_owner_turn_outcome(outcome);
        if let Some(started) = trace_started {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "background_navigation_completion_done",
                messages = out.len(),
                elapsed_us = %started.elapsed().as_micros(),
            );
        }
        (
            out,
            post_renderer_output,
            renderer_output_boundary,
            renderer_output_predecessor,
        )
    }

    fn materialize_background_navigation_completion_with_progress_barrier(
        &mut self,
        completion: BackgroundNavigationCompletion,
        background_event_rx: &mut CdpBackgroundEventReceiver,
    ) -> (
        ProtocolOutputSequence,
        ProtocolOutputSequence,
        Option<moli_core::RendererOutputFence>,
    ) {
        // Navigation start, response-head progress and the early
        // `Page.navigate` response were produced before the renderer Page
        // commit. Keep them in a distinct prefix. The completion's renderer
        // cursor orders only the new Page's concrete output before the commit
        // tail; it must never pull that output in front of the earlier prefix.
        let mut prefix =
            self.drain_background_events_around_inflight_navigation(background_event_rx);
        let (completion_prefix, mut suffix, renderer_output_boundary, renderer_output_predecessor) =
            self.drain_background_navigation_completion(completion);
        assert!(
            renderer_output_predecessor.is_empty(),
            "navigation completion must use its exact insertion boundary, not a command predecessor"
        );
        prefix.append(completion_prefix);
        // The completion can still carry a renderer insertion boundary. While
        // that boundary is projected, later publications may contain the
        // response or terminal for a request whose start is parked behind the
        // navigation gate. Release the parked FIFO into the pre-boundary
        // prefix so those later publications cannot overtake it.
        self.append_navigation_gate_release_before_renderer_boundary(&mut prefix);
        suffix.append(self.drain_background_events_around_inflight_navigation(background_event_rx));
        (prefix, suffix, renderer_output_boundary)
    }

    /// Completes one navigation owner turn together with the exact concrete
    /// renderer publication produced by that commit.
    ///
    /// Navigation completion and renderer output travel over independent
    /// channels. The completion therefore carries a cursor instead of relying
    /// on channel arrival order. Transport records up to that cursor are fully
    /// projected here; their frozen output and owner actions precede the
    /// completion output.
    pub(crate) async fn drain_background_navigation_completion_with_progress_barrier(
        &mut self,
        completion: BackgroundNavigationCompletion,
        receivers: &mut CdpSchedulerEventReceivers,
    ) -> Result<ProtocolOutputSequence, RendererOutputTransportFailure> {
        let (mut output, completion_output, renderer_output_boundary) = self
            .materialize_background_navigation_completion_with_progress_barrier(
                completion,
                &mut receivers.background_event_rx,
            );
        let Some(predecessor) = renderer_output_boundary else {
            output.append(completion_output);
            return Ok(output);
        };

        while !self
            .state
            .with_state(|state| state.renderer_output_cursor_is_projected(predecessor.cursor()))
            .expect("live protocol actor state")
        {
            match self
                .advance_renderer_projection(receivers, "navigation completion")
                .await
            {
                Ok(progress) => output.append(progress),
                Err(failure) => {
                    let (prefix, error) = failure.into_parts();
                    output.append(prefix);
                    return Err(RendererOutputTransportFailure::new(output, error));
                }
            }
        }
        output.append(
            self.complete_renderer_output_predecessor_before_runtime_response(&predecessor),
        );
        self.append_navigation_gate_release_before_renderer_boundary(&mut output);
        output.append(completion_output);
        Ok(output)
    }
}

fn renderer_output_transport_terminal_error(
    receiver: &moli_core::RendererOutputTransportReceiver,
    boundary: &str,
) -> DevToolsError {
    let diagnostics = receiver.diagnostics();
    let reason = if diagnostics.terminal {
        "exceeded its bounded admission budget"
    } else {
        "closed"
    };
    DevToolsError::new(
        moli_protocol::automation::DevToolsErrorKind::Internal,
        format!("Renderer output transport {reason} before {boundary}"),
    )
}

fn devtools_command_bypasses_document_admission(command: &AutomationCommand) -> bool {
    devtools_navigation_wait(command).is_some()
        || devtools_command_is_javascript_dialog_operation(command)
        || matches!(
            command,
            AutomationCommand::CloseTarget(_)
                | AutomationCommand::RemoveBrowserContext(_)
                | AutomationCommand::StopLoading(_)
                | AutomationCommand::ContinueInterceptedRequest(_)
                | AutomationCommand::ContinueInterceptedResponse(_)
                | AutomationCommand::ContinueWithAuth(_)
                | AutomationCommand::FailInterceptedRequest(_)
                | AutomationCommand::FulfillInterceptedRequest(_)
        )
}

fn devtools_command_is_javascript_dialog_operation(command: &AutomationCommand) -> bool {
    matches!(
        command,
        AutomationCommand::GetJavaScriptDialog(_)
            | AutomationCommand::SetJavaScriptDialogPromptText(_)
            | AutomationCommand::HandleJavaScriptDialog(_)
    )
}

pub(crate) fn devtools_navigation_wait(
    command: &AutomationCommand,
) -> Option<DevToolsNavigationWait> {
    match command {
        AutomationCommand::Navigate(command) => Some(command.wait),
        AutomationCommand::Reload(command) => Some(command.wait),
        AutomationCommand::TraverseHistory(command) => Some(command.wait),
        _ => None,
    }
}

fn devtools_navigation_lifecycle_milestone(
    wait: Option<DevToolsNavigationWait>,
) -> Option<RendererDocumentLifecycleMilestone> {
    match wait {
        Some(DevToolsNavigationWait::DomContentLoaded) => {
            Some(RendererDocumentLifecycleMilestone::DomContentLoaded)
        }
        Some(DevToolsNavigationWait::Load) => Some(RendererDocumentLifecycleMilestone::Load),
        _ => None,
    }
}

fn devtools_navigation_result_loader_id(
    result: &Result<AutomationResult, DevToolsError>,
) -> Option<String> {
    let Ok(AutomationResult::Navigate(result)) = result else {
        return None;
    };
    result
        .loader_id
        .as_ref()
        .map(|loader_id| loader_id.as_str().to_owned())
        .or_else(|| {
            result
                .navigation_id
                .as_ref()
                .and_then(|navigation_id| navigation_id.as_str().strip_prefix("navigation-"))
                .map(str::to_owned)
        })
}

fn devtools_document_lifecycle_wait_error(
    state: moli_protocol::DevToolsDocumentLifecycleWaitState,
    milestone: RendererDocumentLifecycleMilestone,
) -> Option<DevToolsError> {
    use moli_protocol::DevToolsDocumentLifecycleWaitState;
    use moli_protocol::automation::DevToolsErrorKind;

    let milestone_name = match milestone {
        RendererDocumentLifecycleMilestone::DomContentLoaded => "DOMContentLoaded",
        RendererDocumentLifecycleMilestone::Load => "load",
    };
    match state {
        DevToolsDocumentLifecycleWaitState::Reached => None,
        DevToolsDocumentLifecycleWaitState::Interrupted => Some(DevToolsError::new(
            DevToolsErrorKind::Internal,
            format!("Navigation interrupted before {milestone_name}"),
        )),
        DevToolsDocumentLifecycleWaitState::Superseded => Some(DevToolsError::new(
            DevToolsErrorKind::NavigationChangingDocument,
            format!("Navigation was superseded before {milestone_name}"),
        )),
        DevToolsDocumentLifecycleWaitState::Unavailable => Some(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            format!("Target closed before navigation {milestone_name}"),
        )),
        DevToolsDocumentLifecycleWaitState::Pending => Some(DevToolsError::new(
            DevToolsErrorKind::Internal,
            format!("Navigation {milestone_name} wait was cancelled"),
        )),
    }
}

#[cfg(test)]
mod tests;

#[derive(Debug, thiserror::Error)]
#[error("Automation command requires an owned wait")]
struct AutomationCommandRequiresOwnedWait;
