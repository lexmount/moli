use super::{
    MediaLoadSequenceId, MediaSourceCursor, OwnerDispatchScope, PageScriptHost,
    PendingMediaLoadDelay, PendingMediaLoadEventState, PendingMediaLoadNetworkState,
    PendingMediaLoadSequence, SelectedMediaSource, WindowExecutionContextOwner,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomMutationEffects, Node},
    frame_owner_model::{FrameDocumentMediaLoadDelayBinding, FrameDocumentTaskOwner},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingMediaLoadTerminalFollowup {
    Ready,
    Failed,
}

impl PageScriptHost {
    pub(crate) fn register_pending_media_load_sequence(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
    ) -> Option<PendingMediaLoadSequence> {
        let owner_document_handle = self
            .dom_host()
            .node(media_handle)
            .filter(|node| {
                node.as_element().is_some_and(|element| {
                    element.is_html_element("audio") || element.is_html_element("video")
                })
            })
            .and_then(Node::owner_document)?;

        if let Some(previous) = self.take_pending_media_load_sequence(media_handle) {
            let _ = self.settle_pending_media_load_sequence(previous, true);
        }

        let task_target = self.media_element_task_target(scope, media_handle)?;
        let task_document_handle = self
            .resolve_media_element_task_context(scope, task_target)?
            .document_handle;
        let load_delay = self.acquire_media_load_delay(media_handle, owner_document_handle);
        let pending = PendingMediaLoadSequence::new(
            self.next_media_load_sequence_id(),
            owner_document_handle,
            task_target,
            task_document_handle,
            load_delay,
        );
        if !self.insert_pending_media_load_sequence(media_handle, pending) {
            let _ = self.settle_pending_media_load_sequence(pending, true);
            return None;
        }
        Some(pending)
    }

    fn acquire_media_load_delay(
        &mut self,
        media_handle: DomHandle,
        owner_document_handle: DomHandle,
    ) -> Option<PendingMediaLoadDelay> {
        if owner_document_handle == self.dom_host().document_handle() {
            self.accept_current_main_media_load_delay(media_handle)
                .map(PendingMediaLoadDelay::Main)
        } else {
            self.child_browsing_context_host_for_document_handle(owner_document_handle)
                .and_then(|child_handle| {
                    let snapshot = self.frame_owner_current_child_snapshot(child_handle)?;
                    if snapshot.document_handle != owner_document_handle {
                        return None;
                    }
                    let owner = FrameDocumentTaskOwner::new(
                        snapshot.scheduler_lane_id,
                        snapshot.local_window_id,
                        snapshot.document_id,
                    );
                    self.frame_owner_store
                        .accept_current_child_media_load_delay(child_handle, owner, media_handle)
                })
                .map(PendingMediaLoadDelay::Child)
        }
    }

    pub(crate) fn begin_media_source_cursor(
        &mut self,
        handle: DomHandle,
        sequence: MediaLoadSequenceId,
    ) {
        if let Some(pending) = self.pending_media_load_sequences.get_mut(&handle)
            && pending.id == sequence
        {
            pending.child_sources = Some(MediaSourceCursor {
                before: None,
                candidate: None,
                can_continue: true,
            });
        }
    }

    pub(crate) fn media_source_cursor_mut(
        &mut self,
        handle: DomHandle,
        sequence: MediaLoadSequenceId,
    ) -> Option<&mut MediaSourceCursor> {
        self.pending_media_load_sequences
            .get_mut(&handle)
            .filter(|pending| pending.id == sequence)?
            .child_sources
            .as_mut()
    }

    pub(crate) fn stop_media_source_selection(
        &mut self,
        handle: DomHandle,
        sequence: MediaLoadSequenceId,
    ) {
        if let Some(pending) = self.pending_media_load_sequences.get_mut(&handle)
            && pending.id == sequence
        {
            pending.child_sources = None;
        }
    }

    pub(crate) fn wait_for_media_source(
        &mut self,
        handle: DomHandle,
        sequence: MediaLoadSequenceId,
        before: Option<DomHandle>,
    ) {
        if let Some(pending) = self.pending_media_load_sequences.get_mut(&handle)
            && pending.id == sequence
            && let Some(cursor) = pending.child_sources.as_mut()
        {
            pending.network_state = PendingMediaLoadNetworkState::WaitingForSource;
            cursor.before = before;
            cursor.can_continue = true;
            cursor.candidate = None;
        }
    }

