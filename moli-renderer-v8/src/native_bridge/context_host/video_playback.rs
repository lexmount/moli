use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use moli_video::{
    AudioPlayback, DecodeRequest, DecodeResult, PlaybackClock, VideoFrame, VideoMetadata,
    VideoWorker,
};
use parking_lot::Mutex;

use super::media_element_events::PendingMediaElementEventPayload;
use super::{MediaLoadSequenceId, PageScriptHost, WindowDocumentTaskTarget};
use crate::document_runtime::DomHandle;
use crate::dom::native::Node;
use crate::native_bridge::element::{
    dispatch_text_control_event, queue_media_load_network_terminal_followup,
    refresh_media_active_text_track_cues,
};
use crate::page_task_queue::{
    RendererPageMediaElementEventSender, RendererPageMediaElementEventTaskId,
    RendererPageMediaElementEventTaskKind,
};

pub(super) const MAX_VIDEO_BYTES: usize = 128 * 1024 * 1024;
const MAX_QUEUED_FRAMES: usize = 2;
const PRESENTATION_TOLERANCE: f64 = 0.001;

pub(super) struct VideoPlayback {
    document: DomHandle,
    pub(super) sequence: MediaLoadSequenceId,
    pub(super) worker: Option<VideoWorker>,
    pub(super) fragment: Option<FragmentPlayback>,
    network_request: Option<u64>,
    /// Whether page scripts may read the pixels of a fetched resource. Stays
    /// false until its response is known.
    origin_clean: bool,
    metadata: Option<VideoMetadata>,
    shown: Option<VideoFrame>,
    queued: VecDeque<VideoFrame>,
    time: VideoTime,
    end: PlaybackEnd,
    seek: Option<(f64, u64)>,
    decode_task: Option<RendererPageMediaElementEventTaskId>,
    presentation: Option<VideoPresentation>,
    play_promises: Vec<v8::Global<v8::PromiseResolver>>,
    last_timeupdate: Option<Instant>,
    #[cfg(test)]
    now_for_test: Option<Instant>,
}

#[derive(Clone, Copy)]
enum VideoTime {
    Stopped(f64),
    Running(PlaybackClock),
}

impl VideoTime {
    fn origin(self) -> f64 {
        match self {
            Self::Stopped(position) => position,
            Self::Running(clock) => clock.position,
        }
    }

