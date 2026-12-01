use moli_protocol_cdp_defs::LocalCdpEvent;
use parking_lot::{Mutex, MutexGuard};
use std::sync::Arc;

use crate::automation::AutomationEvent;
use serde_json::Value;

use crate::conn::{BackgroundEventSender, BackgroundProtocolEvent, CdpConnection, build_event};

use super::{
    MainDocumentNavigationProgressEvent, MainDocumentNavigationProgressEventBatches,
    StreamingMainDocumentProgress,
};

#[derive(Clone)]
pub(crate) struct MainDocumentProgressGate {
    queue: MainDocumentProgressQueueHandle,
}

impl std::fmt::Debug for MainDocumentProgressGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainDocumentProgressGate")
            .finish_non_exhaustive()
    }
}

pub(crate) struct MainDocumentProgressBackgroundEventBarrier<'a> {
    out: &'a mut Vec<BackgroundProtocolEvent>,
    progress_gate: &'a mut MainDocumentProgressGate,
}

pub(super) struct MainDocumentProgressDrain {
    output_queue: MainDocumentProgressOutputQueue,
    body_completion: MainDocumentBodyCompletion,
}

enum MainDocumentBodyCompletion {
    Buffered,
    Streaming(Option<Box<StreamingMainDocumentProgress>>),
}

#[derive(Clone)]
pub(super) struct MainDocumentProgressQueueHandle {
    drain: Arc<Mutex<MainDocumentProgressDrain>>,
}

pub(super) struct MainDocumentProgressEmission {
    ready_at: MainDocumentProgressPhase,
    batch: MainDocumentProgressEventBatch,
}

#[derive(Default)]
struct MainDocumentProgressOutputQueue {
    source_ready_until: MainDocumentProgressPhase,
    output_visible_until: MainDocumentProgressPhase,
    response_received_emitted: bool,
    pending: Vec<MainDocumentProgressEmission>,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum MainDocumentProgressOutputBoundary {
    ResponseMetadataVisible,
    BodyFinishedVisible,
}

pub(super) enum MainDocumentProgressOutputTarget<'a> {
    BackgroundEvents(&'a mut Vec<BackgroundProtocolEvent>),
    BackgroundSender(&'a BackgroundEventSender),
}

pub(super) struct MainDocumentProgressEventBatch {
    events: Vec<MainDocumentNavigationProgressEvent>,
}

pub(super) enum MainDocumentProgressSourceKind {
    Streaming,
    FailedNavigation(Box<MainDocumentFailedNavigationProgressSource>),
    ErrorPage(Box<MainDocumentErrorPageProgressSource>),
    CompletedBody(MainDocumentCompletedBodyProgressSource),
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Default)]
pub(super) enum MainDocumentProgressPhase {
    #[default]
    Created,
    RequestStarted,
    ResponseReceived,
    BodyFinished,
}

pub(super) struct MainDocumentCompletedBodyProgressSource {
    event_batches: MainDocumentNavigationProgressEventBatches,
}

pub(super) struct MainDocumentFailedNavigationProgressSource {
    pub(super) failure_event: Option<MainDocumentNavigationProgressEvent>,
}

pub(super) struct MainDocumentErrorPageProgressSource {
    pub(super) failure_event: Option<MainDocumentNavigationProgressEvent>,
    pub(super) finish_event: Option<MainDocumentNavigationProgressEvent>,
}

pub(super) struct MainDocumentProgressSource {
    source: MainDocumentProgressSourceKind,
}

impl MainDocumentProgressSource {
    pub(super) fn streaming() -> Self {
        Self::new(MainDocumentProgressSourceKind::Streaming)
    }

    pub(super) fn completed_body(batches: MainDocumentNavigationProgressEventBatches) -> Self {
        Self::new(MainDocumentProgressSourceKind::CompletedBody(
            MainDocumentCompletedBodyProgressSource::new(batches),
        ))
    }

    pub(super) fn failed_navigation(
        failure_event: Option<MainDocumentNavigationProgressEvent>,
    ) -> Self {
        Self::new(MainDocumentProgressSourceKind::FailedNavigation(Box::new(
            MainDocumentFailedNavigationProgressSource { failure_event },
        )))
    }

