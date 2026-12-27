//! Pending play requests and playback tasks share the media element's native
//! identity. Promise realms belong to media objects; task ownership belongs to the
//! element's LocalWindow, independently of parser replacement.

use std::{
    cell::Cell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use super::{PageScriptHost, WindowTaskTarget};
use crate::{
    document_runtime::DomHandle,
    dom::native::Node,
    native_bridge::element,
    page_task_queue::{RendererPageMediaElementEventTaskId, RendererPageMediaElementEventTaskKind},
};

mod boundary;
mod clock;
mod played;
mod video;
use boundary::MediaPlaybackBoundary;
use clock::MediaPlaybackClock;
use played::MediaPlayedRanges;
pub(super) use video::MediaVideoDecodeTask;

#[derive(Clone, Copy)]
pub(crate) enum MediaPlayError {
    Abort,
    NotSupported,
    NotAllowed,
}

impl MediaPlayError {
    fn name(self) -> &'static str {
        match self {
            Self::Abort => "AbortError",
            Self::NotSupported => "NotSupportedError",
            Self::NotAllowed => "NotAllowedError",
        }
    }
}

struct PlayPromise {
    resolver: v8::Global<v8::PromiseResolver>,
    realm: v8::Global<v8::Context>,
    settled: Cell<bool>,
    queued_result: Cell<Option<Result<(), MediaPlayError>>>,
}

impl PlayPromise {
    fn settle(&self, scope: &mut v8::PinScope<'_, '_>, error: Option<MediaPlayError>) {
        if self.settled.replace(true) {
            return;
        }
        let realm = v8::Local::new(scope, &self.realm);
        let scope = &mut v8::ContextScope::new(scope, realm);
        let resolver = v8::Local::new(scope, &self.resolver);
        if let Some(error) = error {
            let value = crate::context_bootstrap::new_dom_exception_value(
                scope,
                "The media playback request could not complete.",
                error.name(),
            );
            let _ = moli_v8_util::js::pending::reject(scope, resolver, value);
        } else {
            let undefined = v8::undefined(scope);
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, undefined.into());
        }
    }
}

struct PlaybackElementState {
    document: DomHandle,
    target: Option<WindowTaskTarget>,
    task_document: Option<DomHandle>,
    epoch: u64,
    can_autoplay: bool,
    show_poster: bool,
    text_track_position: Option<TextTrackPosition>,
    pending_text_track_change: Weak<()>,
    pending: Vec<Rc<PlayPromise>>,
    outstanding: Vec<Weak<PlayPromise>>,
    selection: Option<u64>,
    duration: Option<f64>,
    boundary_queued: Option<MediaPlaybackBoundary>,
    played: MediaPlayedRanges,
    clock: Option<MediaPlaybackClock>,
    video: Option<video::VideoElementResource>,
}

impl PlaybackElementState {
    fn new(document: DomHandle, epoch: u64) -> Self {
        Self {
            document,
            target: None,
            task_document: None,
            epoch,
            can_autoplay: true,
            show_poster: true,
            text_track_position: None,
            pending_text_track_change: Weak::new(),
            pending: Vec::new(),
            outstanding: Vec::new(),
            selection: None,
            duration: None,
            boundary_queued: None,
            played: MediaPlayedRanges::default(),
            clock: None,
            video: None,
        }
    }
}

#[derive(Clone, Copy)]
struct TextTrackPosition {
    seconds: f64,
    reached_during_playback: bool,
}

#[derive(Default)]
pub(super) struct MediaPlaybackState {
    elements: HashMap<DomHandle, PlaybackElementState>,
    stable_work: HashMap<u64, StableWork>,
    next_stable_id: u64,
    video_decode_budget: super::decode_budget::SharedDecodeBudget,
}

#[derive(Clone, Copy)]
enum StableOperation {
    Select { explicit: bool },
    PauseIfRemoved,
}

struct StableWork {
    media: DomHandle,
    document: DomHandle,
    task_document: DomHandle,
    target: WindowTaskTarget,
    epoch: u64,
    operation: StableOperation,
}

