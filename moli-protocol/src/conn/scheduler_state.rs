use std::collections::VecDeque;

use super::{BackgroundProtocolEvent, NavigationBackgroundEvent, RendererOutputDependencies};
#[cfg(test)]
use crate::domains::command_output::protocol_message_background_event;
use serde_json::{Value, json};

const RECENT_ACTIVITY_TRACE_LIMIT: usize = 128;

#[derive(Debug)]
pub enum CdpSchedulerEvent {
    RendererOutputProjected {
        cursor: moli_core::RendererOutputCursor,
        delivery_predecessor: Option<moli_core::RendererOutputCursor>,
        predecessors: Vec<moli_core::RendererOutputFence>,
        output: Vec<BackgroundProtocolEvent>,
    },
    ProtocolTaskPrepared {
        pending: super::PendingProtocolSchedulerWork,
    },
    /// A coalesced wake only. The connection retains every concrete work item
    /// until its scheduler drains the publication FIFO, including when this
    /// wake is carried by a command which has not completed yet.
    ProtocolWorkReady,
    PageScreencastStarted {
        registration: crate::domains::page::PageScreencastRegistration,
    },
}

#[derive(Debug)]
pub struct CdpTurnOutcome {
    protocol_events: Vec<BackgroundProtocolEvent>,
    post_renderer_output_events: Vec<BackgroundProtocolEvent>,
    renderer_output_boundary: Option<moli_core::RendererOutputFence>,
    post_response_events: Vec<BackgroundProtocolEvent>,
    scheduler_events: Vec<CdpSchedulerEvent>,
}

/// One turn whose exact renderer dependencies must be projected before its
/// protocol result becomes observable. Ordinary owner turns use one stream;
/// Browser/Target commands explicitly compose several owners.
///
/// This wrapper is intentionally a different type from [`CdpTurnOutcome`]. A
/// scheduler hook cannot pass it to a protocol-only turn consumer and rely on
/// a runtime assertion to catch the lost predecessor.
#[must_use = "renderer owner turns must project or explicitly consume their predecessor"]
#[derive(Debug)]
pub struct CdpRendererOwnerTurnOutcome {
    turn: CdpTurnOutcome,
    renderer_output_dependencies: RendererOutputDependencies,
}

impl CdpTurnOutcome {
    #[cfg(test)]
    pub(crate) fn new(
        protocol_messages: Vec<serde_json::Value>,
        scheduler_events: Vec<CdpSchedulerEvent>,
    ) -> Self {
        Self::new_with_protocol_events(
            protocol_messages
                .into_iter()
                .map(protocol_message_background_event)
                .collect(),
            scheduler_events,
        )
    }

    pub(crate) fn new_with_protocol_events(
        protocol_events: Vec<BackgroundProtocolEvent>,
        scheduler_events: Vec<CdpSchedulerEvent>,
    ) -> Self {
        Self::new_with_protocol_and_post_response_events(
            protocol_events,
            Vec::new(),
            scheduler_events,
        )
    }

    pub(crate) fn new_with_protocol_and_post_response_events(
        protocol_events: Vec<BackgroundProtocolEvent>,
        post_response_events: Vec<BackgroundProtocolEvent>,
        scheduler_events: Vec<CdpSchedulerEvent>,
    ) -> Self {
        Self {
            protocol_events,
            post_renderer_output_events: Vec::new(),
            renderer_output_boundary: None,
            post_response_events,
            scheduler_events,
        }
    }

    /// Inserts one independent renderer publication between two already
    /// ordered protocol segments.
    ///
    /// Unlike `renderer_output_predecessor`, this cursor does not claim that
    /// the renderer output was caused by the command or belongs before its
    /// response. It preserves the source-time position of an independently
    /// transported renderer event, such as a main-Document commit.
    pub(crate) fn with_renderer_output_boundary(
        mut self,
        boundary: Option<moli_core::RendererOutputFence>,
        post_renderer_output_events: Vec<BackgroundProtocolEvent>,
    ) -> Self {
        assert!(
            self.renderer_output_boundary.is_none(),
            "one protocol turn cannot contain multiple renderer insertion boundaries"
        );
        let has_boundary = boundary.is_some();
        self.renderer_output_boundary = boundary;
        if has_boundary {
            self.post_renderer_output_events = post_renderer_output_events;
        } else {
            assert!(
                post_renderer_output_events.is_empty(),
                "post-renderer output requires an exact renderer boundary"
            );
        }
        self
    }

    /// Binds this protocol turn to the last concrete renderer record that must
    /// be admitted before the turn's response or completion event is exposed.
    ///
    /// One command/owner turn belongs to one renderer stream. Multiple
    /// contributions in that stream collapse to its latest cursor; combining
    /// unrelated streams is an ownership error rather than a frontier.
    pub(crate) fn with_renderer_output_predecessor(
        self,
        predecessor: Option<moli_core::RendererOutputFence>,
    ) -> CdpRendererOwnerTurnOutcome {
        self.with_renderer_output_dependencies(predecessor.into())
    }

