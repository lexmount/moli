use super::{
    MediaLoadSequenceId, PageScriptHost, PendingMediaLoadEventState, PendingMediaLoadNetworkState,
    PendingMediaLoadOwner, PendingMediaLoadSequence,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::Node,
    frame_owner_model::{
        FrameDocumentMediaLoadDelayBinding, FrameDocumentTaskOwner,
        MainDocumentMediaLoadDelayBinding,
    },
};

enum PendingMediaLoadDelaySettlement {
    Main(MainDocumentMediaLoadDelayBinding),
    Child(FrameDocumentMediaLoadDelayBinding),
    None,
}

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

        let owner = if owner_document_handle == self.dom_host().document_handle() {
            let binding = self.accept_current_main_media_load_delay(media_handle)?;
            tracing::debug!(
                owner = ?binding.owner(),
                media = media_handle.index(),
                token = ?binding.load_delay_token(),
                "accepted main media load-delay binding"
            );
            PendingMediaLoadOwner::Main {
                owner: binding.owner(),
                load_delay: Some(binding),
            }
        } else {
            let child_handle =
                self.child_browsing_context_host_for_document_handle(owner_document_handle);
            match child_handle.and_then(|child_handle| {
                let snapshot = self.frame_owner_current_child_snapshot(child_handle)?;
                if snapshot.document_handle != owner_document_handle {
                    return None;
                }
                let owner = FrameDocumentTaskOwner::new(
                    snapshot.scheduler_lane_id,
                    snapshot.local_window_id,
                    snapshot.document_id,
                );
                let binding = self
                    .frame_owner_store
                    .accept_current_child_media_load_delay(child_handle, owner, media_handle)?;
                Some((child_handle, owner, binding))
            }) {
                Some((child_handle, owner, binding)) => {
                    tracing::debug!(
                        ?owner,
                        child_handle = child_handle.index(),
                        media = media_handle.index(),
                        token = ?binding.load_delay_token(),
                        "accepted child media load-delay binding"
                    );
                    PendingMediaLoadOwner::Child {
                        child_handle,
                        owner,
                        load_delay: Some(binding),
                    }
                }
                None => {
                    tracing::debug!(
                        owner_document = owner_document_handle.index(),
                        media = media_handle.index(),
                        "accepted load-neutral media sequence without a current document owner"
                    );
                    PendingMediaLoadOwner::LoadNeutral
                }
            }
        };
        let task_target = self
            .media_element_task_target(scope, media_handle)
            .and_then(|target| {
                self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
            });
        let task_document_handle = task_target.and_then(|target| {
            self.resolve_authorized_window_document_task_context(scope, target)
                .map(|resolved| resolved.document_handle)
        });
        let mut pending = PendingMediaLoadSequence::new(
            self.next_media_load_sequence_id(),
            owner_document_handle,
            owner,
        );
        pending.task_target = task_target;
        pending.task_document_handle = task_document_handle;
        if !self.insert_pending_media_load_sequence(media_handle, pending) {
            let _ = self.settle_pending_media_load_sequence(pending, true);
            return None;
        }
        Some(pending)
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
        match pending.owner() {
            PendingMediaLoadOwner::Main { owner, load_delay } => {
                self.main_document_task_owner_is_current(owner)
                    && load_delay
                        .is_none_or(|binding| self.main_media_load_delay_is_current(binding))
            }
            PendingMediaLoadOwner::Child {
                child_handle,
                owner,
                load_delay,
            } => {
                self.frame_owner_store
                    .child_document_task_owner_is_current(child_handle, owner)
                    && load_delay.is_none_or(|binding| {
                        self.frame_owner_store
                            .child_media_load_delay_is_current(binding)
                    })
            }
            PendingMediaLoadOwner::LoadNeutral => pending.task_target().is_none_or(|target| {
                self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
                    == Some(target)
            }),
        }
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
        let settlement = match self.pending_media_load_sequences.get_mut(&media_handle) {
            Some(PendingMediaLoadSequence {
                id: pending_id,
                owner: PendingMediaLoadOwner::Main { load_delay, .. },
                ..
            }) if *pending_id == id => load_delay
                .take()
                .map(PendingMediaLoadDelaySettlement::Main)
                .unwrap_or(PendingMediaLoadDelaySettlement::None),
            Some(PendingMediaLoadSequence {
                id: pending_id,
                owner: PendingMediaLoadOwner::Child { load_delay, .. },
                ..
            }) if *pending_id == id => load_delay
                .take()
                .map(PendingMediaLoadDelaySettlement::Child)
                .unwrap_or(PendingMediaLoadDelaySettlement::None),
            Some(pending) if pending.id() == id => PendingMediaLoadDelaySettlement::None,
            _ => return false,
        };
        match settlement {
            PendingMediaLoadDelaySettlement::Main(binding) => {
                let settled = self.settle_main_media_load_delay(binding);
                tracing::debug!(
                    owner = ?binding.owner(),
                    media = media_handle.index(),
                    sequence = id.get(),
                    token = ?binding.load_delay_token(),
                    ?settled,
                    "settled main media load-delay binding"
                );
                settled.settled()
            }
            PendingMediaLoadDelaySettlement::Child(binding) => {
                self.settle_pending_child_media_load_delay(binding, true, Some(id))
            }
            PendingMediaLoadDelaySettlement::None => true,
        }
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
                    || pending.task_document_handle == Some(document_handle))
                .then_some(*handle)
            })
            .collect::<Vec<_>>();
        for handle in &handles {
            // Metadata selects a resource independently of its queued load phases.
            // A ready event can reenter document.open() before its sequence retires.
            if self
                .dom_host()
                .node(*handle)
                .and_then(Node::as_element)
                .is_none_or(|element| element.media_ready_state() == 0)
            {
                self.retire_media_playback_for_element(*handle);
            }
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
        self.retire_pending_media_text_track_gates(pending.id());
        if let Some(internal_id) = pending.network_request_id() {
            let _ = self
                .browser_context_runtime
                .abort_service_worker_fetch(internal_id);
            let aborted = self.abort_subresource_fetch(internal_id);
            tracing::debug!(
                sequence = pending.id().get(),
                internal_id,
                aborted,
                "cancelled media network request with lifecycle sequence"
            );
        }
        match pending.owner() {
            PendingMediaLoadOwner::Main {
                load_delay: Some(binding),
                ..
            } => self.settle_main_media_load_delay(binding).settled(),
            PendingMediaLoadOwner::Child {
                load_delay: Some(binding),
                ..
            } => self.settle_pending_child_media_load_delay(
                binding,
                queue_child_lifecycle_followup,
                Some(pending.id()),
            ),
            PendingMediaLoadOwner::Main {
                load_delay: None, ..
            }
            | PendingMediaLoadOwner::Child {
                load_delay: None, ..
            }
            | PendingMediaLoadOwner::LoadNeutral => true,
        }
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
        PendingMediaLoadNetworkState::Unbound | PendingMediaLoadNetworkState::Pending(_) => {
            return None;
        }
    };
    pending.event_state = PendingMediaLoadEventState::TerminalFollowupQueued;
    Some(followup)
}
