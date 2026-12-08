use super::*;
use crate::network::{ResourceRequestClient, ResourceRequestClientOwner};
use crate::runtime::PageVmTaskExecutorTestHarness;
use base64::Engine as _;
use std::{cell::RefCell, rc::Rc};

struct MediaFixture {
    vm: PageVmTaskExecutorTestHarness,
    loader: ResourceRequestClientOwner,
    host: Rc<RefCell<PageScriptHost>>,
    media: DomHandle,
    anchor: Instant,
}

impl MediaFixture {
    async fn new() -> Self {
        let video = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
            "../../../../../multi-media/moli-video/tests/fixtures/primary-colors-fragmented.mp4"
        ));
        Self::load(&format!(
            r#"
            const videoBytes = '{video}';
            globalThis.source = new MediaSource();
            const url = URL.createObjectURL(source);
            source.addEventListener('sourceopen', () => {{
                URL.revokeObjectURL(url);
                globalThis.picture = source.addSourceBuffer('video/mp4; codecs="avc1.64000a"');
                globalThis.appendPicture = offset => {{
                    picture.timestampOffset = offset;
                    picture.appendBuffer(Uint8Array.from(atob(videoBytes), byte => byte.charCodeAt(0)));
                }};
                appendPicture(0);
            }}, {{once: true}});
            video.src = url;
            "#
        ))
        .await
    }

    async fn load(source_script: &str) -> Self {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = PageVmTaskExecutorTestHarness::new(
            url::Url::parse("https://media-playback.test/").unwrap(),
            &loader,
        );
        vm.eval(
            r#"
            globalThis.video = document.body.appendChild(document.createElement('video'));
            video.id = 'video';
            globalThis.endedCount = 0;
            video.addEventListener('ended', () => endedCount++);
            "#,
        )
        .unwrap();
        vm.eval(source_script).unwrap();
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        let media = host
            .borrow()
            .dom_host()
            .element_handle_by_id("video")
            .unwrap();
        let mut fixture = Self {
            vm,
            loader,
            host,
            media,
            anchor: Instant::now(),
        };
        fixture
            .until(|fixture| fixture.vm.eval("video.readyState === 4").unwrap() == "true")
            .await;
        fixture
            .host
            .borrow_mut()
            .video_playbacks
            .get_mut(&media)
            .unwrap()
            .now_for_test = Some(fixture.anchor);
        fixture
    }

    fn playback(&self) -> std::cell::Ref<'_, VideoPlayback> {
        std::cell::Ref::map(self.host.borrow(), |host| {
            &host.video_playbacks[&self.media]
        })
    }

    async fn until(&mut self, mut condition: impl FnMut(&mut Self) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition(self) {
                if !self
                    .vm
                    .run_one_media_element_event_executor_turn(&self.loader)
                    .await
                    .unwrap()
                {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        })
        .await
        .expect("media-element task did not settle");
    }

    fn set_time(&self, seconds: f64) {
        let now = self.anchor + Duration::from_secs_f64(seconds);
        self.host
            .borrow_mut()
            .video_playbacks
            .get_mut(&self.media)
            .unwrap()
            .now_for_test = Some(now);
    }

    #[cfg(target_os = "macos")]
    fn add_audio_buffer(&mut self) {
        let aac = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
            "../../../../../multi-media/moli-video/tests/fixtures/aac-fragmented.mp4"
        ));
        self.vm
            .eval(&format!(
                r#"
                globalThis.sound = source.addSourceBuffer('audio/mp4; codecs="mp4a.40.2"');
                globalThis.appendSound = () => {{
                    sound.timestampOffset = sound.buffered.length ? sound.buffered.end(0) : 0;
                    sound.appendBuffer(Uint8Array.from(atob('{aac}'), byte => byte.charCodeAt(0)));
                }};
                video.muted = true;
                "#
            ))
            .unwrap();
    }

    fn has_pending_waiting_result(&self) -> bool {
        let host = self.host.borrow();
        let Some(id) = host.video_playbacks[&self.media].decode_task else {
            return false;
        };
        let PendingMediaElementEventPayload::VideoUpdate(update) =
            host.media_element_events.pending(id).unwrap().payload()
        else {
            panic!("decode task must have a video update payload");
        };
        matches!(
            *update.slot.lock(),
            Some(VideoUpdate::Decode {
                result: Ok(DecodeResult::Waiting),
                ..
            })
        )
    }

    async fn play_until_decode_waits(&mut self) {
        self.vm.eval("video.play(); undefined").unwrap();
        for _ in 0..8 {
            self.until(|fixture| {
                fixture.has_pending_waiting_result()
                    || fixture.playback().queued.len() == MAX_QUEUED_FRAMES
            })
            .await;
            if self.has_pending_waiting_result() {
                return;
            }
            let timestamp = self.playback().queued.front().unwrap().timestamp;
            self.set_time(timestamp);
            self.until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp >= timestamp)
                .await;
        }
        panic!("fragmented decoder did not reach Waiting");
    }

    async fn present_next_frame_before_buffer_end(&mut self) {
        let (buffer_timer, buffer_end) = {
            let video = self.playback();
            assert!(video.queued.is_empty() && video.decode_task.is_some());
            let end = video
                .buffer_stop_deadline()
                .expect("open MediaSource buffer");
            assert_eq!(video.presentation_deadline(end), Some(end));
            (video.presentation.as_ref().unwrap().task, end)
        };
        // Consume a real worker completion with the buffer-end timer still
        // armed. Only the production decode path may replace that timer.
        self.until(|fixture| !fixture.playback().queued.is_empty())
            .await;
        let timestamp = self.playback().queued.front().unwrap().timestamp;
        assert!(timestamp < buffer_end);
        assert_ne!(
            self.playback().presentation.as_ref().unwrap().task,
            buffer_timer,
            "a decoded frame must preempt the buffer-end timer"
        );
        assert!(
            self.host
                .borrow()
                .media_element_events
                .pending(buffer_timer)
                .is_none()
        );

        self.set_time(timestamp);
        self.until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp == timestamp)
            .await;
        assert!(self.playback().current_time() < buffer_end);
    }
}