    pub(crate) fn prepare_media_source_attempt(
        &mut self,
        handle: DomHandle,
        sequence: MediaLoadSequenceId,
    ) -> Option<MediaLoadSequenceId> {
        let previous = self.pending_media_load_sequence(handle)?;
        if previous.id != sequence {
            return None;
        }
        match previous.network_state {
            PendingMediaLoadNetworkState::Unbound => return Some(sequence),
            PendingMediaLoadNetworkState::Pending(_)
            | PendingMediaLoadNetworkState::Ready
            | PendingMediaLoadNetworkState::PolicySkipped => {
                return None;
            }
            PendingMediaLoadNetworkState::Failed
            | PendingMediaLoadNetworkState::WaitingForSource
            | PendingMediaLoadNetworkState::PreloadDeferred => {}
        }
        let next = self.next_media_load_sequence_id();
        let load_delay = if previous.delaying_load_event {
            previous.load_delay
        } else {
            self.acquire_media_load_delay(handle, previous.owner_document_handle)
        };
        self.retire_pending_media_text_track_gates(sequence);
        let pending = self.pending_media_load_sequences.get_mut(&handle)?;
        pending.id = next;
        pending.load_delay = load_delay;
        pending.delaying_load_event = true;
        pending.network_state = PendingMediaLoadNetworkState::Unbound;
        if pending.event_state != PendingMediaLoadEventState::BeforeLoadStart {
            pending.event_state = PendingMediaLoadEventState::AfterLoadStart;
        }
        pending.resource_fetched = false;
        pending.pending_text_track_count = 0;
        pending.canplay_waiting_for_text_tracks = false;
        Some(next)
    }

    pub(crate) fn defer_media_load(
        &mut self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
        source: SelectedMediaSource,
    ) -> bool {
        let Some(pending) = self.pending_media_load_sequences.get_mut(&media) else {
            return false;
        };
        if pending.id != sequence || pending.network_state != PendingMediaLoadNetworkState::Unbound
        {
            return false;
        }
        pending.network_state = PendingMediaLoadNetworkState::PreloadDeferred;
        self.deferred_media_loads.insert(sequence, source);
        true
    }

    pub(crate) fn resume_deferred_media_load(
        &mut self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
    ) -> Option<(MediaLoadSequenceId, SelectedMediaSource)> {
        let source = self.deferred_media_loads.remove(&sequence)?;
        let next = self.prepare_media_source_attempt(media, sequence)?;
        Some((next, source))
    }

    pub(super) fn mark_media_resource_fetched(
        &mut self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
    ) {
        if let Some(pending) = self.pending_media_load_sequences.get_mut(&media)
            && pending.id == sequence
        {
            pending.resource_fetched = true;
        }
    }

    pub(crate) fn reconcile_media_source_mutations(
        &mut self,
        effects: &DomMutationEffects,
    ) -> Vec<DomHandle> {
        let mut resume = Vec::new();
        if self.pending_media_load_sequences.is_empty() {
            return resume;
        }
        for mutation in effects.style().child_list_mutations() {
            let handle = mutation.target();
            let Some(cursor) = self
                .pending_media_load_sequences
                .get_mut(&handle)
                .and_then(|pending| pending.child_sources.as_mut())
            else {
                continue;
            };
            let removed = mutation.removed_nodes();
            if cursor.before.is_some_and(|node| removed.contains(&node)) {
                cursor.before = mutation.previous_sibling();
            }
            if cursor.candidate.is_some_and(|node| removed.contains(&node)) {
                cursor.candidate = None;
            }
            if cursor.can_continue
                && !mutation.added_nodes().is_empty()
                && !resume.contains(&handle)
            {
                resume.push(handle);
            }
        }
        resume
    }