    pub(crate) fn with_renderer_output_dependencies(
        self,
        dependencies: RendererOutputDependencies,
    ) -> CdpRendererOwnerTurnOutcome {
        CdpRendererOwnerTurnOutcome {
            turn: self,
            renderer_output_dependencies: dependencies,
        }
    }

    #[cfg(test)]
    pub fn into_parts(self) -> (Vec<serde_json::Value>, Vec<CdpSchedulerEvent>) {
        let mut protocol_events = self.protocol_events;
        assert!(
            self.renderer_output_boundary.is_none(),
            "tests must route an exact renderer boundary instead of flattening it"
        );
        protocol_events.extend(self.post_renderer_output_events);
        protocol_events.extend(self.post_response_events);
        (
            protocol_events
                .into_iter()
                .filter_map(BackgroundProtocolEvent::into_wire_message)
                .collect(),
            self.scheduler_events,
        )
    }

    pub fn into_protocol_event_parts(
        self,
    ) -> (Vec<BackgroundProtocolEvent>, Vec<CdpSchedulerEvent>) {
        let mut protocol_events = self.protocol_events;
        assert!(
            self.renderer_output_boundary.is_none(),
            "non-command protocol output cannot flatten an exact renderer boundary"
        );
        protocol_events.extend(self.post_renderer_output_events);
        protocol_events.extend(self.post_response_events);
        (protocol_events, self.scheduler_events)
    }

    pub fn into_command_turn_parts(
        self,
    ) -> (
        Vec<BackgroundProtocolEvent>,
        Vec<BackgroundProtocolEvent>,
        Option<moli_core::RendererOutputFence>,
        Vec<BackgroundProtocolEvent>,
        Vec<CdpSchedulerEvent>,
    ) {
        (
            self.protocol_events,
            self.post_renderer_output_events,
            self.renderer_output_boundary,
            self.post_response_events,
            self.scheduler_events,
        )
    }
}

impl CdpRendererOwnerTurnOutcome {
    pub fn renderer_output_predecessor(&self) -> Option<moli_core::RendererOutputFence> {
        self.renderer_output_dependencies
            .clone()
            .into_single_stream()
    }

    #[cfg(test)]
    pub fn into_parts(self) -> (Vec<serde_json::Value>, Vec<CdpSchedulerEvent>) {
        assert!(
            self.renderer_output_dependencies.is_empty(),
            "tests must project an exact renderer predecessor instead of flattening it"
        );
        self.turn.into_parts()
    }

    pub fn into_protocol_event_parts(
        self,
    ) -> (
        Vec<BackgroundProtocolEvent>,
        Vec<CdpSchedulerEvent>,
        RendererOutputDependencies,
    ) {
        let (protocol_events, scheduler_events) = self.turn.into_protocol_event_parts();
        (
            protocol_events,
            scheduler_events,
            self.renderer_output_dependencies,
        )
    }

    pub fn into_renderer_owner_turn_parts(
        self,
    ) -> (
        Vec<BackgroundProtocolEvent>,
        Vec<BackgroundProtocolEvent>,
        Option<moli_core::RendererOutputFence>,
        Vec<BackgroundProtocolEvent>,
        Vec<CdpSchedulerEvent>,
        RendererOutputDependencies,
    ) {
        let (
            protocol_events,
            post_renderer_output_events,
            renderer_output_boundary,
            post_response_events,
            scheduler_events,
        ) = self.turn.into_command_turn_parts();
        (
            protocol_events,
            post_renderer_output_events,
            renderer_output_boundary,
            post_response_events,
            scheduler_events,
            self.renderer_output_dependencies,
        )
    }
}

#[derive(Default)]
pub(super) struct CdpConnectionSchedulerState {
    pending_navigation_background_events: Vec<NavigationBackgroundEvent>,
    next_protocol_work_publish_sequence: u64,
    published_protocol_work: Vec<crate::ProtocolSchedulerWork>,
    pub(super) renderer_output_ingress: crate::domains::activity::OrderedRendererOutputIngress,
    pub(super) runtime_command_output_barriers:
        crate::domains::activity::RuntimeCommandOutputBarriers,
    pub(super) bidi_file_dialogs: crate::domains::input::file_chooser::PendingBidiFileDialogs,
    scheduler_events: Vec<CdpSchedulerEvent>,
    recent_activity_traces: VecDeque<Value>,
    next_activity_trace_id: u64,
}

impl CdpConnectionSchedulerState {
    /// Allocating a publication identity and taking durable ownership are one
    /// finite operation. Commands and owner continuations carry wakes only.
    pub(super) fn publish_protocol_work(
        &mut self,
        build: impl FnOnce(crate::ProtocolWorkPublishSequence) -> crate::ProtocolSchedulerWork,
    ) -> crate::ProtocolWorkPublishSequence {
        self.next_protocol_work_publish_sequence = self
            .next_protocol_work_publish_sequence
            .checked_add(1)
            .expect("protocol work publish sequence exhausted");
        let sequence = crate::domains::activity::ProtocolWorkPublishSequence::new(
            self.next_protocol_work_publish_sequence,
        );
        self.published_protocol_work.push(build(sequence));
        sequence
    }