fn frame(timestamp: f64) -> VideoFrame {
    VideoFrame {
        timestamp,
        duration: 0.02,
        image: Arc::new(moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 0, 255]).unwrap()),
    }
}

#[test]
fn delayed_presentation_skips_only_superseded_frames() {
    let mut video = VideoPlayback::new(DomHandle::new(0), MediaLoadSequenceId::new(1));
    video.queued.extend([frame(0.02), frame(0.04)]);

    assert!(video.take_due_frame(0.01).is_none());
    assert_eq!(video.take_due_frame(0.03).unwrap().timestamp, 0.02);
    assert_eq!(video.presentation_deadline(f64::INFINITY), Some(0.04));

    video.queued.push_back(frame(0.06));
    assert_eq!(video.take_due_frame(0.07).unwrap().timestamp, 0.06);
    assert!(video.queued.is_empty());
}

#[tokio::test]
async fn video_file_ends_when_the_next_frame_exceeds_its_duration() {
    let mut mp4 =
        include_bytes!("../../../../../multi-media/moli-video/tests/fixtures/primary-colors.mp4")
            .to_vec();
    let header = mp4.windows(4).position(|bytes| bytes == b"mdhd").unwrap() + 4;
    assert_eq!(mp4[header], 0);
    // Use one second of media ticks for the version-0 track duration.
    // The sample table and its two seconds of frames stay intact.
    let timescale: [u8; 4] = mp4[header + 12..header + 16].try_into().unwrap();
    mp4[header + 16..header + 20].copy_from_slice(&timescale);
    let mp4 = base64::engine::general_purpose::STANDARD.encode(mp4);
    let mut fixture =
        MediaFixture::load(&format!("video.src = 'data:video/mp4;base64,{mp4}'")).await;
    assert_eq!(fixture.vm.eval("video.duration").unwrap(), "1");
    fixture.vm.eval("video.play(); undefined").unwrap();
    fixture
        .until(|fixture| fixture.playback().queued.len() == MAX_QUEUED_FRAMES)
        .await;
    fixture.set_time(2.0);
    fixture
        .until(|fixture| {
            fixture
                .playback()
                .queued
                .front()
                .is_some_and(|frame| frame.timestamp > 1.0)
        })
        .await;
    let tail_timer = fixture.playback().presentation.as_ref().unwrap().task;

    // Run that wake through normal task dispatch. Replacing it with another
    // immediately due Present would leave playback unended at the limit.
    fixture
        .until(|fixture| {
            fixture
                .playback()
                .presentation
                .as_ref()
                .is_none_or(|task| task.task != tail_timer)
        })
        .await;
    assert_eq!(
        fixture
            .vm
            .eval("[video.currentTime, video.ended].join(',')")
            .unwrap(),
        "1,true"
    );
    fixture
        .until(|fixture| fixture.vm.eval("endedCount > 0").unwrap() == "true")
        .await;
    assert_eq!(fixture.vm.eval("endedCount").unwrap(), "1");
    let video = fixture.playback();
    assert_eq!(video.shown.as_ref().unwrap().timestamp, 1.0);
    assert!(video.queued.is_empty());
    assert!(video.presentation.is_none() && video.decode_task.is_none());
}

