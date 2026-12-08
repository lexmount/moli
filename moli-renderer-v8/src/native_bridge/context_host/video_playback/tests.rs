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
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = PageVmTaskExecutorTestHarness::new(
            url::Url::parse("https://media-playback.test/").unwrap(),
            &loader,
        );
        let video = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
            "../../../../../moli-video/tests/fixtures/primary-colors-fragmented.mp4"
        ));
        vm.eval(&format!("globalThis.videoBytes = '{video}'"))
            .unwrap();
        vm.eval(
            r#"
            globalThis.video = document.body.appendChild(document.createElement('video'));
            video.id = 'video';
            globalThis.source = new MediaSource();
            globalThis.endedCount = 0;
            video.addEventListener('ended', () => endedCount++);
            const url = URL.createObjectURL(source);
            source.addEventListener('sourceopen', () => {
                URL.revokeObjectURL(url);
                globalThis.picture = source.addSourceBuffer('video/mp4; codecs="avc1.64000a"');
                globalThis.appendPicture = offset => {
                    picture.timestampOffset = offset;
                    picture.appendBuffer(Uint8Array.from(atob(videoBytes), byte => byte.charCodeAt(0)));
                };
                appendPicture(0);
            }, {once: true});
            video.src = url;
            "#,
        )
        .unwrap();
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
            .until(|fixture| fixture.vm.eval("video.readyState >= 2").unwrap() == "true")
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

    fn advance_to(&mut self, seconds: f64) {
        let now = self.anchor + Duration::from_secs_f64(seconds);
        let media = self.media;
        self.vm
            .with_default_context_scope_for_test(|scope, host| {
                let host = unsafe { &mut *host };
                host.video_playbacks.get_mut(&media).unwrap().now_for_test = Some(now);
                host.cancel_video_timer(media);
                host.pump_video(scope, media);
                Ok(())
            })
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
            self.advance_to(timestamp);
            self.until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp >= timestamp)
                .await;
        }
        panic!("fragmented decoder did not reach Waiting");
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
    assert_eq!(video.presentation_deadline(), Some(0.04));

    video.queued.push_back(frame(0.06));
    assert_eq!(video.take_due_frame(0.07).unwrap().timestamp, 0.06);
    assert!(video.queued.is_empty());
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
    fixture.advance_to(end + 1.0);
    fixture
        .until(|fixture| fixture.vm.eval("endedCount").unwrap() == "1")
        .await;
    let video = fixture.playback();
    assert!(video.drained && video.at_end && video.queued.is_empty());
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
    fixture.advance_to(tail_timestamp);
    fixture
        .until(|fixture| fixture.playback().shown.as_ref().unwrap().timestamp == tail_timestamp)
        .await;
    assert!(fixture.playback().clock.is_some());

    fixture.advance_to(tail_end);
    fixture
        .until(|fixture| fixture.playback().clock.is_none())
        .await;
    assert_eq!(fixture.playback().position, tail_end);
    assert_eq!(fixture.vm.eval("endedCount").unwrap(), "0");

    fixture.vm.eval("appendPicture(2)").unwrap();
    fixture
        .until(|fixture| fixture.vm.eval("!picture.updating").unwrap() == "true")
        .await;
    assert!(fixture.playback().clock.is_some());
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
