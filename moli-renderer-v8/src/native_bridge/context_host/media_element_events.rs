use std::collections::HashSet;

use super::window_document_tasks::WindowTaskLedger;
use super::{
    MediaLoadSequenceId, PageScriptHost, PendingMediaLoadSequence, WindowDocumentTaskTarget,
    WindowTaskTarget,
};
use crate::{
    context_bootstrap::web_audio_realtime::AudioContextTask,
    context_bootstrap::{
        WorkletRenderTask,
        web_audio_decode::{AudioDecodeJob, AudioDecodeTask},
    },
    document_runtime::DomHandle,
    native_bridge::element::MediaLoadEventPhase,
    page_task_queue::{RendererPageMediaElementEventTaskId, RendererPageMediaElementEventTaskKind},
    pending_ledger::PendingEntry,
};

pub(super) enum PendingMediaElementEventPayload {
    RateChange {
        media_handle: DomHandle,
    },
    AudioContext(AudioContextTask),
    AudioDecode(Box<AudioDecodeTask>),
    WorkletRender(Box<WorkletRenderTask>),
    Playback(super::media_playback::MediaPlaybackTask),
    VideoDecode(super::media_playback::MediaVideoDecodeTask),
    Seeking {
        media_handle: DomHandle,
    },
    SeekCompletion {
        media_handle: DomHandle,
        seek_token: u64,
    },
    LoadEventPhase {
        media_handle: DomHandle,
        sequence: MediaLoadSequenceId,
        phase: MediaLoadEventPhase,
    },
    TextTrackListEvent {
        list: v8::Global<v8::Object>,
        track: v8::Global<v8::Object>,
        event_type: String,
    },
    TextTrackSelection {
        media_handle: DomHandle,
        document_handle: DomHandle,
        document_target: WindowDocumentTaskTarget,
    },
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    VideoUpdate(super::video_playback::PendingVideoUpdate),
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    MediaSource(super::media_source_playback::MediaSourceEvent),
    RemotePlaybackAvailability(
        crate::context_bootstrap::remote_playback::RemotePlaybackAvailabilityTask,
    ),
}

type MediaElementEventEntry = PendingEntry<
    RendererPageMediaElementEventTaskKind,
    PendingMediaElementEventPayload,
    WindowTaskTarget,
>;

#[derive(Default)]
pub(super) struct MediaElementEventState {
    events: WindowTaskLedger<
        RendererPageMediaElementEventTaskId,
        RendererPageMediaElementEventTaskKind,
        PendingMediaElementEventPayload,
        WindowTaskTarget,
    >,
    text_track_selections: HashSet<(
        WindowTaskTarget,
        DomHandle,
        DomHandle,
        WindowDocumentTaskTarget,
    )>,
}

impl MediaElementEventState {
    fn insert(
        &mut self,
        target: WindowTaskTarget,
        kind: RendererPageMediaElementEventTaskKind,
        payload: PendingMediaElementEventPayload,
    ) -> Option<RendererPageMediaElementEventTaskId> {
        if let PendingMediaElementEventPayload::TextTrackSelection {
            media_handle,
            document_handle,
            document_target,
        } = &payload
            && !self.text_track_selections.insert((
                target,
                *media_handle,
                *document_handle,
                *document_target,
            ))
        {
            return None;
        }
        Some(self.events.insert(target, kind, payload))
    }

    pub(super) fn insert_with_key(
        &mut self,
        target: WindowTaskTarget,
        kind: RendererPageMediaElementEventTaskKind,
        payload: impl FnOnce(RendererPageMediaElementEventTaskId) -> PendingMediaElementEventPayload,
    ) -> RendererPageMediaElementEventTaskId {
        self.events.insert_with_key(target, kind, payload)
    }

    pub(super) fn pending(
        &self,
        task: RendererPageMediaElementEventTaskId,
    ) -> Option<&MediaElementEventEntry> {
        self.events.pending(task)
    }