#[tokio::test]
async fn media_source_advances_frames_with_a_buffer_end_timer_armed() {
    let mut fixture = MediaFixture::new().await;
    assert_eq!(fixture.vm.eval("source.readyState").unwrap(), "open");
    fixture.vm.eval("video.play(); undefined").unwrap();
    fixture.present_next_frame_before_buffer_end().await;

    fixture
        .until(|fixture| fixture.playback().queued.len() == MAX_QUEUED_FRAMES)
        .await;
    let tail = fixture.playback().queued.back().unwrap().timestamp;
    // Let one delayed presentation consume both queued frames. There is no
    // decode in flight while the queue is full, so this arms a new buffer-end
    // timer and requests a frame without changing the open source.
    fixture.set_time(tail);
    fixture
        .until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp == tail)
        .await;
    fixture.present_next_frame_before_buffer_end().await;
    assert_eq!(fixture.vm.eval("source.readyState").unwrap(), "open");
}

#[tokio::test]
async fn media_source_keeps_frame_timer_across_append_and_retimes_for_rate_change() {
    let mut fixture = MediaFixture::new().await;
    fixture
        .vm
        .eval("video.playbackRate = 0.1; video.play(); undefined")
        .unwrap();
    let initial = fixture.playback().presentation.as_ref().unwrap().task;
    // Narrow the buffered end while the queue is empty, then move it out.
    // Both changes must replace the fallback timer.
    fixture.vm.eval("source.duration = 1.5").unwrap();
    let shorter = fixture.playback().presentation.as_ref().unwrap().task;
    assert_ne!(initial, shorter);
    fixture.vm.eval("source.duration = Infinity").unwrap();
    assert_ne!(
        fixture.playback().presentation.as_ref().unwrap().task,
        shorter
    );

    fixture
        .until(|fixture| fixture.playback().queued.len() == MAX_QUEUED_FRAMES)
        .await;
    let frame_task = fixture.playback().presentation.as_ref().unwrap().task;
    fixture.vm.eval("appendPicture(2)").unwrap();
    fixture
        .until(|fixture| fixture.vm.eval("!picture.updating").unwrap() == "true")
        .await;
    assert_eq!(
        fixture.playback().presentation.as_ref().unwrap().task,
        frame_task
    );

    fixture.vm.eval("video.playbackRate = 0.2").unwrap();
    let faster = fixture.playback().presentation.as_ref().unwrap().task;
    assert_ne!(faster, frame_task);
    fixture.vm.eval("video.pause()").unwrap();
    assert!(fixture.playback().presentation.is_none());
    let host = fixture.host.borrow();
    for task in [initial, shorter, frame_task, faster] {
        assert!(host.media_element_events.pending(task).is_none());
    }
}

