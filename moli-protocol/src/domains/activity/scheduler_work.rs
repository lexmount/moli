use std::fmt;

use crate::conn::BackgroundProtocolEvent;
use moli_core::{RendererOutputCursor, RendererOutputFence};

use crate::conn::{
    BidiChannelOwnerAction, CdpConnection, PopupTargetNavigationOwnerAction,
    TopLevelNavigationOwnerAction,
};

#[cfg(feature = "test-support")]
use super::output_work::ProtocolOutputWork;

/// Monotonic sequence assigned when protocol-owned scheduler work becomes
/// durable.
///
/// This sequence orders work published by one `CdpConnection`; it is not an
/// HTML task sequence and is not comparable with a renderer stream-local
/// `RendererOutputCursor`. Cross-owner ordering must therefore use an explicit
/// predecessor rather than comparing unrelated counters.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ProtocolWorkPublishSequence(u64);

impl ProtocolWorkPublishSequence {
    pub(crate) fn new(value: u64) -> Self {
        assert_ne!(value, 0, "protocol work publish sequence starts at one");
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

/// The semantic responsibility carried by one durable protocol work item.
///
/// This classification deliberately preserves the P6-R1 split. An
/// observation only projects an already-settled fact. An owner action must
/// remain resident and complete even when no frontend is listening.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolSchedulerWorkKind {
    ProtocolObservation,
    BidiChannelOwnerAction,
    TopLevelNavigationOwnerAction,
    NavigationRequestContinuationOwnerAction,
    PopupTargetNavigationOwnerAction,
    PageTargetTerminationOwnerAction,
    WorkerRetirementOwnerAction,
    NavigationProtocolCompletionOwnerAction,
}

/// Relationship to an outstanding load on this work's exact target. This
/// controls selection only: owner identity and terminal response correlation
/// remain with their existing owners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolNavigationDependency {
    AfterLoad,
    Independent,
    ReplacesPendingLoad,
}

/// Durable protocol-owned work with concrete payload, exact route and one
/// connection-local publication sequence.
///
/// This move-only value never asks a later turn to scan a source. The private
/// payload is either a ready protocol observation or an exact browser-owner
/// continuation. The common wrapper exists only to give both classes one
/// scheduler residence and one ordering contract; it does not make an owner
/// action listener-dependent.
pub struct ProtocolSchedulerWork {
    publish_sequence: ProtocolWorkPublishSequence,
    renderer_output_source: Option<Box<RendererOutputCursor>>,
    delivery_predecessor: Option<RendererOutputCursor>,
    cleanup_delivery_predecessor: Option<ProtocolWorkPublishSequence>,
    execution: ProtocolWorkExecution,
    payload: ProtocolSchedulerWorkPayload,
}

/// Execution dependencies belong to the concrete producer, separately from
/// publication order and client-visible protocol output ordering.
#[derive(Debug)]
enum ProtocolWorkExecution {
    ClientTurn,
    /// An already-admitted owner turn whose continuation can unblock a
    /// renderer fence. It must not wait for another adapter turn.
    OwnerContinuation,
    /// A lifecycle action which would retire a resource still needed to
    /// deliver this exact command's output. Observe its existing permit.
    AfterCommandOutput(Box<crate::CommandResponseFlushContext>),
}