    fn clock(self) -> Option<PlaybackClock> {
        match self {
            Self::Stopped(_) => None,
            Self::Running(clock) => Some(clock),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaybackEnd {
    Pending,
    Drained,
    Ended,
}

struct VideoPresentation {
    task: RendererPageMediaElementEventTaskId,
    timer: tokio::task::AbortHandle,
    deadline: PresentationDeadline,
}

// Keep the clock projection stable across repeated pump calls. Appending
// buffer data can extend the limit without moving the next frame's wake.
#[derive(Clone, Copy, PartialEq)]
struct PresentationDeadline {
    anchor: Instant,
    seconds_from_anchor: f64,
}

impl PresentationDeadline {
    fn new(position: f64, clock: PlaybackClock) -> Self {
        Self {
            anchor: clock.anchor,
            seconds_from_anchor: ((position - clock.position) / clock.rate).max(0.0),
        }
    }

    fn delay_from(self, now: Instant) -> Duration {
        let elapsed = now.duration_since(self.anchor).as_secs_f64();
        Duration::from_secs_f64((self.seconds_from_anchor - elapsed).clamp(0.0, 60.0))
    }
}

pub(super) struct FragmentPlayback {
    pub(super) source: v8::Global<v8::Object>,
    pub(super) ranges: Vec<(f64, f64)>,
    pub(super) video_ranges: Vec<(f64, f64)>,
    pub(super) audio_ranges: Vec<(f64, f64)>,
    pub(super) has_video: bool,
    pub(super) audio: Option<AudioPlayback>,
    pub(super) duration: Option<f64>,
    pub(super) state: FragmentState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FragmentState {
    Waiting,
    Open,
    Ended,
}

impl FragmentPlayback {
    pub(super) fn update_ranges(&mut self) {
        self.ranges.clear();
        if self.audio.is_none() {
            self.ranges.extend_from_slice(&self.video_ranges);
        } else if !self.has_video {
            self.ranges.extend_from_slice(&self.audio_ranges);
        } else {
            let end = (self.state == FragmentState::Ended).then(|| self.end_time());
            let mut video = self.video_ranges.iter().peekable();
            let mut audio = self.audio_ranges.iter().peekable();
            let mut left = video.next();
            let mut right = audio.next();
            while let (Some(&(vs, ve)), Some(&(as_, ae))) = (left, right) {
                let ve = if video.peek().is_none() {
                    end.unwrap_or(ve)
                } else {
                    ve
                };
                let ae = if audio.peek().is_none() {
                    end.unwrap_or(ae)
                } else {
                    ae
                };
                let start = vs.max(as_);
                let end = ve.min(ae);
                if start < end {
                    self.ranges.push((start, end));
                }
                if ve <= ae {
                    left = video.next();
                } else {
                    right = audio.next();
                }
            }
        }
    }

    pub(super) fn end_time(&self) -> f64 {
        self.video_ranges
            .last()
            .map_or(0.0, |(_, end)| *end)
            .max(self.audio_ranges.last().map_or(0.0, |(_, end)| *end))
    }
}

impl VideoPlayback {
    fn new(document: DomHandle, sequence: MediaLoadSequenceId) -> Self {
        Self {
            document,
            sequence,
            worker: None,
            fragment: None,
            network_request: None,
            origin_clean: false,
            metadata: None,
            shown: None,
            queued: VecDeque::new(),
            time: VideoTime::Stopped(0.0),
            end: PlaybackEnd::Pending,
            seek: None,
            decode_task: None,
            presentation: None,
            play_promises: Vec::new(),
            last_timeupdate: None,
            #[cfg(test)]
            now_for_test: None,
        }
    }

    fn duration(&self) -> Option<f64> {
        if let Some(fragment) = &self.fragment {
            return fragment.duration;
        }
        self.metadata.and_then(|metadata| metadata.duration)
    }

    fn current_time(&self) -> f64 {
        self.current_time_at(self.now())
    }

    fn current_time_at(&self, now: Instant) -> f64 {
        match self.time {
            VideoTime::Stopped(position) => position.min(self.duration().unwrap_or(f64::INFINITY)),
            VideoTime::Running(clock) => clock.position_at(now),
        }
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.now_for_test {
            return now;
        }
        Instant::now()
    }

    fn playback_limit(&self) -> f64 {
        let mut end = self.duration().unwrap_or(f64::INFINITY);
        if let Some((_, buffered_end)) = self
            .fragment
            .as_ref()
            .and_then(|fragment| fragment.ranges.last())
        {
            end = end.min((*buffered_end).max(self.time.origin()));
        }
        end
    }

    fn decoder_waiting(&self) -> bool {
        self.fragment
            .as_ref()
            .is_some_and(|fragment| fragment.state == FragmentState::Waiting)
    }

    fn buffer_stop_deadline(&self) -> Option<f64> {
        let fragment = self.fragment.as_ref()?;
        if fragment.state == FragmentState::Ended {
            return None;
        }
        let end = self.playback_limit();
        Some(if fragment.ranges.is_empty() {
            end.min(self.time.origin())
        } else {
            end
        })
    }

    fn buffer_exhausted(&self, position: f64) -> bool {
        self.buffer_stop_deadline()
            .is_some_and(|end| position >= end)
    }

    fn presentation_deadline(&self, limit: f64) -> Option<f64> {
        let buffer_end = self.buffer_stop_deadline();
        let limit = limit.min(buffer_end.unwrap_or(limit));
        if let Some(frame) = self.queued.front() {
            return Some(frame.timestamp.min(limit));
        }
        let frame_end = || {
            self.shown.as_ref().map_or_else(
                || self.time.origin(),
                |frame| frame.timestamp + frame.duration,
            )
        };
        let deadline = if self.end == PlaybackEnd::Drained {
            Some(self.duration().unwrap_or_else(frame_end))
        } else {
            self.decoder_waiting().then(frame_end).or(buffer_end)
        };
        deadline.map(|deadline| deadline.min(limit))
    }

    fn take_due_frame(&mut self, position: f64) -> Option<VideoFrame> {
        let mut frame = None;
        let buffer_end = self.buffer_stop_deadline();
        let due = (position + PRESENTATION_TOLERANCE)
            .min(self.time.clock().map_or(f64::INFINITY, |clock| clock.limit));
        // A delayed page turn can make several frames eligible. Publish only
        // the latest one so the viewport does not repaint superseded frames.
        while self.queued.front().is_some_and(|next| {
            next.timestamp <= due && buffer_end.is_none_or(|end| next.timestamp < end)
        }) {
            frame = self.queued.pop_front();
        }
        frame
    }

    fn update_clock(&mut self, playing: bool, rate: f64) {
        self.update_clock_at(playing, rate, self.now());
    }

    fn update_clock_at(&mut self, playing: bool, rate: f64, now: Instant) {
        let limit = self.playback_limit();
        let position = self.current_time_at(now).min(limit);
        let time = if playing && rate > 0.0 {
            // The previous clock still carries the old buffered end if an
            // append has already extended the ranges. Resume from that
            // boundary if playback reached it before the append.
            let continuous = self
                .time
                .clock()
                .filter(|clock| clock.rate == rate && position < clock.limit.min(limit));
            let clock = continuous.unwrap_or(PlaybackClock {
                anchor: now,
                position,
                rate,
                limit,
            });
            VideoTime::Running(PlaybackClock { limit, ..clock })
        } else {
            VideoTime::Stopped(position)
        };
        self.set_time(time);
    }

    fn set_time(&mut self, time: VideoTime) {
        self.time = time;
        if let Some(audio) = self
            .fragment
            .as_ref()
            .and_then(|fragment| fragment.audio.as_ref())
        {
            audio.set_clock(time.clock());
        }
    }

    fn next_decode(&mut self) -> Option<(DecodeRequest, Option<u64>)> {
        if self.worker.is_none() || self.decode_task.is_some() {
            return None;
        }
        if self.metadata.is_none() {
            return (self.fragment.is_some() && !self.decoder_waiting())
                .then_some((DecodeRequest::NextFrame, None));
        }
        if let Some((position, token)) = self.seek.take() {
            return Some((DecodeRequest::Seek(position), Some(token)));
        }
        (self.time.clock().is_some()
            && self.end == PlaybackEnd::Pending
            && !self.decoder_waiting()
            && self.queued.len() < MAX_QUEUED_FRAMES)
            .then_some((DecodeRequest::NextFrame, None))
    }
}

impl Drop for VideoPlayback {
    fn drop(&mut self) {
        if let Some(audio) = self
            .fragment
            .as_ref()
            .and_then(|fragment| fragment.audio.as_ref())
        {
            audio.set_clock(None);
        }
        if let Some(presentation) = self.presentation.take() {
            presentation.timer.abort();
        }
    }
}

type VideoUpdateSlot = Arc<Mutex<Option<VideoUpdate>>>;
const UPDATE_KIND: RendererPageMediaElementEventTaskKind =
    RendererPageMediaElementEventTaskKind::VideoUpdate;

pub(super) struct PendingVideoUpdate {
    media: DomHandle,
    sequence: MediaLoadSequenceId,
    slot: VideoUpdateSlot,
}

#[derive(Clone)]
struct VideoUpdateTask {
    target: WindowDocumentTaskTarget,
    id: RendererPageMediaElementEventTaskId,
    sender: RendererPageMediaElementEventSender,
    slot: VideoUpdateSlot,
}

enum VideoUpdate {
    Decode {
        result: anyhow::Result<DecodeResult>,
        seek: Option<u64>,
    },
    Present,
}

impl VideoUpdateTask {
    fn complete(self, update: VideoUpdate) {
        *self.slot.lock() = Some(update);
        let _ = self.sender.send(self.target, self.id, UPDATE_KIND);
    }
}

impl PageScriptHost {
    pub(crate) fn register_video_load(&mut self, media: DomHandle, sequence: MediaLoadSequenceId) {
        let Some(document) = self
            .dom_host()
            .node(media)
            .filter(|node| {
                node.as_element()
                    .is_some_and(|el| el.is_html_element("video"))
            })
            .and_then(Node::owner_document)
        else {
            return;
        };
        self.video_playbacks
            .insert(media, VideoPlayback::new(document, sequence));
    }

    pub(crate) fn reset_video_playback(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        if let Some(mut video) = self.remove_video_playback(media) {
            video.set_time(VideoTime::Stopped(0.0));
            if let Some(fragment) = video.fragment.take() {
                self.detach_media_source(scope, media, fragment.source);
            }
            settle_play_promises(
                scope,
                std::mem::take(&mut video.play_promises),
                Some("AbortError"),
            );
            self.set_media_paused(media, true);
            self.set_media_seeking(media, false);
            self.set_media_current_time(media, 0.0);
            if video.shown.is_some() {
                self.note_video_frame(video.document, true);
            }
        }
    }

    pub(crate) fn reset_adopted_video(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) -> bool {
        if self.video_playbacks.contains_key(&media) && !self.manages_video(media) {
            self.reset_video_playback(scope, media);
            return true;
        }
        false
    }

    pub(crate) fn discard_video_playbacks_for_document(&mut self, document: DomHandle) {
        let media: Vec<_> = self
            .video_playbacks
            .iter()
            .filter_map(|(&media, video)| (video.document == document).then_some(media))
            .collect();
        for media in media {
            self.remove_video_playback(media);
        }
        self.retire_media_source_urls(document);
    }

    pub(super) fn discard_video_playbacks_for_teardown(&mut self) {
        // Retained document wrappers can keep the host alive past page teardown.
        self.video_playbacks.clear();
        self.media_source_urls.clear();
        self.media_element_events.discard_video_playback_events();
    }

    fn remove_video_playback(&mut self, media: DomHandle) -> Option<VideoPlayback> {
        self.cancel_video_timer(media);
        let mut video = self.video_playbacks.remove(&media)?;
        if let Some(task) = video.decode_task.take() {
            self.media_element_events.remove(task);
        }
        Some(video)
    }

    pub(super) fn discard_video_update(&mut self, update: PendingVideoUpdate) {
        if self
            .video_playbacks
            .get(&update.media)
            .is_some_and(|video| video.sequence == update.sequence)
        {
            self.remove_video_playback(update.media);
            self.cancel_pending_media_load_sequence_if_matches(update.media, update.sequence);
        }
    }

    fn prepare_video_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) -> Option<VideoUpdateTask> {
        let video = self.video_playbacks.get(&media)?;
        let slot = VideoUpdateSlot::default();
        let payload = PendingMediaElementEventPayload::VideoUpdate(PendingVideoUpdate {
            media,
            sequence: video.sequence,
            slot: slot.clone(),
        });
        let (target, id) = self.prepare_media_element_event(scope, media, UPDATE_KIND, payload)?;
        Some(VideoUpdateTask {
            target,
            id,
            sender: self.page_media_element_event_sender().clone(),
            slot,
        })
    }

    pub(crate) fn start_buffered_video(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        sequence: MediaLoadSequenceId,
        request: Option<u64>,
        len: usize,
        take_bytes: impl FnOnce() -> Bytes,
    ) -> bool {
        if !self.pending_media_load_sequence_is_current(media, sequence)
            || !self.video_playbacks.get(&media).is_some_and(|video| {
                video.sequence == sequence && video.worker.is_none() && video.decode_task.is_none()
            })
        {
            return false;
        }
        let at_limit = self.video_decoder_limit_reached();
        let Some(task) = self.prepare_video_update(scope, media) else {
            return false;
        };
        let video = self.video_playbacks.get_mut(&media).expect("video target");
        video.decode_task = Some(task.id);
        video.network_request = request;
        let open = if len > MAX_VIDEO_BYTES || at_limit {
            Err(anyhow::anyhow!("video decode resource limit exceeded"))
        } else {
            let completion = task.clone();
            VideoWorker::open(take_bytes(), move |result| {
                completion.complete(VideoUpdate::Decode { result, seek: None });
            })
        };
        match open {
            Ok(worker) => video.worker = Some(worker),
            Err(error) => task.complete(VideoUpdate::Decode {
                result: Err(error),
                seek: None,
            }),
        }
        true
    }

    pub(super) fn video_decoder_limit_reached(&self) -> bool {
        self.video_playbacks
            .values()
            .filter(|video| video.worker.is_some())
            .count()
            >= 8
    }

    pub(crate) fn video_image(&self, media: DomHandle) -> Option<Arc<moli_image::RgbaImage>> {
        self.current_video(media)?
            .shown
            .as_ref()
            .map(|frame| frame.image.clone())
    }

    pub(crate) fn set_video_origin_clean(&mut self, media: DomHandle, origin_clean: bool) {
        if let Some(video) = self.video_playbacks.get_mut(&media) {
            video.origin_clean = origin_clean;
        }
    }

    /// The frame that a canvas may draw now, and whether it keeps the canvas readable.
    pub(crate) fn video_canvas_source(
        &self,
        media: DomHandle,
    ) -> Option<(Arc<moli_image::RgbaImage>, bool)> {
        let video = self.current_video(media)?;
        // The page itself supplies the bytes of a MediaSource.
        let origin_clean = video.origin_clean || video.fragment.is_some();
        Some((self.video_image(media)?, origin_clean))
    }

    pub(crate) fn video_dimensions(&self, media: DomHandle) -> Option<(u32, u32)> {
        let video = self.current_video(media)?;
        if let Some(frame) = &video.shown {
            Some((frame.image.width, frame.image.height))
        } else {
            video
                .metadata
                .map(|metadata| (metadata.width, metadata.height))
        }
    }

    pub(crate) fn video_duration(&self, media: DomHandle) -> Option<f64> {
        self.current_video(media)?.duration()
    }

    pub(crate) fn video_buffered(&self, media: DomHandle) -> Vec<(f64, f64)> {
        let Some(video) = self.current_video(media) else {
            return Vec::new();
        };
        if let Some(fragment) = &video.fragment {
            return fragment.ranges.clone();
        }
        video
            .duration()
            .map(|duration| vec![(0.0, duration)])
            .unwrap_or_default()
    }

    pub(crate) fn video_current_time(&self, media: DomHandle) -> Option<f64> {
        self.current_video(media).map(VideoPlayback::current_time)
    }

    pub(crate) fn video_ended(&self, media: DomHandle) -> bool {
        self.current_video(media)
            .is_some_and(|video| video.end == PlaybackEnd::Ended)
    }

    pub(crate) fn manages_video(&self, media: DomHandle) -> bool {
        self.current_video(media).is_some()
    }

    pub(super) fn current_video(&self, media: DomHandle) -> Option<&VideoPlayback> {
        let video = self.video_playbacks.get(&media)?;
        (self.dom_host().node(media).and_then(Node::owner_document) == Some(video.document))
            .then_some(video)
    }

    fn note_video_frame(&self, document: DomHandle, intrinsic_changed: bool) {
        self.image_resources.bump_visual_generation();
        if intrinsic_changed {
            self.note_realtime_document_layout_input_change(document);
        } else {
            self.request_realtime_video_frame();
        }
    }

    pub(crate) fn wait_for_video_play(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        resolver: v8::Local<'_, v8::PromiseResolver>,
    ) {
        if let Some(video) = self.video_playbacks.get_mut(&media) {
            video.play_promises.push(v8::Global::new(scope, resolver));
        }
    }

    pub(crate) fn stop_video_clock(&mut self, scope: &mut v8::PinScope<'_, '_>, media: DomHandle) {
        let Some(video) = self.video_playbacks.get_mut(&media) else {
            return;
        };
        video.update_clock(false, 0.0);
        settle_play_promises(
            scope,
            std::mem::take(&mut video.play_promises),
            Some("AbortError"),
        );
        self.pump_video(scope, media);
    }

    pub(crate) fn fail_video_load(&mut self, scope: &mut v8::PinScope<'_, '_>, media: DomHandle) {
        if let Some(video) = self.video_playbacks.get_mut(&media) {
            video.update_clock(false, 0.0);
            video.worker = None;
            settle_play_promises(
                scope,
                std::mem::take(&mut video.play_promises),
                Some("NotSupportedError"),
            );
            self.set_media_paused(media, true);
        }
        self.pump_video(scope, media);
    }

    pub(crate) fn update_video_clock(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        if !self.manages_video(media) {
            return;
        }
        let Some(element) = self.dom_host().node(media).and_then(Node::as_element) else {
            return;
        };
        let playing =
            !element.media_paused() && !element.media_seeking() && element.media_ready_state() >= 2;
        let rate = element.media_playback_rate();
        self.update_video_audio_gain(media);
        let Some(video) = self.video_playbacks.get_mut(&media) else {
            return;
        };
        let now = video.now();
        let position = video.current_time_at(now);
        let awaiting_data = video.decoder_waiting()
            && video.queued.is_empty()
            && video
                .presentation_deadline(video.playback_limit())
                .is_some_and(|end| position + PRESENTATION_TOLERANCE >= end);
        video.update_clock_at(
            playing
                && video.metadata.is_some()
                && video.end != PlaybackEnd::Ended
                && !awaiting_data
                && !video.buffer_exhausted(position),
            rate,
            now,
        );
        self.pump_video(scope, media);
    }

    pub(crate) fn update_video_audio_gain(&self, media: DomHandle) {
        let Some(audio) = self
            .current_video(media)
            .and_then(|video| video.fragment.as_ref())
            .and_then(|fragment| fragment.audio.as_ref())
        else {
            return;
        };
        if let Some(element) = self.dom_host().node(media).and_then(Node::as_element) {
            audio.set_gain(if element.media_muted() {
                0.0
            } else {
                element.media_volume() as f32
            });
        }
    }

    pub(crate) fn seek_video(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        time: f64,
        token: u64,
    ) -> bool {
        if !self.manages_video(media) {
            return false;
        }
        if self
            .dom_host()
            .node(media)
            .and_then(Node::as_element)
            .and_then(|element| element.media_error_code())
            .is_some()
        {
            return false;
        }
        let video = self.video_playbacks.get_mut(&media).expect("video target");
        video.set_time(VideoTime::Stopped(time));
        video.end = PlaybackEnd::Pending;
        video.queued.clear();
        video.seek = Some((time, token));
        self.pump_video(scope, media);
        true
    }

    fn cancel_video_timer(&mut self, media: DomHandle) {
        if let Some(video) = self.video_playbacks.get_mut(&media)
            && let Some(presentation) = video.presentation.take()
        {
            presentation.timer.abort();
            self.media_element_events.remove(presentation.task);
        }
    }

    pub(super) fn pump_video(&mut self, scope: &mut v8::PinScope<'_, '_>, media: DomHandle) {
        let Some(video) = self.video_playbacks.get_mut(&media) else {
            return;
        };
        let decode = video.next_decode();
        let deadline = video
            .time
            .clock()
            .filter(|_| video.worker.is_some())
            .and_then(|clock| {
                video
                    .presentation_deadline(clock.limit)
                    .map(|position| PresentationDeadline::new(position, clock))
            });
        let pending = video.presentation.as_ref().map(|task| task.deadline);
        if deadline != pending {
            let now = video.now();
            self.cancel_video_timer(media);
            if let Some(deadline) = deadline {
                let Some(task) = self.prepare_video_update(scope, media) else {
                    return;
                };
                let id = task.id;
                let wake = tokio::time::Instant::now() + deadline.delay_from(now);
                let timer = tokio::spawn(async move {
                    if wake > tokio::time::Instant::now() {
                        tokio::time::sleep_until(wake).await;
                    }
                    task.complete(VideoUpdate::Present);
                });
                self.video_playbacks
                    .get_mut(&media)
                    .expect("video target")
                    .presentation = Some(VideoPresentation {
                    task: id,
                    timer: timer.abort_handle(),
                    deadline,
                });
            }
        }
        if let Some((request, seek)) = decode {
            self.request_video_decode(scope, media, request, seek);
        }
    }

    fn request_video_decode(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        request: DecodeRequest,
        seek: Option<u64>,
    ) {
        let Some(task) = self.prepare_video_update(scope, media) else {
            return;
        };
        let video = self.video_playbacks.get_mut(&media).expect("video target");
        debug_assert!(video.decode_task.is_none());
        video.decode_task = Some(task.id);
        let completion = task.clone();
        let result =
            video
                .worker
                .as_ref()
                .expect("video decoder")
                .request(request, move |result| {
                    completion.complete(VideoUpdate::Decode { result, seek });
                });
        if let Err(error) = result {
            task.complete(VideoUpdate::Decode {
                result: Err(error),
                seek,
            });
        }
    }
}

pub(super) fn apply_video_update(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    PendingVideoUpdate {
        media,
        sequence,
        slot,
    }: PendingVideoUpdate,
) -> bool {
    let Some(update) = slot.lock().take() else {
        return false;
    };
    let host = unsafe { &mut *host_ptr };
    if !host
        .current_video(media)
        .is_some_and(|video| video.sequence == sequence)
    {
        host.discard_video_update(PendingVideoUpdate {
            media,
            sequence,
            slot,
        });
        return false;
    }
    let video = host.video_playbacks.get_mut(&media).expect("current video");
    if matches!(update, VideoUpdate::Decode { .. }) {
        video.decode_task = None;
    }
    match update {
        VideoUpdate::Decode {
            result: Ok(DecodeResult::Waiting),
            seek,
        } => {
            if video.seek.is_none()
                && let Some(fragment) = &mut video.fragment
                && fragment.state != FragmentState::Ended
            {
                // This decode may have finished before End. The next decode
                // will run after End on the same worker and can drain it.
                fragment.state = FragmentState::Waiting;
            }
            if let Some(token) = seek {
                let _ = host.queue_media_seek_completion(scope, media, token);
            }
            host.pump_video(scope, media);
        }
        VideoUpdate::Decode { result, seek } if video.metadata.is_none() => {
            let network_request = video.network_request;
            let success = match result {
                Ok(DecodeResult::Opened {
                    metadata,
                    first_frame,
                }) => {
                    video.metadata = Some(metadata);
                    video.shown = Some(first_frame);
                    let document = video.document;
                    host.note_video_frame(document, true);
                    true
                }
                Ok(DecodeResult::Frame(_) | DecodeResult::Waiting) => false,
                Err(error) => {
                    tracing::debug!(?error, "MP4 video decoder could not open the input");
                    false
                }
            };
            debug_assert!(seek.is_none());
            let followup = if let Some(request) = network_request {
                host.complete_pending_media_load_network_request_if_matches(
                    media, sequence, request, success,
                )
            } else {
                host.complete_pending_media_load_local_resource_if_matches(media, sequence, success)
            };
            queue_media_load_network_terminal_followup(scope, host_ptr, media, sequence, followup);
            if success {
                unsafe { &mut *host_ptr }.pump_video(scope, media);
            }
        }
        VideoUpdate::Decode {
            result: Ok(DecodeResult::Frame(frame)),
            seek,
        } => {
            if let Some(token) = seek {
                if host.dom_host().media_seek_token(media) == Some(token) {
                    if let Some(frame) = frame {
                        if let Some(fragment) = &mut host
                            .video_playbacks
                            .get_mut(&media)
                            .expect("current video")
                            .fragment
                            && fragment.state != FragmentState::Ended
                        {
                            fragment.state = FragmentState::Open;
                        }
                        present_frame(host, media, frame);
                    }
                    let _ = host.queue_media_seek_completion(scope, media, token);
                }
            } else if video.seek.is_none() {
                if let Some(frame) = frame {
                    video.queued.push_back(frame);
                } else {
                    video.end = PlaybackEnd::Drained;
                }
            }
            host.pump_video(scope, media);
        }
        VideoUpdate::Decode { result, .. } => {
            if let Err(error) = result {
                tracing::debug!(?error, "H.264 video decode failed");
            }
            host.fail_video_load(scope, media);
            host.set_media_error_code(media, Some(3));
            host.set_media_seeking(media, false);
            dispatch_text_control_event(scope, host_ptr, media, "error");
        }
        VideoUpdate::Present => {
            video.presentation = None;
            present_video(scope, host_ptr, media);
        }
    }
    true
}

fn present_frame(host: &mut PageScriptHost, media: DomHandle, frame: VideoFrame) {
    let video = host.video_playbacks.get_mut(&media).expect("current video");
    let dimensions = (frame.image.width, frame.image.height);
    let resized = video
        .shown
        .as_ref()
        .is_none_or(|shown| (shown.image.width, shown.image.height) != dimensions);
    video.shown = Some(frame);
    let document = video.document;
    host.note_video_frame(document, resized);
}

fn present_video(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    media: DomHandle,
) {
    let host = unsafe { &mut *host_ptr };
    let video = host.video_playbacks.get_mut(&media).expect("current video");
    let Some(clock) = video.time.clock() else {
        return;
    };
    let now = video.now();
    let position = clock.position_at(now);
    if video
        .presentation_deadline(clock.limit)
        .is_some_and(|deadline| deadline > position + PRESENTATION_TOLERANCE)
    {
        host.pump_video(scope, media);
        return;
    }
    let frame = video.take_due_frame(position);
    // A file may decode frames beyond its declared duration. Once the last
    // reachable frame has been shown, a fixed playback limit ends playback.
    // An open MediaSource can still extend its limit on the next append.
    let at_final_limit = position >= clock.limit && video.buffer_stop_deadline().is_none();
    let ended = frame.is_none() && (video.end == PlaybackEnd::Drained || at_final_limit);
    let position = if ended {
        video.duration().unwrap_or(position).min(clock.limit)
    } else {
        position
    };
    if ended || video.buffer_exhausted(position) || (frame.is_none() && video.decoder_waiting()) {
        video.set_time(VideoTime::Stopped(position));
    }
    let timeupdate = ended
        || video
            .last_timeupdate
            .is_none_or(|last| now - last >= Duration::from_millis(250));
    if timeupdate {
        video.last_timeupdate = Some(now);
    }
    if ended {
        video.end = PlaybackEnd::Ended;
        video.queued.clear();
        if let Some(task) = video.decode_task.take() {
            host.media_element_events.remove(task);
        }
        host.set_media_paused(media, true);
    }
    if let Some(frame) = frame {
        present_frame(host, media, frame);
    }
    host.set_media_current_time(media, position);
    host.pump_video(scope, media);
    if timeupdate {
        refresh_media_active_text_track_cues(scope, host_ptr, media);
        dispatch_text_control_event(scope, host_ptr, media, "timeupdate");
    }
    if ended && unsafe { &*host_ptr }.video_ended(media) {
        dispatch_text_control_event(scope, host_ptr, media, "ended");
    }
}

pub(crate) fn start_video_if_playing(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    media: DomHandle,
) {
    let host = unsafe { &mut *host_ptr };
    let Some(element) = host.dom_host().node(media).and_then(Node::as_element) else {
        return;
    };
    if element.media_paused() || element.media_seeking() || element.media_ready_state() < 2 {
        return;
    }
    let Some(video) = host.video_playbacks.get_mut(&media) else {
        return;
    };
    if video.metadata.is_none() {
        return;
    }
    let already_playing = video.time.clock().is_some();
    settle_play_promises(scope, std::mem::take(&mut video.play_promises), None);
    host.update_video_clock(scope, media);
    if !already_playing {
        dispatch_text_control_event(scope, host_ptr, media, "playing");
    }
}

fn settle_play_promises(
    scope: &mut v8::PinScope<'_, '_>,
    promises: Vec<v8::Global<v8::PromiseResolver>>,
    error: Option<&str>,
) {
    if promises.is_empty() {
        return;
    }
    let value = if let Some(name) = error {
        crate::native_bridge::abort::dom_exception_value(
            scope,
            "Video playback was interrupted.",
            name,
        )
    } else {
        v8::undefined(scope).into()
    };
    for promise in promises {
        let promise = v8::Local::new(scope, promise);
        if error.is_some() {
            let _ = moli_v8_util::js::pending::reject(scope, promise, value);
        } else {
            let _ = moli_v8_util::js::pending::resolve(scope, promise, value);
        }
    }
}

#[cfg(test)]
mod tests;