enum PlaybackOperation {
    ClockTick(RendererPageMediaElementEventTaskId),
    Boundary(MediaPlaybackBoundary),
    Abort,
    Emptied,
    TimeUpdate,
    DownloadProgress,
    DownloadSuspend,
    VolumeChange,
    TextTrackEvent {
        target: v8::Global<v8::Object>,
        name: &'static str,
        track_element: Option<DomHandle>,
        pending_change: Option<Rc<()>>,
    },
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    VideoEnded,
    Play,
    Waiting,
    Playing,
    Resolve,
    Pause,
    Seeked,
    Reject(MediaPlayError),
}

pub(crate) struct MediaPlaybackTask {
    media: DomHandle,
    document: DomHandle,
    epoch: u64,
    operation: PlaybackOperation,
    promises: Vec<Rc<PlayPromise>>,
}

impl PageScriptHost {
    pub(crate) fn begin_media_resource(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        sequence: super::MediaLoadSequenceId,
        response: &mut crate::protocol_types::NavigationResponse,
        origin_clean: bool,
        network_id: Option<u64>,
    ) -> Result<bool, String> {
        if moli_web_mime::extract_response_mime_type(&response.headers)
            .is_some_and(|mime| mime.type_() == "text")
            && moli_web_mime::sniff_audio_video_mime_type(response.body_bytes()).is_none()
        {
            return Err("response does not contain audio or video data".to_owned());
        }
        self.mark_media_resource_fetched(media, sequence);
        let container = self
            .dom_host()
            .is_html_element_named(media, "video")
            .then(|| moli_media::software_video_container(response.body_bytes()))
            .flatten();
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        if self.pending_media_load_sequence_is_current(media, sequence) && self.manages_video(media)
        {
            if container.is_none() && crate::network_host::is_mp4_video_response(response) {
                return self
                    .start_buffered_video(
                        scope,
                        media,
                        sequence,
                        network_id,
                        response.body_bytes().len(),
                        || bytes::Bytes::from(response.take_body_bytes()),
                    )
                    .then_some(true)
                    .ok_or(moli_media::VideoError::Cancelled.to_string());
            }
            self.reset_video_playback(scope, media);
        }
        let bytes = response.body_bytes();
        if let Some(container) = container {
            self.begin_media_video_resource(
                scope,
                media,
                sequence,
                (container, bytes),
                origin_clean,
                network_id,
            )
            .map_err(|error| error.to_string())?;
            return Ok(true);
        }
        let duration = moli_media::ogg_vorbis_duration(bytes).map_err(|error| error.to_string())?;
        self.media_playback_state_for(media)
            .ok_or_else(|| "media resource owner is unavailable".to_owned())?
            .duration = duration;
        Ok(false)
    }

    pub(crate) fn media_duration(&self, media: DomHandle) -> Option<f64> {
        let node = self.dom_host().node(media)?;
        if node.as_element()?.media_ready_state() < 1 {
            return None;
        }
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        if let Some(duration) = self.video_duration(media) {
            return Some(duration);
        }
        let state = self.media_playback.elements.get(&media)?;
        if Some(state.document) != node.owner_document() {
            return None;
        }
        Some(state.duration.unwrap_or(f64::INFINITY))
    }

    pub(crate) fn media_show_poster(&self, media: DomHandle) -> bool {
        self.media_playback
            .elements
            .get(&media)
            .is_none_or(|state| state.show_poster)
    }

    pub(crate) fn hide_media_poster(&mut self, media: DomHandle) {
        if let Some(state) = self.media_playback_state_for(media) {
            state.show_poster = false;
        }
    }

    pub(crate) fn reset_media_text_track_position(&mut self, media: DomHandle) {
        if let Some(state) = self.media_playback.elements.get_mut(&media) {
            state.text_track_position = None;
        }
    }