    pub(super) fn protocol_work_publication_mark(&self) -> u64 {
        self.next_protocol_work_publish_sequence
    }

    pub(super) fn take_published_protocol_work(&mut self) -> Vec<crate::ProtocolSchedulerWork> {
        std::mem::take(&mut self.published_protocol_work)
    }

    pub(crate) fn push_scheduler_event(&mut self, event: CdpSchedulerEvent) {
        self.scheduler_events.push(event);
    }

    #[cfg(test)]
    pub(super) fn take_unfenced_protocol_observations_for_test(
        &mut self,
    ) -> Vec<crate::ProtocolSchedulerWork> {
        self.published_protocol_work
            .extract_if(.., |work| {
                work.kind()
                    == crate::domains::activity::ProtocolSchedulerWorkKind::ProtocolObservation
                    && work.renderer_output_predecessors().is_empty()
                    && work.renderer_delivery_predecessor().is_none()
            })
            .collect()
    }

    pub(super) fn extend_scheduler_events(&mut self, events: Vec<CdpSchedulerEvent>) {
        self.scheduler_events.extend(events);
    }

    pub(super) fn scheduler_event_count(&self) -> usize {
        self.scheduler_events.len() + self.published_protocol_work.len()
    }

    pub(super) fn bind_renderer_delivery_predecessor_since(
        &mut self,
        start: u64,
        predecessor: moli_core::RendererOutputCursor,
    ) {
        let first_new = self
            .published_protocol_work
            .partition_point(|work| work.publish_sequence().get() <= start);
        for work in &mut self.published_protocol_work[first_new..] {
            work.bind_renderer_delivery_predecessor(predecessor);
        }
    }

    pub(super) fn bind_renderer_output_source_since(
        &mut self,
        start: u64,
        source: moli_core::RendererOutputCursor,
    ) {
        let first_new = self
            .published_protocol_work
            .partition_point(|work| work.publish_sequence().get() <= start);
        for work in &mut self.published_protocol_work[first_new..] {
            work.bind_renderer_output_source(source);
        }
    }

    pub(super) fn take_scheduler_events(&mut self) -> Vec<CdpSchedulerEvent> {
        let mut events = std::mem::take(&mut self.scheduler_events);
        if !self.published_protocol_work.is_empty() {
            events.push(CdpSchedulerEvent::ProtocolWorkReady);
        }
        events
    }

    pub(super) fn push_activity_trace(&mut self, mut event: Value) {
        if !moli_trace::cdp_nav_timing_enabled() && !moli_trace::cdp_runtime_trace_enabled() {
            return;
        }
        self.next_activity_trace_id = self.next_activity_trace_id.wrapping_add(1);
        if let Some(object) = event.as_object_mut() {
            object.insert("id".to_owned(), json!(self.next_activity_trace_id));
        }
        self.recent_activity_traces.push_back(event);
        while self.recent_activity_traces.len() > RECENT_ACTIVITY_TRACE_LIMIT {
            self.recent_activity_traces.pop_front();
        }
    }

    pub(super) fn push_navigation_background_event(&mut self, event: NavigationBackgroundEvent) {
        self.pending_navigation_background_events.push(event);
    }

    pub(super) fn take_navigation_background_events(&mut self) -> Vec<NavigationBackgroundEvent> {
        std::mem::take(&mut self.pending_navigation_background_events)
    }

    pub(super) fn moli_memory_diagnostics(&self) -> Value {
        json!({
            "pendingNavigationBackgroundEventCount": self.pending_navigation_background_events.len(),
            "pendingSchedulerEventCount": self.scheduler_events.len(),
            "pendingProtocolWorkCount": self.published_protocol_work.len(),
            "recentActivityTraceCount": self.recent_activity_traces.len(),
            "recentActivityTraces": self
                .recent_activity_traces
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::AutomationEvent;

    #[test]
    fn turn_outcome_raw_protocol_messages_regain_typed_sidecars() {
        let outcome = CdpTurnOutcome::new(
            vec![json!({
                "method": "Page.fileChooserOpened",
                "params": {
                    "frameId": "FRAME",
                    "backendNodeId": 42,
                    "mode": "selectSingle"
                },
                "sessionId": "SID"
            })],
            Vec::new(),
        );

        let (events, scheduler_events) = outcome.into_protocol_event_parts();
        assert!(scheduler_events.is_empty());
        let [(message, automation_event)] = events
            .into_iter()
            .map(BackgroundProtocolEvent::into_parts)
            .collect::<Vec<_>>()
            .try_into()
            .expect("expected one protocol event");

        assert_eq!(message["method"], json!("Page.fileChooserOpened"));
        assert_eq!(message["sessionId"], json!("SID"));
        assert!(matches!(
            automation_event,
            Some(AutomationEvent::PageFileChooserOpened(event))
                if event.frame_id.as_str() == "FRAME"
                    && event.backend_node_id == 42
                    && event.mode == "selectSingle"
        ));
    }
}