    pub(super) fn error_page(
        failure_event: Option<MainDocumentNavigationProgressEvent>,
        finish_event: Option<MainDocumentNavigationProgressEvent>,
    ) -> Self {
        Self::new(MainDocumentProgressSourceKind::ErrorPage(Box::new(
            MainDocumentErrorPageProgressSource {
                failure_event,
                finish_event,
            },
        )))
    }

    pub(super) fn new(source: MainDocumentProgressSourceKind) -> Self {
        Self { source }
    }

    fn append_to_drain(self, drain: &mut MainDocumentProgressDrain) {
        self.source.append_to_drain(drain);
    }
}

impl MainDocumentProgressGate {
    #[cfg(test)]
    pub(super) fn new(drain: MainDocumentProgressDrain) -> Self {
        Self::from_queue(MainDocumentProgressQueueHandle::new(drain))
    }

    pub(super) fn from_queue(queue: MainDocumentProgressQueueHandle) -> Self {
        Self { queue }
    }

    pub(super) fn with_streaming_body(self, body: StreamingMainDocumentProgress) -> Self {
        self.queue.lock_drain().body_completion =
            MainDocumentBodyCompletion::Streaming(Some(Box::new(body)));
        self
    }

    pub(crate) fn publish_captured_body(
        &mut self,
        conn: &mut CdpConnection,
        out: &mut Vec<BackgroundProtocolEvent>,
    ) {
        self.record_captured_body(conn);
        self.drain_visible_until_into_background_events(
            MainDocumentProgressOutputBoundary::BodyFinishedVisible,
            out,
        );
    }

    fn record_captured_body(&self, conn: &mut CdpConnection) {
        let captured = {
            let mut transaction = self.queue.lock_drain();
            match &mut transaction.body_completion {
                MainDocumentBodyCompletion::Buffered => None,
                MainDocumentBodyCompletion::Streaming(progress) => progress
                    .as_ref()
                    .and_then(|progress| progress.take_captured_body())
                    .map(|body| (progress.take().expect("transaction owns the capture"), body)),
            }
        };
        if let Some((progress, body)) = captured
            && let Some(event) = progress.record_captured_body(conn, body)
        {
            self.queue.lock_drain().append_source_ready_emission(
                MainDocumentProgressPhase::BodyFinished,
                MainDocumentProgressEmission::new(
                    MainDocumentProgressPhase::BodyFinished,
                    MainDocumentProgressEventBatch::from_events(vec![event]),
                ),
            );
        }
    }

    pub(super) fn expose_body_captured_by_navigation(&self, conn: &mut CdpConnection) {
        if self.is_streaming() {
            self.record_captured_body(conn);
            let mut drain = self.queue.lock_drain();
            if drain.output_queue.response_received_emitted {
                drain.mark_output_visible_until(
                    MainDocumentProgressOutputBoundary::BodyFinishedVisible,
                );
            }
        }
    }

    pub(crate) fn publish_prepared_response_metadata(
        &mut self,
        out: &mut Vec<BackgroundProtocolEvent>,
    ) {
        // A buffered response is ready before the native commit. Streaming
        // navigation still owns its request and header prefix, which may be
        // carried by the command that started the request.
        if !self.is_streaming() {
            self.drain_visible_until_into_background_events(
                MainDocumentProgressOutputBoundary::ResponseMetadataVisible,
                out,
            );
        }
    }

    fn is_streaming(&self) -> bool {
        matches!(
            self.queue.lock_drain().body_completion,
            MainDocumentBodyCompletion::Streaming(_)
        )
    }

    fn drain_visible_until_into_background_events(
        &mut self,
        boundary: MainDocumentProgressOutputBoundary,
        out: &mut Vec<BackgroundProtocolEvent>,
    ) {
        self.queue.mark_output_visible_until(boundary);
        self.queue.drain_into_background_events(out);
    }