    pub(crate) fn sample_media_text_track_position(
        &mut self,
        media: DomHandle,
        seconds: f64,
        advancing: bool,
    ) -> Option<(f64, bool)> {
        let state = self.media_playback.elements.get_mut(&media)?;
        let previous = state.text_track_position;
        if previous.is_none_or(|position| position.seconds != seconds) {
            state.text_track_position = Some(TextTrackPosition {
                seconds,
                reached_during_playback: advancing,
            });
        }
        // A zero-length cue at the starting position can be missed on the
        // first advance. A later advance from that same boundary must not
        // send its events again.
        previous
            .filter(|position| advancing && position.seconds < seconds)
            .map(|position| (position.seconds, !position.reached_during_playback))
    }

    fn media_playback_state_for(&mut self, media: DomHandle) -> Option<&mut PlaybackElementState> {
        let document = self.dom_host().node(media)?.owner_document()?;
        if self
            .media_playback
            .elements
            .get(&media)
            .is_some_and(|state| state.document != document)
        {
            self.stop_media_clock(media);
            self.cancel_media_video_resource(media);
        }
        let entry = self
            .media_playback
            .elements
            .entry(media)
            .or_insert_with(|| PlaybackElementState::new(document, 1));
        if entry.document != document {
            *entry = PlaybackElementState::new(
                document,
                entry.epoch.checked_add(1).expect("media epoch overflow"),
            );
        }
        Some(entry)
    }

    fn playback_is_current(&self, media: DomHandle, document: DomHandle, epoch: u64) -> bool {
        self.media_playback
            .elements
            .get(&media)
            .is_some_and(|state| state.document == document && state.epoch == epoch)
            && self
                .dom_host()
                .node(media)
                .and_then(crate::dom::native::Node::owner_document)
                == Some(document)
    }

    pub(crate) fn reset_media_after_document_move(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        let document = self
            .dom_host()
            .node(media)
            .and_then(crate::dom::native::Node::owner_document);
        let moved = self
            .pending_media_load_sequence(media)
            .is_some_and(|load| Some(load.owner_document_handle()) != document)
            || self
                .media_playback
                .elements
                .get(&media)
                .is_some_and(|state| Some(state.document) != document);
        if moved {
            self.reset_media_playback_for_load(scope, media);
            let _ = self.cancel_pending_media_load_sequence(media);
            // Selection restarts in the new Document with the same playback intent.
            let _ = self.set_media_error_code(media, None);
            let _ = self.set_media_ready_state(media, 0);
            let _ = self.set_media_network_state(media, 0);
            let _ = self.set_media_current_time(media, 0.0);
            let _ = self.set_media_seeking(media, false);
        }
    }

    pub(crate) fn reset_media_playback_for_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        let poster_was_hidden = !self.media_show_poster(media);
        self.clear_presented_video_frame(media);
        self.stop_media_clock(media);
        self.cancel_media_video_resource(media);
        let _ = self.dom_host_mut().advance_media_seek_token(media);
        let promises = self
            .media_playback
            .elements
            .get_mut(&media)
            .map(|state| {
                state
                    .outstanding
                    .drain(..)
                    .filter_map(|value| value.upgrade())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let Some(state) = self.media_playback_state_for(media) else {
            return;
        };
        state.pending.clear();
        state.selection = None;
        state.duration = None;
        state.boundary_queued = None;
        state.played.clear();
        state.video = None;
        state.can_autoplay = true;
        state.show_poster = true;
        state.text_track_position = None;
        state.pending_text_track_change = Weak::new();
        state.epoch = state.epoch.checked_add(1).expect("media epoch overflow");
        if poster_was_hidden {
            element::refresh_media_active_text_track_cues(scope, self, media);
        }
        for promise in promises {
            // Complete settlements already queued by play or pause before
            // discarding their tasks. Requests still pending receive AbortError.
            let result = promise
                .queued_result
                .get()
                .unwrap_or(Err(MediaPlayError::Abort));
            promise.settle(scope, result.err());
        }
    }

    pub(crate) fn reset_media_element_for_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        let Some(element) = self.dom_host().node(media).and_then(Node::as_element) else {
            return;
        };
        let default_rate = element.media_default_playback_rate();
        let network_state = element.media_network_state();
        let position = element.media_current_time();
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        let position = self.video_current_time(media).unwrap_or(position);
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        self.reset_video_playback(scope, media);
        self.reset_media_playback_for_load(scope, media);
        let _ = self.cancel_pending_media_load_sequence(media);
        // Resource selection updates currentSrc after resolving a new source.
        let _ = self.set_media_error_code(media, None);
        let _ = self.set_media_paused(media, true);
        let _ = self.set_media_current_time(media, 0.0);
        let _ = self.set_media_seeking(media, false);
        let _ = self.set_media_ready_state(media, 0);
        let _ = self.set_media_network_state(media, 0);
        if matches!(network_state, 1 | 2) {
            self.queue_playback(scope, media, PlaybackOperation::Abort, Vec::new());
        }
        if network_state != 0 {
            self.queue_playback(scope, media, PlaybackOperation::Emptied, Vec::new());
            if position != 0.0 {
                self.queue_playback(scope, media, PlaybackOperation::TimeUpdate, Vec::new());
            }
        }
        if self.set_media_playback_rate(media, default_rate) {
            self.queue_media_rate_change(scope, media);
        }
    }