#[tokio::test]
async fn media_source_end_drains_after_an_older_waiting_completion() {
    let mut fixture = MediaFixture::new().await;
    fixture.play_until_decode_waits().await;
    let waiting = fixture.playback().decode_task.unwrap();
    assert!(!fixture.playback().queued.is_empty());

    fixture.vm.eval("source.endOfStream()").unwrap();
    assert_eq!(fixture.vm.eval("source.readyState").unwrap(), "ended");
    fixture
        .until(|fixture| fixture.playback().decode_task != Some(waiting))
        .await;
    assert!(!fixture.playback().decoder_waiting());
    assert_eq!(fixture.vm.eval("endedCount").unwrap(), "0");

    let end = fixture.playback().duration().unwrap();
    fixture.set_time(end + 1.0);
    fixture
        .until(|fixture| fixture.vm.eval("endedCount").unwrap() == "1")
        .await;
    let video = fixture.playback();
    assert!(video.end == PlaybackEnd::Ended && video.queued.is_empty());
    let last = video.shown.as_ref().unwrap();
    assert!((last.timestamp + last.duration - end).abs() < PRESENTATION_TOLERANCE);
}

#[tokio::test]
async fn media_source_presents_the_buffered_tail_before_waiting_and_resuming() {
    let mut fixture = MediaFixture::new().await;
    fixture.play_until_decode_waits().await;
    let (tail_timestamp, tail_end) = {
        let video = fixture.playback();
        let tail = video.queued.back().unwrap();
        (tail.timestamp, tail.timestamp + tail.duration)
    };
    fixture
        .until(|fixture| fixture.playback().decoder_waiting())
        .await;
    fixture.set_time(tail_timestamp);
    fixture
        .until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp == tail_timestamp)
        .await;
    assert!(fixture.playback().time.clock().is_some());

    fixture.set_time(tail_end);
    fixture
        .until(|fixture| fixture.playback().time.clock().is_none())
        .await;
    assert_eq!(fixture.playback().time.origin(), tail_end);
    assert_eq!(fixture.vm.eval("endedCount").unwrap(), "0");

    fixture.vm.eval("appendPicture(2)").unwrap();
    fixture
        .until(|fixture| fixture.vm.eval("!picture.updating").unwrap() == "true")
        .await;
    assert!(fixture.playback().time.clock().is_some());
    assert!(!fixture.playback().decoder_waiting());
}