    fn drain_into_background_events(&mut self, out: &mut Vec<BackgroundProtocolEvent>) {
        self.queue.drain_into_background_events(out);
    }
}

impl<'a> MainDocumentProgressBackgroundEventBarrier<'a> {
    pub(crate) fn background_events(
        out: &'a mut Vec<BackgroundProtocolEvent>,
        progress_gate: &'a mut MainDocumentProgressGate,
    ) -> Self {
        Self { out, progress_gate }
    }

    pub(crate) fn drain_until_response_metadata_visible(
        out: &'a mut Vec<BackgroundProtocolEvent>,
        progress_gate: &'a mut MainDocumentProgressGate,
    ) {
        let mut barrier = Self::background_events(out, progress_gate);
        barrier
            .mark_output_visible_until(MainDocumentProgressOutputBoundary::ResponseMetadataVisible);
    }

    pub(crate) fn drain_until_body_finished_visible(
        out: &'a mut Vec<BackgroundProtocolEvent>,
        progress_gate: &'a mut MainDocumentProgressGate,
    ) {
        let mut barrier = Self::background_events(out, progress_gate);
        barrier.mark_output_visible_until(MainDocumentProgressOutputBoundary::BodyFinishedVisible);
    }

    fn mark_output_visible_until(&mut self, boundary: MainDocumentProgressOutputBoundary) {
        self.progress_gate
            .drain_visible_until_into_background_events(boundary, self.out);
    }

    pub(crate) fn drain_progress(&mut self) {
        self.progress_gate.drain_into_background_events(self.out);
    }

    pub(crate) fn events_after_progress(&mut self) -> &mut Vec<BackgroundProtocolEvent> {
        self.drain_progress();
        self.out
    }
}

impl MainDocumentProgressDrain {
    pub(super) fn new() -> Self {
        let mut output_queue = MainDocumentProgressOutputQueue::new();
        output_queue.mark_output_visible_until(MainDocumentProgressPhase::RequestStarted);
        Self {
            output_queue,
            body_completion: MainDocumentBodyCompletion::Buffered,
        }
    }

    #[cfg(test)]
    pub(super) fn from_source(source: MainDocumentProgressSource) -> Self {
        let mut drain = Self::new();
        drain.append_source(source);
        drain
    }

    fn append_source(&mut self, source: MainDocumentProgressSource) {
        source.append_to_drain(self);
    }

    pub(super) fn mark_output_visible_until(
        &mut self,
        boundary: MainDocumentProgressOutputBoundary,
    ) {
        self.output_queue
            .mark_output_visible_until(boundary.progress_phase());
    }

    pub(super) fn append_ready_emission(
        &mut self,
        ready_until: MainDocumentProgressPhase,
        emission: MainDocumentProgressEmission,
    ) {
        self.output_queue.mark_source_ready_until(ready_until);
        self.output_queue.mark_output_visible_until(ready_until);
        self.output_queue.push(emission);
    }

    fn append_source_ready_emission(
        &mut self,
        ready_until: MainDocumentProgressPhase,
        emission: MainDocumentProgressEmission,
    ) {
        self.output_queue.mark_source_ready_until(ready_until);
        self.output_queue.push(emission);
    }

    #[cfg(test)]
    pub(super) fn drain_into_output_target(
        &mut self,
        output: &mut MainDocumentProgressOutputTarget<'_>,
    ) {
        for emission in self.take_ready_emissions() {
            emission.emit_to(output);
        }
    }

    fn take_ready_emissions(&mut self) -> Vec<MainDocumentProgressEmission> {
        self.output_queue.drain_ready()
    }
}

impl MainDocumentProgressQueueHandle {
    pub(super) fn from_source(source: MainDocumentProgressSource) -> Self {
        let queue = Self::new(MainDocumentProgressDrain::new());
        queue.append_source(source);
        queue
    }

    pub(super) fn new(drain: MainDocumentProgressDrain) -> Self {
        Self {
            drain: Arc::new(Mutex::new(drain)),
        }
    }

    pub(super) fn append_ready_emission(
        &self,
        ready_until: MainDocumentProgressPhase,
        emission: MainDocumentProgressEmission,
    ) {
        self.lock_drain()
            .append_ready_emission(ready_until, emission);
    }