    pub(crate) fn retire_media_playback_for_document(&mut self, document: DomHandle) {
        self.retire_video_frame_callbacks_for_document(document);
        let clocks = self
            .media_playback
            .elements
            .iter()
            .filter_map(|(media, state)| {
                (state.document == document || state.task_document == Some(document))
                    .then_some(*media)
            })
            .collect::<Vec<_>>();
        for media in clocks {
            self.stop_media_clock(media);
            self.cancel_media_video_resource(media);
        }
        self.media_playback
            .elements
            .retain(|_, state| state.document != document && state.task_document != Some(document));
        self.media_playback
            .stable_work
            .retain(|_, work| work.document != document && work.task_document != document);
    }

    pub(crate) fn bind_media_playback_global<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        media: DomHandle,
        receiver: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.reset_media_after_document_move(scope, media);
        let target = match self.owner_dispatch_scope_for_node(media) {
            Some(dispatch_scope) => self.current_media_window_task_target(dispatch_scope),
            None => {
                // A windowless Document is not an active browsing context, but its
                // platform objects still have a relevant global for event tasks.
                let Some(context) = receiver.get_creation_context(scope) else {
                    return false;
                };
                let scope = &mut v8::ContextScope::new(scope, context);
                self.current_runtime_window_execution_context_identity(scope)
                    .map(|identity| {
                        WindowTaskTarget::new(identity.dispatch_scope(), identity.owner())
                    })
            }
        };
        let Some(target) = target else {
            return false;
        };
        let Some(resolved) = self.resolve_media_element_task_context(scope, target) else {
            return false;
        };
        let Some(state) = self.media_playback_state_for(media) else {
            return false;
        };
        state.target = Some(target);
        state.task_document = Some(resolved.document_handle);
        true
    }

    pub(super) fn current_media_window_task_target(
        &self,
        dispatch_scope: super::OwnerDispatchScope,
    ) -> Option<WindowTaskTarget> {
        Some(WindowTaskTarget::new(
            dispatch_scope,
            self.current_window_execution_context_owner(dispatch_scope)?,
        ))
    }

    pub(super) fn resolve_media_element_task_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowTaskTarget,
    ) -> Option<super::window_document_tasks::ResolvedWindowDocumentTaskContext<'s>> {
        if !self.window_execution_context_owner_is_current(target.owner(), target.dispatch_scope())
        {
            return None;
        }
        let document_target =
            self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())?;
        self.resolve_authorized_window_document_task_context(scope, document_target)
    }

    pub(super) fn media_element_task_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) -> Option<WindowTaskTarget> {
        if let Some(dispatch_scope) = self.owner_dispatch_scope_for_node(media) {
            return self.current_media_window_task_target(dispatch_scope);
        }
        if let Some(target) = self
            .media_playback
            .elements
            .get(&media)
            .and_then(|state| state.target)
        {
            return Some(target);
        }
        let context =
            crate::native_bridge::node_owner_document_relevant_context(scope, self, media)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        self.current_runtime_window_execution_context_identity(scope)
            .map(|identity| WindowTaskTarget::new(identity.dispatch_scope(), identity.owner()))
    }

    fn queue_playback(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        operation: PlaybackOperation,
        promises: Vec<Rc<PlayPromise>>,
    ) {
        let kind = if matches!(operation, PlaybackOperation::VolumeChange) {
            RendererPageMediaElementEventTaskKind::VolumeChange
        } else {
            RendererPageMediaElementEventTaskKind::Playback
        };
        let Some(task) = self.capture_media_playback_task(media, operation, promises) else {
            return;
        };
        let target = self.media_element_task_target(scope, media);
        if let Some(target) = target {
            let _ = self.queue_media_element_event_for_target(
                target,
                kind,
                super::media_element_events::PendingMediaElementEventPayload::Playback(task),
            );
        }
    }

    fn capture_media_playback_task(
        &mut self,
        media: DomHandle,
        operation: PlaybackOperation,
        promises: Vec<Rc<PlayPromise>>,
    ) -> Option<MediaPlaybackTask> {
        let result = match operation {
            PlaybackOperation::Playing | PlaybackOperation::Resolve => Some(Ok(())),
            PlaybackOperation::Pause => Some(Err(MediaPlayError::Abort)),
            PlaybackOperation::Reject(error) => Some(Err(error)),
            _ => None,
        };
        for promise in &promises {
            promise.queued_result.set(result);
        }
        let state = self.media_playback_state_for(media)?;
        Some(MediaPlaybackTask {
            media,
            document: state.document,
            epoch: state.epoch,
            operation,
            promises,
        })
    }

    pub(crate) fn request_media_play<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        host: *mut Self,
        media: DomHandle,
        resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
    ) {
        // Only play() exposes a promise. A declarative command can start the
        // same playback steps without creating an unobserved rejection.
        let request = resolver.map(|resolver| {
            Rc::new(PlayPromise {
                resolver: v8::Global::new(scope, resolver),
                realm: v8::Global::new(scope, scope.get_current_context()),
                settled: Cell::new(false),
                queued_result: Cell::new(None),
            })
        });
        let (document, epoch) = {
            let runtime = unsafe { &mut *host };
            if runtime
                .media_playback
                .elements
                .get(&media)
                .and_then(|state| state.target)
                .is_none()
            {
                if let Some(request) = request {
                    request.settle(scope, Some(MediaPlayError::NotAllowed));
                }
                return;
            }
            if runtime
                .dom_host()
                .node(media)
                .and_then(crate::dom::native::Node::as_element)
                .is_some_and(|element| element.media_error_code() == Some(4))
            {
                if let Some(request) = request {
                    request.settle(scope, Some(MediaPlayError::NotSupported));
                }
                return;
            }
            let Some(state) = runtime.media_playback_state_for(media) else {
                return;
            };
            if let Some(request) = &request {
                state.outstanding.retain(|value| value.strong_count() > 0);
                state.outstanding.push(Rc::downgrade(request));
                state.pending.push(request.clone());
            }
            state.can_autoplay = false;
            let identity = (state.document, state.epoch);
            element::queue_media_load_for_explicit_request(scope, runtime, media);
            identity
        };
        Self::rewind_media_for_play(scope, host, media);
        if request
            .as_ref()
            .is_some_and(|request| request.settled.get())
            || !unsafe { &*host }.playback_is_current(media, document, epoch)
        {
            return;
        }
        let runtime = unsafe { &mut *host };
        let changed = runtime.set_media_paused(media, false);
        runtime.hide_media_poster(media);
        let ready = runtime
            .dom_host()
            .node(media)
            .and_then(crate::dom::native::Node::as_element)
            .map_or(0, |element| element.media_ready_state());
        if changed {
            runtime.queue_playback(scope, media, PlaybackOperation::Play, Vec::new());
            if ready < 3 {
                runtime.queue_playback(scope, media, PlaybackOperation::Waiting, Vec::new());
            } else {
                runtime.notify_media_playing(scope, media);
            }
        } else if ready >= 3 {
            let promises = runtime.take_media_play_promises(media);
            runtime.queue_playback(scope, media, PlaybackOperation::Resolve, promises);
        }
    }

    fn take_media_play_promises(&mut self, media: DomHandle) -> Vec<Rc<PlayPromise>> {
        self.media_playback
            .elements
            .get_mut(&media)
            .map(|state| std::mem::take(&mut state.pending))
            .unwrap_or_default()
    }

    pub(crate) fn pause_media_playback(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) -> bool {
        if let Some(state) = self.media_playback_state_for(media) {
            state.can_autoplay = false;
        }
        if !self.set_media_paused(media, true) {
            return false;
        }
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        self.stop_video_clock(media);
        let promises = self.take_media_play_promises(media);
        self.queue_playback(scope, media, PlaybackOperation::Pause, promises);
        true
    }

    pub(crate) fn queue_text_track_event<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        media: DomHandle,
        target: v8::Local<'s, v8::Object>,
        name: &'static str,
        track_element: Option<DomHandle>,
    ) {
        let target = v8::Global::new(scope, target);
        self.queue_playback(
            scope,
            media,
            PlaybackOperation::TextTrackEvent {
                target,
                name,
                track_element,
                pending_change: None,
            },
            Vec::new(),
        );
    }

    pub(crate) fn queue_text_track_list_change<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        media: DomHandle,
        list: v8::Local<'s, v8::Object>,
    ) {
        let Some(state) = self.media_playback_state_for(media) else {
            return;
        };
        if state.pending_text_track_change.strong_count() != 0 {
            return;
        }
        // The task keeps the notification pending until dispatch or cancellation.
        let pending = Rc::new(());
        state.pending_text_track_change = Rc::downgrade(&pending);
        let target = v8::Global::new(scope, list);
        self.queue_playback(
            scope,
            media,
            PlaybackOperation::TextTrackEvent {
                target,
                name: "change",
                track_element: None,
                pending_change: Some(pending),
            },
            Vec::new(),
        );
    }

    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    pub(super) fn queue_video_ended(&mut self, scope: &mut v8::PinScope<'_, '_>, media: DomHandle) {
        self.queue_playback(scope, media, PlaybackOperation::VideoEnded, Vec::new());
    }

    pub(crate) fn queue_media_download_complete(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        self.queue_playback(
            scope,
            media,
            PlaybackOperation::DownloadProgress,
            Vec::new(),
        );
        self.queue_playback(scope, media, PlaybackOperation::DownloadSuspend, Vec::new());
    }

    pub(crate) fn queue_media_seeked(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        self.queue_playback(scope, media, PlaybackOperation::Seeked, Vec::new());
    }

    pub(crate) fn queue_media_volume_change<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        media: DomHandle,
        receiver: v8::Local<'s, v8::Object>,
    ) {
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        self.update_video_audio_gain(media);
        if self.bind_media_playback_global(scope, media, receiver) {
            self.queue_playback(scope, media, PlaybackOperation::VolumeChange, Vec::new());
        }
    }

    pub(crate) fn notify_media_playing(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        let Some(element) = self
            .dom_host()
            .node(media)
            .and_then(crate::dom::native::Node::as_element)
        else {
            return;
        };
        if self.media_ended(media) || element.media_paused() {
            return;
        }
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        let uses_decoder_clock = self.manages_video(media);
        #[cfg(not(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        )))]
        let uses_decoder_clock = false;
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        if uses_decoder_clock {
            if element.media_seeking() {
                return;
            }
            self.update_video_clock(scope, media);
        }
        if self.media_show_poster(media) {
            self.hide_media_poster(media);
            element::refresh_media_active_text_track_cues(scope, self, media);
        }
        if !uses_decoder_clock {
            self.start_media_clock(media);
        }
        let promises = self.take_media_play_promises(media);
        self.queue_playback(scope, media, PlaybackOperation::Playing, promises);
    }

    pub(crate) fn capture_media_play_failure(
        &mut self,
        media: DomHandle,
    ) -> Option<MediaPlaybackTask> {
        let promises = self.take_media_play_promises(media);
        self.capture_media_playback_task(
            media,
            PlaybackOperation::Reject(MediaPlayError::NotSupported),
            promises,
        )
    }

    pub(crate) fn start_media_autoplay(
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut Self,
        media: DomHandle,
    ) {
        let identity = {
            let runtime = unsafe { &mut *host };
            let Some(state) = runtime.media_playback_state_for(media) else {
                return;
            };
            if !state.can_autoplay {
                return;
            }
            (state.document, state.epoch)
        };
        let eligible = unsafe { &*host }
            .dom_host()
            .node(media)
            .and_then(crate::dom::native::Node::as_element)
            .is_some_and(|element| {
                element.media_paused() && element.attribute("autoplay").is_some()
            });
        if !eligible {
            return;
        }
        Self::rewind_media_for_play(scope, host, media);
        let runtime = unsafe { &mut *host };
        if runtime.playback_is_current(media, identity.0, identity.1)
            && runtime.set_media_paused(media, false)
        {
            runtime.queue_playback(scope, media, PlaybackOperation::Play, Vec::new());
            runtime.notify_media_playing(scope, media);
        }
    }

    pub(crate) fn schedule_media_selection(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        explicit: bool,
    ) {
        if let Some(token) = self
            .media_playback_state_for(media)
            .and_then(|state| state.selection)
            && let Some(work) = self.media_playback.stable_work.get_mut(&token)
        {
            if let StableOperation::Select { explicit: previous } = &mut work.operation {
                *previous |= explicit;
            }
            return;
        }
        let token =
            self.queue_media_stable_work(scope, media, StableOperation::Select { explicit });
        if let Some(state) = self.media_playback.elements.get_mut(&media) {
            state.selection = token;
        }
    }

    pub(crate) fn schedule_media_pause_if_removed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        let _ = self.queue_media_stable_work(scope, media, StableOperation::PauseIfRemoved);
    }

    fn queue_media_stable_work(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        operation: StableOperation,
    ) -> Option<u64> {
        let target = self.media_element_task_target(scope, media)?;
        let resolved = self.resolve_media_element_task_context(scope, target)?;
        let task_document = resolved.document_handle;
        let state = self.media_playback_state_for(media)?;
        state.target = Some(target);
        state.task_document = Some(task_document);
        let (document, epoch) = (state.document, state.epoch);
        self.media_playback.next_stable_id = self
            .media_playback
            .next_stable_id
            .checked_add(1)
            .expect("media stable work id overflow");
        let token = self.media_playback.next_stable_id;
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let data = v8::BigInt::new_from_u64(scope, token);
        let callback = v8::Function::builder(media_stable_work_callback)
            .data(data.into())
            .build(scope)?;
        self.media_playback.stable_work.insert(
            token,
            StableWork {
                media,
                document,
                task_document,
                target,
                epoch,
                operation,
            },
        );
        scope.enqueue_microtask(callback);
        Some(token)
    }

    fn apply_media_stable_work(&mut self, scope: &mut v8::PinScope<'_, '_>, token: u64) {
        let Some(work) = self.media_playback.stable_work.remove(&token) else {
            return;
        };
        if !self.playback_is_current(work.media, work.document, work.epoch)
            || self.current_media_window_task_target(work.target.dispatch_scope())
                != Some(work.target)
        {
            return;
        }
        match work.operation {
            StableOperation::Select { explicit } => {
                let state = self
                    .media_playback
                    .elements
                    .get_mut(&work.media)
                    .expect("current media state");
                if state.selection != Some(token) {
                    return;
                }
                state.selection = None;
                element::apply_media_resource_selection(scope, self, work.media, explicit);
            }
            StableOperation::PauseIfRemoved => {
                if self
                    .dom_host()
                    .node(work.media)
                    .is_some_and(|node| !node.is_connected())
                    && self.pause_media_playback(scope, work.media)
                {
                    element::advance_media_text_track_cues(scope, self, work.media);
                }
            }
        }
    }
}