    pub(crate) fn pending_media_load_sequence_is_current(
        &self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> bool {
        let Some(pending) = self.pending_media_load_sequence(media_handle) else {
            return false;
        };
        if pending.id() != id
            || self
                .dom_host()
                .node(media_handle)
                .and_then(Node::owner_document)
                != Some(pending.owner_document_handle())
        {
            return false;
        }
        let target = pending.task_target();
        self.window_execution_context_owner_is_current(target.owner(), target.dispatch_scope())
    }

    pub(crate) fn pending_media_load_awaits_metadata(&self, media_handle: DomHandle) -> bool {
        self.pending_media_load_sequence(media_handle)
            .is_some_and(|pending| {
                pending.event_state != PendingMediaLoadEventState::TerminalFollowupDispatched
                    && self.pending_media_load_sequence_is_current(media_handle, pending.id())
            })
    }

    #[cfg(test)]
    pub(crate) fn pending_media_text_track_count(
        &self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> Option<usize> {
        self.pending_media_load_sequences
            .get(&media_handle)
            .filter(|pending| pending.id() == id)
            .map(|pending| pending.pending_text_track_count)
    }

    pub(crate) fn bind_pending_media_load_network_request_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
        internal_id: u64,
    ) -> bool {
        let Some(pending) = self.pending_media_load_sequences.get_mut(&media_handle) else {
            return false;
        };
        if pending.id != id || pending.network_state != PendingMediaLoadNetworkState::Unbound {
            return false;
        }
        pending.network_state = PendingMediaLoadNetworkState::Pending(internal_id);
        tracing::debug!(
            media = media_handle.index(),
            sequence = id.get(),
            internal_id,
            "bound media lifecycle sequence to network request"
        );
        true
    }

    pub(crate) fn reject_invalid_media_src(
        &mut self,
        media: DomHandle,
        id: MediaLoadSequenceId,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        let pending = self.pending_media_load_sequences.get_mut(&media)?;
        if pending.id != id
            || pending.network_state != PendingMediaLoadNetworkState::Unbound
            || pending.event_state != PendingMediaLoadEventState::BeforeLoadStart
            || pending.child_sources.is_some()
        {
            return None;
        }
        // An empty or unparseable src fails during selection. Queue error
        // directly behind loadstart, before either event can run script.
        pending.network_state = PendingMediaLoadNetworkState::Failed;
        pending.event_state = PendingMediaLoadEventState::TerminalFollowupQueued;
        let _ = self.set_media_error_code(media, Some(4));
        let _ = self.set_media_network_state(media, 3);
        Some(PendingMediaLoadTerminalFollowup::Failed)
    }

    pub(crate) fn complete_pending_media_load_local_resource_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
        successful: bool,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        let state = if successful {
            PendingMediaLoadNetworkState::Ready
        } else {
            PendingMediaLoadNetworkState::Failed
        };
        self.resolve_pending_media_load_local_resource(media_handle, id, state)
    }