    fn append_source(&self, source: MainDocumentProgressSource) {
        self.lock_drain().append_source(source);
    }

    pub(super) fn mark_output_visible_until(&self, boundary: MainDocumentProgressOutputBoundary) {
        self.lock_drain().mark_output_visible_until(boundary);
    }

    fn drain_into_background_events(&self, out: &mut Vec<BackgroundProtocolEvent>) {
        let ready = self.take_ready_emissions();
        let mut output = MainDocumentProgressOutputTarget::background_events(out);
        for emission in ready {
            emission.emit_to(&mut output);
        }
    }

    pub(super) fn drain_into_output_target(
        &self,
        output: &mut MainDocumentProgressOutputTarget<'_>,
    ) {
        for emission in self.take_ready_emissions() {
            emission.emit_to(output);
        }
    }

    fn take_ready_emissions(&self) -> Vec<MainDocumentProgressEmission> {
        self.lock_drain().take_ready_emissions()
    }

    fn lock_drain(&self) -> MutexGuard<'_, MainDocumentProgressDrain> {
        self.drain.lock()
    }
}

impl MainDocumentProgressOutputQueue {
    fn new() -> Self {
        Self {
            source_ready_until: MainDocumentProgressPhase::Created,
            output_visible_until: MainDocumentProgressPhase::Created,
            response_received_emitted: false,
            pending: Vec::new(),
        }
    }

    fn mark_source_ready_until(&mut self, phase: MainDocumentProgressPhase) {
        self.source_ready_until = self.source_ready_until.max(phase);
    }

    fn mark_output_visible_until(&mut self, phase: MainDocumentProgressPhase) {
        self.output_visible_until = self.output_visible_until.max(phase);
    }

    fn push(&mut self, emission: MainDocumentProgressEmission) {
        if emission.is_empty() {
            return;
        }
        self.pending.push(emission);
    }

    fn drain_ready(&mut self) -> Vec<MainDocumentProgressEmission> {
        let mut ready_candidates = Vec::new();
        let mut pending = Vec::new();
        let drain_until = self.source_ready_until.min(self.output_visible_until);
        for emission in std::mem::take(&mut self.pending) {
            if emission.ready_at <= drain_until {
                ready_candidates.push(emission);
            } else {
                pending.push(emission);
            }
        }
        ready_candidates.sort_by_key(|emission| emission.ready_at);
        let mut ready = Vec::new();
        for emission in ready_candidates {
            if emission.ready_at == MainDocumentProgressPhase::BodyFinished
                && !self.response_received_emitted
            {
                pending.push(emission);
                continue;
            }
            if emission.ready_at == MainDocumentProgressPhase::ResponseReceived {
                self.response_received_emitted = true;
            }
            ready.push(emission);
        }
        self.pending = pending;
        ready
    }
}

impl MainDocumentProgressOutputBoundary {
    fn progress_phase(self) -> MainDocumentProgressPhase {
        match self {
            Self::ResponseMetadataVisible => MainDocumentProgressPhase::ResponseReceived,
            Self::BodyFinishedVisible => MainDocumentProgressPhase::BodyFinished,
        }
    }
}

impl MainDocumentProgressEventBatch {
    pub(super) fn from_events(events: Vec<MainDocumentNavigationProgressEvent>) -> Self {
        Self { events }
    }

    pub(super) fn into_events(self) -> Vec<MainDocumentNavigationProgressEvent> {
        self.events
    }

    fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl MainDocumentProgressEmission {
    pub(super) fn new(
        ready_at: MainDocumentProgressPhase,
        batch: MainDocumentProgressEventBatch,
    ) -> Self {
        Self { ready_at, batch }
    }

    fn is_empty(&self) -> bool {
        self.batch.is_empty()
    }

    pub(super) fn emit_to(self, output: &mut MainDocumentProgressOutputTarget<'_>) {
        output.emit_batch(self.batch);
    }
}

impl<'a> MainDocumentProgressOutputTarget<'a> {
    pub(super) fn background_events(out: &'a mut Vec<BackgroundProtocolEvent>) -> Self {
        Self::BackgroundEvents(out)
    }