/// Frozen protocol output with exact whole-batch projection dependencies.
#[derive(Debug)]
pub struct RendererFencedProtocolOutput {
    pub events: Vec<BackgroundProtocolEvent>,
    pub predecessors: Vec<RendererOutputFence>,
    target_id: Option<String>,
    before_target_retirement: bool,
    projected: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RendererFencedProtocolOutput {
    pub(crate) fn finish(self) -> Vec<BackgroundProtocolEvent> {
        if let Some(projected) = self.projected {
            let _ = projected.send(());
        }
        self.events
    }
}

enum ProtocolSchedulerWorkPayload {
    RendererFencedOutput(RendererFencedProtocolOutput),
    #[cfg(feature = "test-support")]
    ProtocolObservation(ProtocolOutputWork),
    BidiChannelOwnerAction(BidiChannelOwnerAction),
    TopLevelNavigationOwnerAction(TopLevelNavigationOwnerAction),
    NavigationRequestContinuation(
        Box<crate::domains::page::PreparedRendererNavigation>,
        String,
    ),
    PopupTargetNavigationOwnerAction(PopupTargetNavigationOwnerAction),
    PageTargetTerminationOwnerAction(crate::domains::page::PageTargetTerminationOwnerAction),
    WorkerRetirementOwnerAction(Box<crate::domains::target::WorkerRetirementOwnerAction>),
    NavigationProtocolCompletion(crate::conn::PendingBackgroundNavigationProtocol),
}

impl fmt::Debug for ProtocolSchedulerWork {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("ProtocolSchedulerWork");
        debug
            .field("publish_sequence", &self.publish_sequence)
            .field("kind", &self.kind())
            .field("execution", &self.execution);
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => {
                debug.field("output", output);
            }
            ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(_) => {}
            ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(work) => {
                debug.field("target_id", &work.target_id());
            }

            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(output) => {
                debug.field("payload", output);
            }
            ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(action) => {
                debug
                    .field("action", &action.kind())
                    .field("session_id", &action.owner().session_id());
            }
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(action) => {
                debug
                    .field("session_id", &action.session_id())
                    .field("source_document", &action.source_document())
                    .field("url", &action.url());
            }
            ProtocolSchedulerWorkPayload::NavigationRequestContinuation(_, target_id) => {
                debug.field("target_id", target_id);
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action) => {
                debug
                    .field("browser_context_id", &action.browser_context_id())
                    .field("target_id", &action.target_id())
                    .field("url", &action.url())
                    .field("navigation_kind", &action.kind());
            }
            ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(action) => {
                debug
                    .field("session_id", &action.owner_scope().session_id())
                    .field("target_id", &action.target_id());
            }
        }
        debug.finish()
    }
}

impl ProtocolSchedulerWork {
    pub fn can_start_on_admission(&self) -> bool {
        matches!(self.execution, ProtocolWorkExecution::OwnerContinuation)
    }

    pub fn command_output_dependency(&self) -> Option<&crate::CommandResponseFlushContext> {
        match &self.execution {
            ProtocolWorkExecution::AfterCommandOutput(context) => Some(context),
            ProtocolWorkExecution::ClientTurn | ProtocolWorkExecution::OwnerContinuation => None,
        }
    }

    pub fn is_waiting_for_command_output(&self) -> bool {
        self.command_output_dependency()
            .is_some_and(|context| context.state() == crate::CommandResponseFlushState::Pending)
    }

    pub(crate) fn after_command_output(
        mut self,
        context: crate::CommandResponseFlushContext,
    ) -> Self {
        if context.is_active() {
            self.execution = ProtocolWorkExecution::AfterCommandOutput(Box::new(context));
        }
        self
    }

    pub(crate) fn renderer_fenced_output(
        publish_sequence: ProtocolWorkPublishSequence,
        events: Vec<BackgroundProtocolEvent>,
        predecessors: Vec<RendererOutputFence>,
        target_id: Option<String>,
    ) -> Self {
        Self::frozen_output(
            publish_sequence,
            RendererFencedProtocolOutput {
                events,
                predecessors,
                target_id,
                before_target_retirement: false,
                projected: None,
            },
        )
    }

    pub(crate) fn retirement_cleanup_output(
        publish_sequence: ProtocolWorkPublishSequence,
        events: Vec<BackgroundProtocolEvent>,
        predecessors: Vec<RendererOutputFence>,
    ) -> Self {
        Self::frozen_output(
            publish_sequence,
            RendererFencedProtocolOutput {
                events,
                predecessors,
                target_id: None,
                before_target_retirement: true,
                projected: None,
            },
        )
    }