    pub(super) fn remove(
        &mut self,
        task: RendererPageMediaElementEventTaskId,
    ) -> Option<MediaElementEventEntry> {
        let pending = self.events.remove(task)?;
        self.release_text_track_selection(&pending);
        Some(pending)
    }

    fn remove_exact(
        &mut self,
        task: RendererPageMediaElementEventTaskId,
        target: WindowTaskTarget,
        kind: RendererPageMediaElementEventTaskKind,
    ) -> Option<MediaElementEventEntry> {
        let pending = self.events.remove_exact(task, target, kind)?;
        self.release_text_track_selection(&pending);
        Some(pending)
    }

    fn release_text_track_selection(&mut self, pending: &MediaElementEventEntry) {
        if let PendingMediaElementEventPayload::TextTrackSelection {
            media_handle,
            document_handle,
            document_target,
        } = pending.payload()
        {
            self.text_track_selections.remove(&(
                pending.target(),
                *media_handle,
                *document_handle,
                *document_target,
            ));
        }
    }

    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    pub(super) fn discard_video_playback_events(&mut self) {
        self.events.retain(|pending| {
            !matches!(
                pending.payload(),
                PendingMediaElementEventPayload::VideoUpdate(_)
                    | PendingMediaElementEventPayload::MediaSource(_)
            )
        });
    }
}