impl MediaPlaybackTask {
    pub(super) fn is_current(&self, host: &PageScriptHost) -> bool {
        host.playback_is_current(self.media, self.document, self.epoch)
            && match self.operation {
                PlaybackOperation::ClockTick(task_id) => host
                    .media_playback
                    .elements
                    .get(&self.media)
                    .and_then(|state| state.clock.as_ref())
                    .is_some_and(|clock| clock.is_current_tick(task_id)),
                _ => true,
            }
    }

    pub(crate) fn dispatch(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
    ) -> bool {
        if !unsafe { &*host }.playback_is_current(self.media, self.document, self.epoch) {
            return false;
        }
        let error = match self.operation {
            PlaybackOperation::ClockTick(task_id) => {
                return clock::dispatch_media_clock_tick(scope, host, self.media, task_id);
            }
            PlaybackOperation::Boundary(boundary) => {
                return boundary::dispatch_media_boundary(
                    scope,
                    host,
                    self.media,
                    self.document,
                    self.epoch,
                    boundary,
                );
            }
            PlaybackOperation::Abort => {
                fire(scope, host, self.media, "abort");
                None
            }
            PlaybackOperation::Emptied => {
                fire(scope, host, self.media, "emptied");
                None
            }
            PlaybackOperation::TimeUpdate => {
                fire(scope, host, self.media, "timeupdate");
                None
            }
            PlaybackOperation::DownloadProgress => {
                fire(scope, host, self.media, "progress");
                None
            }
            PlaybackOperation::DownloadSuspend => {
                let _ = unsafe { &mut *host }.set_media_network_state(self.media, 1);
                fire(scope, host, self.media, "suspend");
                None
            }
            PlaybackOperation::VolumeChange => {
                fire(scope, host, self.media, "volumechange");
                None
            }
            PlaybackOperation::TextTrackEvent {
                target,
                name,
                track_element,
                pending_change,
            } => {
                drop(pending_change);
                let target = v8::Local::new(scope, &target);
                if let Some(context) = target.get_creation_context(scope) {
                    let scope = &mut v8::ContextScope::new(scope, context);
                    if let Some(event) =
                        element::construct_simple_event(scope, name, false, false, false)
                    {
                        crate::context_bootstrap::dispatch_simple_event_target_event(
                            scope, target, name, event,
                        );
                    }
                }
                if let Some(track) = track_element
                    && unsafe { &*host }.playback_is_current(self.media, self.document, self.epoch)
                    && let Some(event) = element::construct_simple_event_for_target(
                        scope, host, track, name, false, false, false,
                    )
                {
                    let _ = element::dispatch_public_event(scope, host, track, event);
                }
                None
            }
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            PlaybackOperation::VideoEnded => {
                if unsafe { &*host }.video_ended(self.media) {
                    fire(scope, host, self.media, "ended");
                }
                None
            }
            PlaybackOperation::Play => {
                fire(scope, host, self.media, "play");
                None
            }
            PlaybackOperation::Waiting => {
                fire(scope, host, self.media, "waiting");
                None
            }
            PlaybackOperation::Playing => {
                fire(scope, host, self.media, "playing");
                None
            }
            PlaybackOperation::Resolve => None,
            PlaybackOperation::Seeked => {
                fire(scope, host, self.media, "seeked");
                None
            }
            PlaybackOperation::Pause => {
                fire(scope, host, self.media, "timeupdate");
                if !unsafe { &*host }.playback_is_current(self.media, self.document, self.epoch) {
                    return true;
                }
                fire(scope, host, self.media, "pause");
                Some(MediaPlayError::Abort)
            }
            PlaybackOperation::Reject(error) => Some(error),
        };
        if unsafe { &*host }.playback_is_current(self.media, self.document, self.epoch) {
            for promise in self.promises {
                promise.settle(scope, error);
            }
        }
        true
    }
}

fn fire(scope: &mut v8::PinScope<'_, '_>, host: *mut PageScriptHost, media: DomHandle, name: &str) {
    if let Some(event) = element::construct_simple_event(scope, name, false, false, false) {
        let _ = element::dispatch_public_event(scope, host, media, event);
    }
}

fn media_stable_work_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(token) = v8::Local::<v8::BigInt>::try_from(args.data()) else {
        return;
    };
    let (token, lossless) = token.u64_value();
    if !lossless {
        return;
    }
    if let Some(host) = crate::util::context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host }.apply_media_stable_work(scope, token);
    }
}