    fn frozen_output(
        publish_sequence: ProtocolWorkPublishSequence,
        output: RendererFencedProtocolOutput,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::RendererFencedOutput(output),
        }
    }

    /// A local continuation waits on the same exact projection fence as wire
    /// output. It produces no wire event and does not acquire a target load
    /// lane that the continuation itself must release.
    pub(crate) fn renderer_projection_receipt(
        publish_sequence: ProtocolWorkPublishSequence,
        predecessor: RendererOutputFence,
        target_id: Option<String>,
        projected: tokio::sync::oneshot::Sender<()>,
    ) -> Self {
        Self::frozen_output(
            publish_sequence,
            RendererFencedProtocolOutput {
                events: Vec::new(),
                predecessors: vec![predecessor],
                target_id,
                before_target_retirement: false,
                projected: Some(projected),
            },
        )
    }

    pub fn retirement_cleanup_renderer_delivery_predecessors(&self) -> &[RendererOutputFence] {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output)
                if output.before_target_retirement =>
            {
                &output.predecessors
            }
            _ => &[],
        }
    }

    /// Local continuations also follow owner actions emitted by this concrete
    /// source. The adapter uses its existing source metadata to admit those
    /// actions before releasing the continuation; no renderer rescan is needed.
    pub fn renderer_output_continuation_predecessor(&self) -> Option<RendererOutputCursor> {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output)
                if output.projected.is_some() =>
            {
                output.predecessors.first().map(RendererOutputFence::cursor)
            }
            _ => None,
        }
    }

    /// A materialized observation retains its original concrete renderer
    /// predecessor. It becomes deliverable after projection, without another
    /// Native wait or a second task registry.
    pub fn renderer_output_predecessor_is_projected(&self, conn: &CdpConnection) -> bool {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => output
                .predecessors
                .iter()
                .all(|fence| conn.renderer_output_cursor_is_projected(fence.cursor())),
            _ => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn renderer_output_predecessors(&self) -> &[RendererOutputFence] {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => &output.predecessors,
            _ => &[],
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn protocol_observation(
        publish_sequence: ProtocolWorkPublishSequence,
        output: ProtocolOutputWork,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::ProtocolObservation(output),
        }
    }

    pub(crate) fn bidi_channel_owner_action(
        publish_sequence: ProtocolWorkPublishSequence,
        action: BidiChannelOwnerAction,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(action),
        }
    }

    pub(crate) fn top_level_navigation_owner_action(
        publish_sequence: ProtocolWorkPublishSequence,
        action: TopLevelNavigationOwnerAction,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(action),
        }
    }

    pub(crate) fn navigation_request_continuation(
        publish_sequence: ProtocolWorkPublishSequence,
        navigation: crate::domains::page::PreparedRendererNavigation,
        target_id: String,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::NavigationRequestContinuation(
                Box::new(navigation),
                target_id,
            ),
        }
    }

    pub(crate) fn popup_target_navigation_owner_action(
        publish_sequence: ProtocolWorkPublishSequence,
        action: PopupTargetNavigationOwnerAction,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action),
        }
    }

    pub(crate) fn page_target_termination_owner_action(
        publish_sequence: ProtocolWorkPublishSequence,
        action: crate::domains::page::PageTargetTerminationOwnerAction,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(action),
        }
    }

    pub(crate) fn worker_retirement_owner_action(
        publish_sequence: ProtocolWorkPublishSequence,
        action: crate::domains::target::WorkerRetirementOwnerAction,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::ClientTurn,
            payload: ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(Box::new(action)),
        }
    }

    pub(crate) fn after_cleanup_delivery(
        mut self,
        predecessor: Option<ProtocolWorkPublishSequence>,
    ) -> Self {
        assert!(predecessor.is_none_or(|output| output.get() < self.publish_sequence.get()));
        self.cleanup_delivery_predecessor = predecessor;
        self
    }

    pub fn cleanup_delivery_predecessor(&self) -> Option<ProtocolWorkPublishSequence> {
        self.cleanup_delivery_predecessor
    }

    pub(crate) fn navigation_protocol_completion(
        publish_sequence: ProtocolWorkPublishSequence,
        pending: crate::conn::PendingBackgroundNavigationProtocol,
    ) -> Self {
        Self {
            publish_sequence,
            renderer_output_source: None,
            delivery_predecessor: None,
            cleanup_delivery_predecessor: None,
            execution: ProtocolWorkExecution::OwnerContinuation,
            payload: ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(pending),
        }
    }

    pub(crate) fn bind_renderer_delivery_predecessor(&mut self, cursor: RendererOutputCursor) {
        if self.delivery_predecessor.is_none() {
            self.delivery_predecessor = Some(cursor);
        }
    }

    pub fn renderer_delivery_predecessor(&self) -> Option<RendererOutputCursor> {
        self.delivery_predecessor
    }

    pub(crate) fn bind_renderer_output_source(&mut self, source: RendererOutputCursor) {
        if self.renderer_output_source.is_none() {
            self.renderer_output_source = Some(Box::new(source));
        }
    }

    pub fn renderer_output_source(&self) -> Option<RendererOutputCursor> {
        self.renderer_output_source.as_deref().copied()
    }

    pub fn publish_sequence(&self) -> ProtocolWorkPublishSequence {
        self.publish_sequence
    }

    pub fn kind(&self) -> ProtocolSchedulerWorkKind {
        match &self.payload {
            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(_) => {
                ProtocolSchedulerWorkKind::ProtocolObservation
            }
            ProtocolSchedulerWorkPayload::RendererFencedOutput(_) => {
                ProtocolSchedulerWorkKind::ProtocolObservation
            }
            ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(_) => {
                ProtocolSchedulerWorkKind::BidiChannelOwnerAction
            }
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(_) => {
                ProtocolSchedulerWorkKind::TopLevelNavigationOwnerAction
            }
            ProtocolSchedulerWorkPayload::NavigationRequestContinuation(..) => {
                ProtocolSchedulerWorkKind::NavigationRequestContinuationOwnerAction
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(_) => {
                ProtocolSchedulerWorkKind::PopupTargetNavigationOwnerAction
            }
            ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(_) => {
                ProtocolSchedulerWorkKind::PageTargetTerminationOwnerAction
            }
            ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(_) => {
                ProtocolSchedulerWorkKind::WorkerRetirementOwnerAction
            }
            ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(_) => {
                ProtocolSchedulerWorkKind::NavigationProtocolCompletionOwnerAction
            }
        }
    }

    /// Reports owner work that must complete inside the producing command's
    /// turn.
    ///
    /// Popup navigation produced by the opener is safe to start while
    /// completing that command because it targets a different renderer. The
    /// initial navigation released by `Runtime.runIfWaitingForDebugger` is an
    /// exception: it replaces the command's own initial empty Document, so it
    /// crosses the ordinary client-turn predecessor just like activation.
    pub fn is_command_followup(&self) -> bool {
        match &self.payload {
            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(_) => false,
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => {
                output.projected.is_some()
            }
            ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(_)
            | ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(_)
            | ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(_) => true,
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action) => {
                action.is_command_followup()
            }
            ProtocolSchedulerWorkPayload::NavigationRequestContinuation(..)
            | ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(_)
            | ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(_) => false,
        }
    }

    pub fn navigation_gate_target_id(&self) -> Option<&str> {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => {
                output.target_id.as_deref()
            }
            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(output) => {
                output.navigation_gate_target_id()
            }
            ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(work) => {
                Some(work.target_id())
            }
            ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(action) => {
                action.owner().target_id()
            }
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(action) => {
                action.target_id()
            }
            ProtocolSchedulerWorkPayload::NavigationRequestContinuation(_, target_id) => {
                Some(target_id)
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action) => {
                Some(action.target_id())
            }
            ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(action) => {
                Some(action.target_id())
            }
            ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(_) => None,
        }
    }

    /// Spell out each payload's navigation dependency. Navigation and
    /// retirement must reach the owner that cancels an old request. Other
    /// work retains its explicit Page, output and command prerequisites.
    pub fn navigation_dependency(&self) -> ProtocolNavigationDependency {
        match &self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output)
                if output.projected.is_some() =>
            {
                // A before-load continuation decides whether that pending load
                // may begin. Waiting for the load here would create a cycle.
                ProtocolNavigationDependency::ReplacesPendingLoad
            }
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(_)
            | ProtocolSchedulerWorkPayload::NavigationRequestContinuation(..)
            | ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(_)
            | ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(_) => {
                // A settled native commit must get past the old document's
                // load residence: its final publication releases that very
                // lifecycle observation. Independent activation preserves a
                // same-target lane and therefore cannot express this dependency.
                ProtocolNavigationDependency::ReplacesPendingLoad
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action)
                if action.replaces_pending_load() =>
            {
                ProtocolNavigationDependency::ReplacesPendingLoad
            }
            ProtocolSchedulerWorkPayload::RendererFencedOutput(_)
            | ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(_)
            | ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(_) => {
                ProtocolNavigationDependency::Independent
            }
            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(_) => {
                ProtocolNavigationDependency::AfterLoad
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(_) => {
                ProtocolNavigationDependency::AfterLoad
            }
        }
    }

    pub fn is_top_level_navigation_owner_action(&self) -> bool {
        matches!(
            &self.payload,
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(_)
        )
    }

    /// Reports work that requires the scheduler-owned background navigation
    /// channels rather than the command fixture's inline fallback.
    ///
    /// Popup target creation is projected before the causing Runtime response,
    /// while its URL load is deliberately independent. A protocol-only test
    /// harness without those channels must retain this action instead of
    /// accidentally turning it into a blocking navigation wait.
    #[cfg(test)]
    pub(crate) fn requires_background_navigation_scheduler(&self) -> bool {
        matches!(
            &self.payload,
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(_)
                | ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(_)
        )
    }

    #[cfg(test)]
    pub(crate) fn bidi_channel_owner_action_kind(
        &self,
    ) -> Option<crate::conn::BidiChannelOwnerActionKind> {
        let ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(action) = &self.payload else {
            return None;
        };
        Some(action.kind())
    }

    /// Test fixtures can enqueue a standalone stopped-loading observation.
    /// Live navigation publishes stopped-loading alongside Load.
    pub fn is_root_frame_stopped_loading(&self) -> bool {
        #[cfg(feature = "test-support")]
        {
            matches!(
                &self.payload,
                ProtocolSchedulerWorkPayload::ProtocolObservation(_)
            )
        }
        #[cfg(not(feature = "test-support"))]
        {
            false
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn root_frame_stopped_loading_for_test_support(
        publish_sequence: u64,
        session_ids: Vec<Option<String>>,
        frame_id: String,
        loader_id: String,
    ) -> Self {
        Self::protocol_observation(
            ProtocolWorkPublishSequence::new(publish_sequence),
            ProtocolOutputWork::root_frame_stopped_loading_for_test_support(
                session_ids,
                frame_id,
                loader_id,
            ),
        )
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn root_frame_stopped_loading_for_target_test_support(
        publish_sequence: u64,
        session_ids: Vec<Option<String>>,
        browser_context_id: String,
        target_id: String,
        frame_id: String,
        loader_id: String,
    ) -> Self {
        Self::protocol_observation(
            ProtocolWorkPublishSequence::new(publish_sequence),
            ProtocolOutputWork::root_frame_stopped_loading_for_target_test_support(
                session_ids,
                browser_context_id,
                target_id,
                frame_id,
                loader_id,
            ),
        )
    }
}

pub(crate) enum ReadyProtocolSchedulerWork {
    RendererFencedOutput(RendererFencedProtocolOutput),
    #[cfg(feature = "test-support")]
    ProtocolObservation(ProtocolOutputWork),
    BidiChannelOwnerAction(BidiChannelOwnerAction),
    TopLevelNavigationOwnerAction(TopLevelNavigationOwnerAction),
    NavigationRequestContinuation(
        Box<crate::domains::page::PreparedRendererNavigation>,
        String,
    ),
    PopupTargetNavigationOwnerAction(PopupTargetNavigationOwnerAction),
    PageTargetTerminationOwnerAction(crate::domains::page::PageTargetTerminationOwnerAction),
    WorkerRetirementOwnerAction(Box<crate::domains::target::WorkerRetirementOwnerAction>),
    NavigationProtocolCompletion(crate::conn::PendingBackgroundNavigationProtocol),
}

impl ProtocolSchedulerWork {
    pub(crate) fn into_ready(self) -> ReadyProtocolSchedulerWork {
        match self.payload {
            ProtocolSchedulerWorkPayload::RendererFencedOutput(output) => {
                ReadyProtocolSchedulerWork::RendererFencedOutput(output)
            }
            ProtocolSchedulerWorkPayload::NavigationProtocolCompletion(work) => {
                ReadyProtocolSchedulerWork::NavigationProtocolCompletion(work)
            }
            #[cfg(feature = "test-support")]
            ProtocolSchedulerWorkPayload::ProtocolObservation(output) => {
                ReadyProtocolSchedulerWork::ProtocolObservation(output)
            }
            ProtocolSchedulerWorkPayload::BidiChannelOwnerAction(action) => {
                ReadyProtocolSchedulerWork::BidiChannelOwnerAction(action)
            }
            ProtocolSchedulerWorkPayload::TopLevelNavigationOwnerAction(action) => {
                ReadyProtocolSchedulerWork::TopLevelNavigationOwnerAction(action)
            }
            ProtocolSchedulerWorkPayload::NavigationRequestContinuation(navigation, target_id) => {
                ReadyProtocolSchedulerWork::NavigationRequestContinuation(navigation, target_id)
            }
            ProtocolSchedulerWorkPayload::PopupTargetNavigationOwnerAction(action) => {
                ReadyProtocolSchedulerWork::PopupTargetNavigationOwnerAction(action)
            }
            ProtocolSchedulerWorkPayload::PageTargetTerminationOwnerAction(action) => {
                ReadyProtocolSchedulerWork::PageTargetTerminationOwnerAction(action)
            }
            ProtocolSchedulerWorkPayload::WorkerRetirementOwnerAction(action) => {
                ReadyProtocolSchedulerWork::WorkerRetirementOwnerAction(action)
            }
        }
    }
}
