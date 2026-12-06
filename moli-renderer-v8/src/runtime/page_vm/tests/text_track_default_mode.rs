use super::*;
use crate::page_task_queue::RendererPageMediaElementEventTaskKind::{
    Playback, TextTrackListEvent, TextTrackSelection,
};

#[tokio::test(flavor = "current_thread")]
async fn text_track_default_mode_completion_does_not_flush_unrelated_runtime_work() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/text-track-default-completion").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
const video = document.createElement("video");
const track = document.createElement("track");
track.default = true;
track.src = "data:text/vtt,WEBVTT";
video.append(track);
document.body.append(video);
globalThis.__defaultCompletionTrack = track;
"queued"
"#,
        )?;
        assert!(
            page_vm
                .run_next_media_element_event_of_kind_for_test(TextTrackListEvent, &loader)
                .await?,
            "addtrack should run before automatic selection"
        );
        page_vm.vm_mut().enqueue_test_pending_runtime_source_load();
        assert_eq!(
            page_vm
                .vm()
                .document_runtime
                .runtime_script_work()
                .dynamic_scripts
                .pending_source_load_count_for_test(),
            1,
            "the setup must leave unrelated runtime work pending"
        );

        assert!(
            page_vm
                .run_next_media_element_event_of_kind_for_test(TextTrackSelection, &loader)
                .await?,
            "the automatic default-mode task should be selected"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("__defaultCompletionTrack.track.mode")?,
            "showing"
        );
        assert_eq!(
            page_vm
                .vm()
                .document_runtime
                .runtime_script_work()
                .dynamic_scripts
                .pending_source_load_count_for_test(),
            1,
            "automatic selection dispatched no callback and must not consume unrelated runtime work"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("text-track default-mode completion boundary test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn default_text_tracks_are_selected_by_kind() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/default-text-track-kinds").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
const video = document.createElement('video');
video.innerHTML = `
  <track kind="metadata" default><track kind="chapters" default>
  <track kind="metadata" default><track kind="captions">
  <track kind="subtitles" default><track kind="captions" default>
  <track kind="descriptions" default>
`;
video.addTextTrack('descriptions').mode = 'showing';
document.body.append(video);
globalThis.__trackKindsVideo = video;
"queued"
"#,
        )?;

        for _ in 0..7 {
            assert!(
                page_vm
                    .run_next_media_element_event_of_kind_for_test(TextTrackListEvent, &loader)
                    .await?,
                "each element track should queue one addtrack event"
            );
        }
        assert!(
            page_vm
                .run_next_media_element_event_of_kind_for_test(TextTrackSelection, &loader)
                .await?,
            "automatic selection should run for the media's full track list"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("Array.from(__trackKindsVideo.textTracks, track => track.mode).join('|')")?,
            "hidden|hidden|hidden|disabled|showing|disabled|disabled|showing"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("automatic text-track selection test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn text_track_selection_follows_play_without_a_timer_turn() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/text-track-media-fifo").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
globalThis.__trackPlayModes = [];
const video = document.createElement("video");
video.src = "data:video/webm;base64,AA==";
video.addEventListener("play", () => __trackPlayModes.push(track.track.mode));
video.play().catch(() => {});
const track = document.createElement("track");
track.default = true;
track.src = "data:text/vtt,WEBVTT";
video.append(track);
document.body.append(video);
globalThis.__typedDefaultTrack = track;
"queued"
"#,
        )?;
        assert!(
            !page_vm.vm().has_ready_timeout(),
            "default-mode admission must not acquire a PageTimer descriptor"
        );
        assert_eq!(
            page_vm.vm_mut().eval("__typedDefaultTrack.track.mode")?,
            "disabled"
        );

        for kind in [Playback, Playback, TextTrackListEvent] {
            assert!(
                page_vm
                    .run_next_media_element_event_of_kind_for_test(kind, &loader)
                    .await?,
                "{kind:?} should precede automatic selection on the media source"
            );
        }
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("[__trackPlayModes.join(','), __typedDefaultTrack.track.mode].join('|')")?,
            "disabled|disabled",
            "play and the resource-selection checkpoint must leave the track disabled"
        );

        assert!(
            page_vm
                .run_next_media_element_event_of_kind_for_test(TextTrackSelection, &loader)
                .await?,
            "automatic selection should run after the earlier media work"
        );
        assert_eq!(
            page_vm.vm_mut().eval("__typedDefaultTrack.track.mode")?,
            "showing"
        );
        assert!(
            !page_vm.vm().has_ready_timeout(),
            "text-track load-start must not acquire a PageTimer descriptor"
        );
        assert!(
            page_vm.has_ready_page_networking_task(),
            "default-mode application should naturally admit one Networking task"
        );
        assert!(
            !page_vm.has_ready_dom_manipulation_task_for_test(),
            "default-mode selection must not enqueue DOM-manipulation work"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("text-track media FIFO test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn text_track_default_mode_discards_document_open_work_before_the_current_tail() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/text-track-document-open").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
        let retired_document = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("initial Document owner");

        page_vm.vm_mut().eval(
            r#"
const retiredVideo = document.createElement("video");
const retiredTrack = document.createElement("track");
retiredTrack.default = true;
retiredTrack.src = "data:text/vtt,WEBVTT";
retiredVideo.append(retiredTrack);
document.body.append(retiredVideo);

document.open();
document.write("<!doctype html><body></body>");
document.close();

const currentVideo = document.createElement("video");
const currentTrack = document.createElement("track");
currentTrack.default = true;
currentTrack.src = "data:text/vtt,WEBVTT";
currentVideo.append(currentTrack);
document.body.append(currentVideo);
globalThis.__currentTypedDefaultTrack = currentTrack;
"queued"
"#,
        )?;
        let current_document = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("replacement Document owner");
        assert_ne!(retired_document, current_document);
        assert!(
            !page_vm.vm().has_ready_timeout(),
            "neither old nor current default-mode work may fall back to PageTimer"
        );

        for kind in [TextTrackListEvent, TextTrackSelection] {
            assert!(
                page_vm
                    .run_next_media_element_event_of_kind_for_test(kind, &loader)
                    .await?,
                "retired {kind:?} task should settle explicitly"
            );
        }
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("__currentTypedDefaultTrack.track.mode")?,
            "disabled",
            "discarding the old exact owner may not consume the replacement payload"
        );

        for kind in [TextTrackListEvent, TextTrackSelection] {
            assert!(
                page_vm
                    .run_next_media_element_event_of_kind_for_test(kind, &loader)
                    .await?,
                "replacement {kind:?} task should survive stale-head settlement"
            );
        }
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("__currentTypedDefaultTrack.track.mode")?,
            "showing"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("text-track exact-Document test should run");
}