    pub(super) fn background_sender(sender: &'a BackgroundEventSender) -> Self {
        Self::BackgroundSender(sender)
    }

    pub(super) fn emit_batch(&mut self, batch: MainDocumentProgressEventBatch) {
        self.emit_events(batch.into_events());
    }

    fn emit_events(&mut self, events: Vec<MainDocumentNavigationProgressEvent>) {
        for event in events {
            self.emit_event(event);
        }
    }

    pub(super) fn emit_event(&mut self, event: MainDocumentNavigationProgressEvent) {
        event.emit_into(self);
    }

    pub(super) fn push_background_event(&mut self, event: BackgroundProtocolEvent) {
        match self {
            Self::BackgroundEvents(out) => {
                out.push(event);
            }
            Self::BackgroundSender(sender) => {
                let _ = (*sender).send(event);
            }
        }
    }

    pub(super) fn push_automation_event(
        &mut self,
        method: LocalCdpEvent,
        params: Value,
        session_id: Option<&str>,
        event: AutomationEvent,
    ) {
        let protocol_event = build_event(method, params, session_id);
        self.push_background_event(BackgroundProtocolEvent::inspector_message(
            protocol_event,
            Some(event),
        ));
    }
}

impl MainDocumentProgressSourceKind {
    fn append_to_drain(self, drain: &mut MainDocumentProgressDrain) {
        match self {
            Self::Streaming => {}
            Self::FailedNavigation(source) => source.append_to_drain(drain),
            Self::ErrorPage(source) => source.append_to_drain(drain),
            Self::CompletedBody(source) => source.append_to_drain(drain),
        }
    }
}

impl MainDocumentFailedNavigationProgressSource {
    fn append_to_drain(self, drain: &mut MainDocumentProgressDrain) {
        if let Some(event) = self.failure_event {
            drain.append_source_ready_emission(
                MainDocumentProgressPhase::RequestStarted,
                MainDocumentProgressEmission::new(
                    MainDocumentProgressPhase::RequestStarted,
                    MainDocumentProgressEventBatch::from_events(vec![event]),
                ),
            );
        }
    }
}

impl MainDocumentErrorPageProgressSource {
    fn append_to_drain(self, drain: &mut MainDocumentProgressDrain) {
        if let Some(event) = self.failure_event {
            drain.append_source_ready_emission(
                MainDocumentProgressPhase::ResponseReceived,
                MainDocumentProgressEmission::new(
                    MainDocumentProgressPhase::ResponseReceived,
                    MainDocumentProgressEventBatch::from_events(vec![event]),
                ),
            );
        }
        if let Some(event) = self.finish_event {
            drain.append_source_ready_emission(
                MainDocumentProgressPhase::BodyFinished,
                MainDocumentProgressEmission::new(
                    MainDocumentProgressPhase::BodyFinished,
                    MainDocumentProgressEventBatch::from_events(vec![event]),
                ),
            );
        }
    }
}

impl MainDocumentCompletedBodyProgressSource {
    fn new(event_batches: MainDocumentNavigationProgressEventBatches) -> Self {
        Self { event_batches }
    }

    fn append_to_drain(mut self, drain: &mut MainDocumentProgressDrain) {
        drain.append_source_ready_emission(
            MainDocumentProgressPhase::RequestStarted,
            MainDocumentProgressEmission::new(
                MainDocumentProgressPhase::RequestStarted,
                MainDocumentProgressEventBatch::from_events(
                    self.event_batches.take_request_started(),
                ),
            ),
        );
        drain.append_source_ready_emission(
            MainDocumentProgressPhase::ResponseReceived,
            MainDocumentProgressEmission::new(
                MainDocumentProgressPhase::ResponseReceived,
                MainDocumentProgressEventBatch::from_events(
                    self.event_batches.take_response_received(),
                ),
            ),
        );
        drain.append_source_ready_emission(
            MainDocumentProgressPhase::BodyFinished,
            MainDocumentProgressEmission::new(
                MainDocumentProgressPhase::BodyFinished,
                MainDocumentProgressEventBatch::from_events(
                    self.event_batches.take_body_finished(),
                ),
            ),
        );
    }
}