impl PageScriptHost {
    pub(crate) fn queue_media_rate_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media_handle,
            RendererPageMediaElementEventTaskKind::RateChange,
            PendingMediaElementEventPayload::RateChange { media_handle },
        )
    }

    pub(crate) fn queue_audio_context_task(&mut self, task: AudioContextTask) -> bool {
        let identity = task.identity();
        let target = WindowTaskTarget::new(identity.dispatch_scope(), identity.owner());
        self.queue_media_element_event_for_target(
            target,
            RendererPageMediaElementEventTaskKind::AudioContext,
            PendingMediaElementEventPayload::AudioContext(task),
        )
    }

    pub(crate) fn queue_audio_decode_task(
        &mut self,
        task: AudioDecodeTask,
        job: Option<AudioDecodeJob>,
    ) {
        let identity = task.identity();
        let target = WindowTaskTarget::new(identity.dispatch_scope(), identity.owner());
        let kind = RendererPageMediaElementEventTaskKind::AudioDecode;
        let payload = PendingMediaElementEventPayload::AudioDecode(Box::new(task));
        if let Some(job) = job {
            let Some(task_id) = self.media_element_events.insert(target, kind, payload) else {
                return;
            };
            let sender = self.page_media_element_event_sender().clone();
            job.spawn(move || {
                let _ = sender.send(target, task_id, kind);
            });
        } else {
            self.queue_media_element_event_for_target(target, kind, payload);
        }
    }

    pub(crate) fn queue_worklet_render(
        &mut self,
        task: WorkletRenderTask,
        render: impl FnOnce() -> bool + Send + 'static,
    ) {
        let identity = task.identity();
        let target = WindowTaskTarget::new(identity.dispatch_scope(), identity.owner());
        let kind = RendererPageMediaElementEventTaskKind::WorkletRender;
        let Some(task_id) = self.media_element_events.insert(
            target,
            kind,
            PendingMediaElementEventPayload::WorkletRender(Box::new(task)),
        ) else {
            return;
        };
        let sender = self.page_media_element_event_sender().clone();
        let job = move || {
            if render() {
                let _ = sender.send(target, task_id, kind);
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(job);
        } else {
            std::thread::spawn(job);
        }
    }

    pub(crate) fn retire_web_audio_in_current_realm(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        crate::context_bootstrap::retire_audio_contexts_in_current_realm(scope);
        let Some(token) = scope
            .get_current_context()
            .get_slot::<super::RuntimeObservableContextToken>()
        else {
            return;
        };
        let tasks: Vec<_> = self
            .media_element_events
            .events
            .entries()
            .filter_map(|(id, entry)| match entry.payload() {
                PendingMediaElementEventPayload::AudioContext(task)
                    if task.identity().realm_token() == *token =>
                {
                    Some(id)
                }
                PendingMediaElementEventPayload::AudioDecode(task)
                    if task.identity().realm_token() == *token =>
                {
                    Some(id)
                }
                PendingMediaElementEventPayload::WorkletRender(task)
                    if task.identity().realm_token() == *token =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect();
        for id in tasks {
            if let Some(entry) = self.media_element_events.remove(id)
                && let PendingMediaElementEventPayload::AudioDecode(task) = entry.into_payload()
            {
                task.abort(scope);
            }
        }
    }

    pub(crate) fn queue_remote_playback_availability(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        callback: crate::context_bootstrap::remote_playback::RemotePlaybackAvailabilityTask,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media,
            RendererPageMediaElementEventTaskKind::RemotePlaybackAvailability,
            PendingMediaElementEventPayload::RemotePlaybackAvailability(callback),
        )
    }

    pub(crate) fn queue_media_seeking_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media_handle,
            RendererPageMediaElementEventTaskKind::Seeking,
            PendingMediaElementEventPayload::Seeking { media_handle },
        )
    }

    pub(crate) fn queue_media_seek_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
        seek_token: u64,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media_handle,
            RendererPageMediaElementEventTaskKind::SeekCompletion,
            PendingMediaElementEventPayload::SeekCompletion {
                media_handle,
                seek_token,
            },
        )
    }

    pub(crate) fn queue_media_load_event_phase(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
        sequence: MediaLoadSequenceId,
        phase: MediaLoadEventPhase,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media_handle,
            RendererPageMediaElementEventTaskKind::LoadEventPhase,
            PendingMediaElementEventPayload::LoadEventPhase {
                media_handle,
                sequence,
                phase,
            },
        )
    }

    fn media_load_event_sequence(
        &self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
        phase: MediaLoadEventPhase,
    ) -> Option<PendingMediaLoadSequence> {
        let pending = self.pending_media_load_sequence(media)?;
        let id = if phase.targets_selection() {
            pending.selection_id()
        } else {
            pending.id()
        };
        (id == sequence).then_some(pending)
    }

    pub(crate) fn current_media_load_event_sequence(
        &self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
        phase: MediaLoadEventPhase,
    ) -> Option<PendingMediaLoadSequence> {
        let pending = self.media_load_event_sequence(media, sequence, phase)?;
        self.pending_media_load_sequence_is_current(media, pending.id())
            .then_some(pending)
    }

    pub(crate) fn cancel_media_load_event_sequence(
        &mut self,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
        phase: MediaLoadEventPhase,
    ) {
        if let Some(pending) = self.media_load_event_sequence(media, sequence, phase) {
            let _ = self.cancel_pending_media_load_sequence_if_matches(media, pending.id());
        }
    }

    pub(crate) fn queue_text_track_list_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
        list: v8::Local<'_, v8::Object>,
        track: v8::Local<'_, v8::Object>,
        event_type: String,
    ) -> bool {
        self.queue_media_element_event_for_node(
            scope,
            media_handle,
            RendererPageMediaElementEventTaskKind::TextTrackListEvent,
            PendingMediaElementEventPayload::TextTrackListEvent {
                list: v8::Global::new(scope, list),
                track: v8::Global::new(scope, track),
                event_type,
            },
        )
    }

    pub(crate) fn queue_text_track_selection(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media_handle: DomHandle,
    ) -> bool {
        let Some(document_handle) = self.dom_host().owner_document_handle(media_handle) else {
            return false;
        };
        let Some(document_target) = self.window_document_task_target_for_node(scope, media_handle)
        else {
            return false;
        };
        let dispatch_scope = document_target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return false;
        };
        let target = WindowTaskTarget::new(dispatch_scope, owner);
        let kind = RendererPageMediaElementEventTaskKind::TextTrackSelection;
        if self.media_element_events.text_track_selections.contains(&(
            target,
            media_handle,
            document_handle,
            document_target,
        )) {
            return true;
        }
        self.queue_media_element_event_for_target(
            target,
            kind,
            PendingMediaElementEventPayload::TextTrackSelection {
                media_handle,
                document_handle,
                document_target,
            },
        )
    }

    pub(super) fn queue_media_element_event_for_node(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        node: DomHandle,
        kind: RendererPageMediaElementEventTaskKind,
        payload: PendingMediaElementEventPayload,
    ) -> bool {
        let Some((target, task_id)) = self.prepare_media_element_event(scope, node, kind, payload)
        else {
            return false;
        };
        self.send_prepared_media_element_event(target, task_id, kind)
    }

    pub(super) fn queue_media_element_event_for_target(
        &mut self,
        target: WindowTaskTarget,
        kind: RendererPageMediaElementEventTaskKind,
        payload: PendingMediaElementEventPayload,
    ) -> bool {
        let Some(task_id) = self.media_element_events.insert(target, kind, payload) else {
            return false;
        };
        self.send_prepared_media_element_event(target, task_id, kind)
    }

    fn send_prepared_media_element_event(
        &mut self,
        target: WindowTaskTarget,
        task_id: RendererPageMediaElementEventTaskId,
        kind: RendererPageMediaElementEventTaskKind,
    ) -> bool {
        if self
            .page_media_element_event_sender()
            .send(target, task_id, kind)
            .is_ok()
        {
            return true;
        }

        if let Some(pending) = self
            .media_element_events
            .remove_exact(task_id, target, kind)
        {
            self.retire_media_element_event_payload(pending.into_payload());
        }
        tracing::debug!(
            ?target,
            ?task_id,
            ?kind,
            "retired media-element event after stable route closure"
        );
        false
    }

    pub(super) fn prepare_media_element_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        node: DomHandle,
        kind: RendererPageMediaElementEventTaskKind,
        payload: PendingMediaElementEventPayload,
    ) -> Option<(WindowTaskTarget, RendererPageMediaElementEventTaskId)> {
        let Some(target) = self.media_element_task_target(scope, node) else {
            self.retire_media_element_event_payload(payload);
            return None;
        };
        let task_id = self.media_element_events.insert(target, kind, payload)?;
        Some((target, task_id))
    }

    pub(crate) fn current_pending_media_element_event_task(
        &self,
        task_id: RendererPageMediaElementEventTaskId,
    ) -> Option<(WindowTaskTarget, RendererPageMediaElementEventTaskKind)> {
        let pending = self.media_element_events.pending(task_id)?;
        if let PendingMediaElementEventPayload::AudioDecode(task) = pending.payload()
            && (!task.is_ready()
                || !self.window_execution_context_identity_is_current(task.identity()))
        {
            return None;
        }
        if let PendingMediaElementEventPayload::WorkletRender(task) = pending.payload()
            && (!task.is_ready()
                || !self.window_execution_context_identity_is_current(task.identity()))
        {
            return None;
        }
        if let PendingMediaElementEventPayload::Playback(task) = pending.payload()
            && !task.is_current(self)
        {
            return None;
        }
        if let PendingMediaElementEventPayload::VideoDecode(task) = pending.payload()
            && !task.is_current(self)
        {
            return None;
        }
        if let PendingMediaElementEventPayload::LoadEventPhase {
            media_handle,
            sequence,
            phase,
        } = pending.payload()
            && self
                .current_media_load_event_sequence(*media_handle, *sequence, *phase)
                .is_none()
        {
            return None;
        }
        if let PendingMediaElementEventPayload::SeekCompletion {
            media_handle,
            seek_token,
        } = pending.payload()
            && (self.dom_host().media_seek_token(*media_handle) != Some(*seek_token)
                || !self
                    .dom_host()
                    .node(*media_handle)
                    .and_then(crate::dom::native::Node::as_element)
                    .is_some_and(|element| element.media_seeking()))
        {
            return None;
        }
        if let PendingMediaElementEventPayload::TextTrackSelection {
            media_handle,
            document_handle,
            document_target,
        } = pending.payload()
            && (self.current_window_document_task_target_for_dispatch_scope(
                document_target.dispatch_scope(),
            ) != Some(*document_target)
                || self.dom_host().owner_document_handle(*media_handle) != Some(*document_handle))
        {
            return None;
        }
        self.window_execution_context_owner_is_current(
            pending.target().owner(),
            pending.target().dispatch_scope(),
        )
        .then_some((pending.target(), pending.kind()))
    }

    /// Consume one already-authorized event before dispatch. Reentrant media
    /// work therefore receives a fresh task id and a later source turn.
    pub(crate) fn apply_authorized_media_element_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        task_id: RendererPageMediaElementEventTaskId,
        target: WindowTaskTarget,
        kind: RendererPageMediaElementEventTaskKind,
    ) -> Option<bool> {
        let payload = self
            .media_element_events
            .remove_exact(task_id, target, kind)?
            .into_payload();
        let Some(resolved) = self.resolve_media_element_task_context(scope, target) else {
            self.retire_media_element_event_payload(payload);
            return Some(false);
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let dispatched = match payload {
            PendingMediaElementEventPayload::RateChange { media_handle } => {
                crate::native_bridge::element::dispatch_media_state_change(
                    scope,
                    host_ptr,
                    media_handle,
                    "ratechange",
                )
            }
            PendingMediaElementEventPayload::AudioContext(task) => task.dispatch(scope),
            PendingMediaElementEventPayload::AudioDecode(task) => task.dispatch(scope, host_ptr),
            PendingMediaElementEventPayload::WorkletRender(task) => task.dispatch(scope),
            PendingMediaElementEventPayload::Playback(task) => task.dispatch(scope, host_ptr),
            PendingMediaElementEventPayload::VideoDecode(task) => task.dispatch(scope, host_ptr),
            PendingMediaElementEventPayload::RemotePlaybackAvailability(callback) => {
                callback.invoke(scope, host_ptr)
            }
            PendingMediaElementEventPayload::Seeking { media_handle } => {
                crate::native_bridge::element::dispatch_media_seeking_event(
                    scope,
                    host_ptr,
                    media_handle,
                )
            }
            PendingMediaElementEventPayload::SeekCompletion {
                media_handle,
                seek_token,
            } => crate::native_bridge::element::dispatch_media_seek_completion(
                scope,
                host_ptr,
                media_handle,
                seek_token,
            ),
            PendingMediaElementEventPayload::LoadEventPhase {
                media_handle,
                sequence,
                phase,
            } => crate::native_bridge::element::dispatch_media_load_event_phase(
                scope,
                host_ptr,
                media_handle,
                sequence,
                phase,
            ),
            PendingMediaElementEventPayload::TextTrackListEvent {
                list,
                track,
                event_type,
            } => {
                let list = v8::Local::new(scope, &list);
                let track = v8::Local::new(scope, &track);
                crate::native_bridge::element::dispatch_text_track_list_event(
                    scope,
                    list,
                    track,
                    &event_type,
                )
            }
            PendingMediaElementEventPayload::TextTrackSelection { media_handle, .. } => {
                crate::native_bridge::element::apply_default_text_track_modes_for_media(
                    scope,
                    host_ptr,
                    media_handle,
                )
            }
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            PendingMediaElementEventPayload::VideoUpdate(update) => {
                super::video_playback::apply_video_update(scope, host_ptr, update)
            }
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            PendingMediaElementEventPayload::MediaSource(event) => {
                super::media_source_playback::apply_media_source_event(scope, host_ptr, event)
            }
        };
        dispatch_scope.restore(scope, previous_scope);
        Some(dispatched)
    }

    pub(crate) fn discard_pending_media_element_event_task(
        &mut self,
        task_id: RendererPageMediaElementEventTaskId,
    ) -> bool {
        if let Some(pending) = self.media_element_events.pending(task_id)
            && let PendingMediaElementEventPayload::AudioDecode(task) = pending.payload()
            && !task.is_ready()
            && self.window_execution_context_identity_is_current(task.identity())
        {
            return false;
        }
        if let Some(pending) = self.media_element_events.pending(task_id)
            && let PendingMediaElementEventPayload::WorkletRender(task) = pending.payload()
            && !task.is_ready()
            && self.window_execution_context_identity_is_current(task.identity())
        {
            return false;
        }
        // An early or forged envelope must not consume a decoder registration
        // whose real producer has not published a result yet.
        if let Some(pending) = self.media_element_events.pending(task_id)
            && let PendingMediaElementEventPayload::VideoDecode(task) = pending.payload()
            && task.is_pending(self)
            && !task.is_current(self)
        {
            return false;
        }
        let Some(pending) = self.media_element_events.remove(task_id) else {
            return false;
        };
        self.retire_media_element_event_payload(pending.into_payload());
        true
    }

    fn retire_media_element_event_payload(&mut self, payload: PendingMediaElementEventPayload) {
        match payload {
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            PendingMediaElementEventPayload::VideoUpdate(update) => {
                self.discard_video_update(update);
            }
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            PendingMediaElementEventPayload::MediaSource(_) => {}
            PendingMediaElementEventPayload::SeekCompletion {
                media_handle,
                seek_token,
            } if self.dom_host().media_seek_token(media_handle) == Some(seek_token) => {
                let _ = self.set_media_seeking(media_handle, false);
            }
            PendingMediaElementEventPayload::LoadEventPhase {
                media_handle,
                sequence,
                phase,
            } => {
                self.cancel_media_load_event_sequence(media_handle, sequence, phase);
            }
            PendingMediaElementEventPayload::RateChange { .. }
            | PendingMediaElementEventPayload::Seeking { .. }
            | PendingMediaElementEventPayload::AudioContext(_)
            | PendingMediaElementEventPayload::AudioDecode(_)
            | PendingMediaElementEventPayload::WorkletRender(_)
            | PendingMediaElementEventPayload::Playback(_)
            | PendingMediaElementEventPayload::VideoDecode(_)
            | PendingMediaElementEventPayload::RemotePlaybackAvailability(_)
            | PendingMediaElementEventPayload::SeekCompletion { .. }
            | PendingMediaElementEventPayload::TextTrackSelection { .. }
            | PendingMediaElementEventPayload::TextTrackListEvent { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_owner_model::LocalWindowId;
    use crate::native_bridge::context_host::{OwnerDispatchScope, WindowExecutionContextOwner};

    #[test]
    fn text_track_selections_are_coalesced_until_the_exact_event_is_removed() {
        let mut events = MediaElementEventState::default();
        let target = |owner| {
            WindowTaskTarget::new(
                OwnerDispatchScope::Top,
                WindowExecutionContextOwner::Frame(LocalWindowId(owner)),
            )
        };
        let first = target(1);
        let replacement = target(2);
        let kind = RendererPageMediaElementEventTaskKind::TextTrackSelection;
        let payload = || PendingMediaElementEventPayload::TextTrackSelection {
            media_handle: DomHandle::new(0),
            document_handle: DomHandle::new(1),
            document_target: WindowDocumentTaskTarget::new(
                crate::window_document_identity::WindowDocumentOwner::for_test(1),
                OwnerDispatchScope::Top,
            ),
        };

        let first_task = events.insert(first, kind, payload()).unwrap();
        assert!(events.insert(first, kind, payload()).is_none());
        let replacement_task = events.insert(replacement, kind, payload()).unwrap();
        assert!(events.remove_exact(first_task, replacement, kind).is_none());
        assert!(events.insert(first, kind, payload()).is_none());

        assert!(events.remove_exact(first_task, first, kind).is_some());
        let later_task = events.insert(first, kind, payload()).unwrap();
        assert_ne!(later_task, first_task);
        assert!(events.insert(replacement, kind, payload()).is_none());
        assert!(events.remove(replacement_task).is_some());
        assert!(events.insert(replacement, kind, payload()).is_some());
    }
}