#[tokio::test]
async fn media_source_seek_and_reset_retire_in_flight_video_updates() {
    for reset in [false, true] {
        let mut fixture = MediaFixture::new().await;
        fixture.vm.eval("video.play(); undefined").unwrap();
        fixture
            .until(|fixture| {
                let video = fixture.playback();
                video.presentation.is_some() && video.decode_task.is_some()
            })
            .await;
        let (presentation, decode) = {
            let video = fixture.playback();
            (
                video.presentation.as_ref().unwrap().task,
                video.decode_task.unwrap(),
            )
        };

        if reset {
            fixture
                .vm
                .eval("video.removeAttribute('src'); video.load()")
                .unwrap();
            assert!(
                fixture
                    .host
                    .borrow()
                    .media_element_events
                    .pending(decode)
                    .is_none()
            );
            assert_eq!(fixture.vm.eval("video.videoWidth").unwrap(), "0");
        } else {
            fixture.vm.eval("video.currentTime = 1.6").unwrap();
            assert!(fixture.playback().queued.is_empty());
            assert_eq!(fixture.playback().decode_task, Some(decode));
            fixture
                .until(|fixture| fixture.vm.eval("!video.seeking").unwrap() == "true")
                .await;
            let video = fixture.playback();
            assert_ne!(video.decode_task, Some(decode));
            assert_eq!(video.shown.as_ref().unwrap().timestamp, 1.5);
        }
        assert!(
            fixture
                .host
                .borrow()
                .media_element_events
                .pending(presentation)
                .is_none()
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn media_source_waits_for_a_new_audio_tracks_first_append() {
    let mut fixture = MediaFixture::new().await;
    fixture.vm.eval("video.play(); undefined").unwrap();
    fixture.set_time(0.125);
    fixture.add_audio_buffer();
    let frozen = fixture.playback().current_time();
    assert_eq!(frozen, 0.125);
    assert!(fixture.playback().time.clock().is_none());
    assert!(fixture.playback().presentation.is_none());

    fixture.set_time(1.0);
    assert_eq!(fixture.playback().current_time(), frozen);
    fixture.vm.eval("appendSound()").unwrap();
    fixture
        .until(|fixture| fixture.vm.eval("!sound.updating").unwrap() == "true")
        .await;
    let clock = fixture.playback().time.clock().unwrap();
    assert_eq!(clock.position, frozen);
    assert_eq!(clock.anchor, fixture.anchor + Duration::from_secs(1));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn media_source_recovers_from_audio_underrun_with_video_still_buffered() {
    for run_boundary_task in [true, false] {
        let mut fixture = MediaFixture::new().await;
        // Keep the video decoder supplied beyond both of the audio appends.
        for offset in [2, 4, 6] {
            fixture
                .vm
                .eval(&format!("appendPicture({offset})"))
                .unwrap();
            fixture
                .until(|fixture| fixture.vm.eval("!picture.updating").unwrap() == "true")
                .await;
        }
        fixture.add_audio_buffer();
        fixture.vm.eval("appendSound()").unwrap();
        fixture
            .until(|fixture| fixture.vm.eval("!sound.updating").unwrap() == "true")
            .await;
        // For the append-first ordering, keep the real wake in the future
        // while jumping the media clock past the old bound.
        let rate = if run_boundary_task { 1.0 } else { 0.01 };
        fixture
            .vm
            .eval(&format!(
                "video.playbackRate = {rate}; video.play(); undefined"
            ))
            .unwrap();
        fixture
            .until(|fixture| fixture.playback().queued.len() == MAX_QUEUED_FRAMES)
            .await;

        let buffered_end = fixture.playback().playback_limit();
        assert!(buffered_end > 1.0 && buffered_end < 3.0);
        assert!(fixture.playback().fragment.as_ref().unwrap().end_time() > 7.0);
        let resume_at = buffered_end / rate + 8.0;
        let resume_instant = fixture.anchor + Duration::from_secs_f64(resume_at);
        fixture.set_time(resume_at);
        if run_boundary_task {
            fixture
                .until(|fixture| fixture.playback().time.clock().is_none())
                .await;
            assert!(!fixture.playback().decoder_waiting());
            assert_eq!(fixture.playback().time.origin(), buffered_end);
        } else {
            assert!(fixture.playback().time.clock().is_some());
        }

        fixture.vm.eval("appendSound()").unwrap();
        fixture
            .until(|fixture| fixture.vm.eval("!sound.updating").unwrap() == "true")
            .await;
        let resumed = fixture.playback().time.clock().unwrap();
        assert_eq!(resumed.anchor, resume_instant);
        assert_eq!(resumed.position, buffered_end);
        assert!(resumed.limit > buffered_end + 1.0);
        assert!(!fixture.playback().decoder_waiting());

        fixture.set_time(resume_at + 0.125 / rate);
        let expected = buffered_end + 0.125;
        let current: f64 = fixture
            .vm
            .eval("video.currentTime")
            .unwrap()
            .parse()
            .unwrap();
        assert!((current - expected).abs() < 1e-6);
        // This is the timeline passed to the PCM callback.
        let now = fixture.playback().now();
        assert!((resumed.position_at(now) - expected).abs() < 1e-6);

        fixture.vm.eval("appendSound()").unwrap();
        fixture
            .until(|fixture| fixture.vm.eval("!sound.updating").unwrap() == "true")
            .await;
        let continued = fixture.playback().time.clock().unwrap();
        assert_eq!(continued.anchor, resumed.anchor);
        assert_eq!(continued.position, resumed.position);
        assert!(continued.limit > resumed.limit + 1.0);
        assert!((continued.position_at(now) - expected).abs() < 1e-6);
    }
}