    pub(crate) fn skip_pending_media_load_local_resource_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        self.resolve_pending_media_load_local_resource(
            media_handle,
            id,
            PendingMediaLoadNetworkState::PolicySkipped,
        )
    }

    fn resolve_pending_media_load_local_resource(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
        state: PendingMediaLoadNetworkState,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        let pending = self.pending_media_load_sequences.get_mut(&media_handle)?;
        if pending.id != id || pending.network_state != PendingMediaLoadNetworkState::Unbound {
            return None;
        }
        pending.network_state = state;
        tracing::debug!(
            media = media_handle.index(),
            sequence = id.get(),
            ?state,
            "completed local media resource for lifecycle sequence"
        );
        pending_media_load_terminal_followup(pending)
    }

    pub(crate) fn complete_pending_media_load_network_request_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
        internal_id: u64,
        successful: bool,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        let pending = self.pending_media_load_sequences.get_mut(&media_handle)?;
        if pending.id != id
            || pending.network_state != PendingMediaLoadNetworkState::Pending(internal_id)
        {
            tracing::debug!(
                media = media_handle.index(),
                sequence = id.get(),
                internal_id,
                successful,
                "ignored stale media network terminal"
            );
            return None;
        }
        pending.network_state = if successful {
            PendingMediaLoadNetworkState::Ready
        } else {
            PendingMediaLoadNetworkState::Failed
        };
        tracing::debug!(
            media = media_handle.index(),
            sequence = id.get(),
            internal_id,
            successful,
            "applied media network terminal to lifecycle sequence"
        );
        pending_media_load_terminal_followup(pending)
    }

    pub(crate) fn mark_pending_media_loadstart_dispatched_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> Option<PendingMediaLoadTerminalFollowup> {
        let pending = self.pending_media_load_sequences.get_mut(&media_handle)?;
        if pending.id != id || pending.event_state != PendingMediaLoadEventState::BeforeLoadStart {
            return None;
        }
        pending.event_state = PendingMediaLoadEventState::AfterLoadStart;
        pending_media_load_terminal_followup(pending)
    }

    pub(crate) fn mark_pending_media_load_followup_dispatched_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) {
        if let Some(pending) = self.pending_media_load_sequences.get_mut(&media_handle)
            && pending.id == id
            && pending.event_state == PendingMediaLoadEventState::TerminalFollowupQueued
        {
            pending.event_state = PendingMediaLoadEventState::TerminalFollowupDispatched;
        }
    }

    pub(crate) fn settle_pending_media_load_delay_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> bool {
        let Some(pending) = self
            .pending_media_load_sequences
            .get_mut(&media_handle)
            .filter(|pending| pending.id() == id)
        else {
            return false;
        };
        let previous = *pending;
        let binding = pending.load_delay.take();
        pending.delaying_load_event = false;
        let settled = self.settle_media_load_delay(binding, true, Some(id));
        if previous.delaying_load_event {
            self.resume_document_load_after_media(previous);
        }
        settled
    }

    /// A media resource delays its actual Document's load event independently
    /// of the parser transaction that originally accepted it. Windowless media
    /// may use another Window's task source without delaying that Window.
    pub(in crate::native_bridge::context_host) fn media_delays_document_load_event(
        &self,
        document: DomHandle,
    ) -> bool {
        self.pending_media_load_sequences
            .iter()
            .any(|(media, pending)| {
                pending.delaying_load_event
                    && pending.owner_document_handle == document
                    && pending.task_document_handle == document
                    && self.pending_media_load_sequence_is_current(*media, pending.id())
            })
    }

    fn resume_document_load_after_media(&mut self, pending: PendingMediaLoadSequence) {
        let target = pending.task_target();
        if pending.owner_document_handle != pending.task_document_handle
            || !self
                .window_execution_context_owner_is_current(target.owner(), target.dispatch_scope())
        {
            return;
        }
        match target.dispatch_scope() {
            OwnerDispatchScope::Top => {
                let Some(owner) = self.current_main_document_task_owner() else {
                    return;
                };
                if target.owner() == WindowExecutionContextOwner::Frame(owner.local_window_id)
                    && !self.media_delays_document_load_event(pending.owner_document_handle)
                {
                    // Resume the exact Document's completion check.
                    self.frame_owner_store
                        .resume_current_main_document_load_after_resources(owner);
                }
            }
            OwnerDispatchScope::Child(child_handle) => {
                let Some(owner) = self
                    .frame_owner_store
                    .current_child_document_task_owner(child_handle)
                else {
                    return;
                };
                if target.owner() == WindowExecutionContextOwner::Frame(owner.local_window_id) {
                    let _ = self.queue_child_document_complete_lifecycle_if_ready_for_owner(
                        child_handle,
                        owner,
                    );
                }
            }
            OwnerDispatchScope::LightweightPopup(_) => {}
        }
    }

    fn settle_media_load_delay(
        &mut self,
        delay: Option<PendingMediaLoadDelay>,
        queue_child_lifecycle_followup: bool,
        sequence: Option<MediaLoadSequenceId>,
    ) -> bool {
        match delay {
            Some(PendingMediaLoadDelay::Main(binding)) => {
                self.settle_main_media_load_delay(binding).settled()
            }
            Some(PendingMediaLoadDelay::Child(binding)) => self
                .settle_pending_child_media_load_delay(
                    binding,
                    queue_child_lifecycle_followup,
                    sequence,
                ),
            None => true,
        }
    }

    /// Opening a parser stream reuses the Document and Window. Drop only the
    /// old parser's delay tokens; resource sequences, the media load-event flag,
    /// and Window tasks continue.
    pub(crate) fn release_media_load_delays_for_document(&mut self, document: DomHandle) -> usize {
        let delays = self
            .pending_media_load_sequences
            .values_mut()
            .filter(|pending| {
                pending.owner_document_handle == document
                    || pending.task_document_handle == document
            })
            .filter_map(|pending| pending.load_delay.take().map(|delay| (delay, pending.id)))
            .collect::<Vec<_>>();
        let count = delays.len();
        for (delay, sequence) in delays {
            self.settle_media_load_delay(Some(delay), false, Some(sequence));
        }
        count
    }

    pub(crate) fn finish_pending_media_load_sequence_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> bool {
        let Some(pending) = self.take_pending_media_load_sequence_if_matches(media_handle, id)
        else {
            return false;
        };
        self.settle_pending_media_load_sequence(pending, true)
    }

    pub(crate) fn cancel_pending_media_load_sequence(&mut self, media_handle: DomHandle) -> bool {
        let Some(pending) = self.take_pending_media_load_sequence(media_handle) else {
            return false;
        };
        self.settle_pending_media_load_sequence(pending, true)
    }

    pub(crate) fn cancel_pending_media_load_sequence_if_matches(
        &mut self,
        media_handle: DomHandle,
        id: MediaLoadSequenceId,
    ) -> bool {
        let Some(pending) = self.take_pending_media_load_sequence_if_matches(media_handle, id)
        else {
            return false;
        };
        self.settle_pending_media_load_sequence(pending, true)
    }

    pub(crate) fn cancel_pending_media_loads_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> usize {
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        self.discard_video_playbacks_for_document(document_handle);
        self.retire_media_playback_for_document(document_handle);
        self.cancel_pending_media_load_sequences_for_document(document_handle)
    }

    pub(crate) fn cancel_pending_media_load_sequences_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> usize {
        let handles = self
            .pending_media_load_sequences
            .iter()
            .filter_map(|(handle, pending)| {
                (pending.owner_document_handle() == document_handle
                    || pending.task_document_handle == document_handle)
                    .then_some(*handle)
            })
            .collect::<Vec<_>>();
        for handle in &handles {
            if let Some(pending) = self.take_pending_media_load_sequence(*handle) {
                let _ = self.settle_pending_media_load_sequence(pending, false);
            }
        }
        let lazy_handles = self
            .lazy_media_load_candidates
            .iter()
            .copied()
            .filter(|handle| {
                self.dom_host().node(*handle).and_then(Node::owner_document)
                    == Some(document_handle)
            })
            .collect::<Vec<_>>();
        let lazy_count = lazy_handles.len();
        for handle in lazy_handles {
            self.lazy_media_load_candidates.remove(&handle);
        }
        if !handles.is_empty() || lazy_count > 0 {
            tracing::debug!(
                document = document_handle.index(),
                sequence_count = handles.len(),
                lazy_candidate_count = lazy_count,
                "retired document media lifecycle state"
            );
        }
        handles.len()
    }

    fn settle_pending_media_load_sequence(
        &mut self,
        pending: PendingMediaLoadSequence,
        queue_child_lifecycle_followup: bool,
    ) -> bool {
        self.deferred_media_loads.remove(&pending.id());
        self.retire_pending_media_text_track_gates(pending.id());
        if let Some(internal_id) = pending.network_request_id() {
            let aborted = self.abort_subresource_fetch(internal_id);
            tracing::debug!(
                sequence = pending.id().get(),
                internal_id,
                aborted,
                "cancelled media network request with lifecycle sequence"
            );
        }
        let settled = self.settle_media_load_delay(
            pending.load_delay(),
            queue_child_lifecycle_followup,
            Some(pending.id()),
        );
        if queue_child_lifecycle_followup && pending.delaying_load_event {
            self.resume_document_load_after_media(pending);
        }
        settled
    }

    fn settle_pending_child_media_load_delay(
        &mut self,
        binding: FrameDocumentMediaLoadDelayBinding,
        queue_lifecycle_followup: bool,
        sequence: Option<MediaLoadSequenceId>,
    ) -> bool {
        let settled = self
            .frame_owner_store
            .settle_child_media_load_delay(binding);
        tracing::debug!(
            owner = ?binding.owner(),
            child_handle = binding.child_handle().index(),
            media = binding.element().index(),
            sequence = sequence.map(MediaLoadSequenceId::get),
            token = ?binding.load_delay_token(),
            ?settled,
            "settled child media load-delay binding"
        );
        if settled.released() && queue_lifecycle_followup {
            let _ = self.queue_child_document_complete_lifecycle_if_ready_for_owner(
                binding.child_handle(),
                binding.owner(),
            );
        }
        settled.settled()
    }
}

fn pending_media_load_terminal_followup(
    pending: &mut PendingMediaLoadSequence,
) -> Option<PendingMediaLoadTerminalFollowup> {
    if pending.event_state != PendingMediaLoadEventState::AfterLoadStart {
        return None;
    }
    let followup = match pending.network_state {
        PendingMediaLoadNetworkState::Ready | PendingMediaLoadNetworkState::PolicySkipped => {
            PendingMediaLoadTerminalFollowup::Ready
        }
        PendingMediaLoadNetworkState::Failed => PendingMediaLoadTerminalFollowup::Failed,
        PendingMediaLoadNetworkState::Unbound
        | PendingMediaLoadNetworkState::Pending(_)
        | PendingMediaLoadNetworkState::WaitingForSource
        | PendingMediaLoadNetworkState::PreloadDeferred => {
            return None;
        }
    };
    pending.event_state = PendingMediaLoadEventState::TerminalFollowupQueued;
    Some(followup)
}
