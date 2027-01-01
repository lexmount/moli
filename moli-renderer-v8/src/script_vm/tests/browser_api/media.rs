use super::service_worker_drain::drain_service_worker_test_turn;
use super::*;

#[test]
fn child_media_documents_follow_the_selected_resource_across_navigations() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-documents.test/");
    vm.eval(
        r#"
globalThis.mediaDocuments = [];
(async () => {
  for (const [tag, types] of [["embed", ["video/mp4", "video/webm"]],
                              ["object", ["audio/ogg"]], ["iframe", ["audio/ogg"]]]) {
    const owner = document.createElement(tag);
    if (tag !== "iframe") owner.type = types[0];
    for (const type of types) {
      const url = URL.createObjectURL(new Blob(["media"], {type}));
      const loaded = new Promise((resolve, reject) => {
        owner.onload = resolve;
        owner.onerror = () => reject(new Error(tag + " failed to load " + type));
      });
      owner[tag === "object" ? "data" : "src"] = url;
      if (!owner.isConnected) document.body.appendChild(owner);
      await loaded;
      const child = window[0], doc = child.document, media = doc.body.firstElementChild;
      const ctor = type.startsWith("video") ? child.HTMLVideoElement : child.HTMLAudioElement;
      if (doc.URL !== url || doc.contentType !== type || !(media instanceof ctor) ||
          media.src !== url || media.currentSrc !== url || !media.controls) {
        throw new Error(tag + " failed to represent " + type);
      }
      mediaDocuments.push(tag + ":" + type);
      URL.revokeObjectURL(url);
    }
    owner.remove();
  }
})().catch(err => mediaDocuments.push(String(err)));
"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("mediaDocuments.join(',')")
            .unwrap(),
        "embed:video/mp4,embed:video/webm,object:audio/ogg,iframe:audio/ogg"
    );
}

async fn load_video_metadata_for_seek_test(
    vm: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    use base64::Engine;
    let audio = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../tests/fixtures/media/sound_5.oga"
    ));
    vm.eval(&format!("globalThis.__seekReadyMedia=document.createElement('video');__seekReadyMedia.src='data:audio/ogg;base64,{audio}';"))
        .expect("load a real media resource before testing seek state");
    for phase in [
        "loadstart",
        "durationchange",
        "resize",
        "loadedmetadata",
        "loadeddata",
        "canplay",
        "canplaythrough",
        "progress",
        "suspend",
    ] {
        run_next_page_media_element_event_for_test(vm, loader, phase).await;
    }
    assert_eq!(
        vm.eval("__seekReadyMedia.readyState === 4 && Number.isFinite(__seekReadyMedia.duration)")
            .unwrap(),
        "true"
    );
}

#[test]
fn out_of_range_volume_preserves_reentrant_valid_writes() {
    let mut vm = new_parsed_test_vm("https://media.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const media = document.createElement('video');
  const log = [];
  for (const [inner, outer] of [[0.25, -1], [0.75, NaN]]) {
    try {
      media.volume = {valueOf() { media.volume = inner; return outer; }};
    } catch (error) { log.push(error.name); }
    log.push(media.volume);
  }
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "IndexSizeError|0.25|TypeError|0.75");
}

#[test]
fn readding_an_existing_cue_repositions_it_among_equal_time_peers() {
    let mut vm = new_parsed_test_vm(
        "https://cue-tied-readd-order.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const track = document.createElement('video').addTextTrack('subtitles');
  const cues = ['a', 'b', 'c'].map(text => new VTTCue(1, 2, text));
  for (const cue of cues) track.addCue(cue);
  const list = track.cues;
  const read = () => Array.from(list, cue => cue.text).join('');
  const results = [read()];
  track.addCue(cues[0]);
  results.push(list.length, read());
  track.removeCue(cues[1]);
  track.addCue(cues[1]);
  results.push(read(), cues.every(cue => cue.track === track));
  return results.join('|');
})()
"#,
        )
        .expect("reorder an existing cue among equal-time peers on addCue");
    assert_eq!(result, "abc|3|bca|cab|true");
}

#[tokio::test]
async fn media_cue_state_and_list_updates_ignore_author_getters() {
    use base64::Engine;

    let mp4 = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../../multi-media/moli-video/tests/fixtures/primary-colors.mp4"
    ));
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-cue-native-state.test/",
        &loader,
    );
    vm.eval(&format!(
        r#"
        globalThis.__seekReadyMedia = document.createElement("video");
        globalThis.__seekReadyMediaLoaded = false;
        __seekReadyMedia.addEventListener("canplaythrough", () => __seekReadyMediaLoaded = true,
          {{ once: true }});
        __seekReadyMedia.src = "data:video/mp4;base64,{mp4}";
        document.body.appendChild(__seekReadyMedia);
        "#
    ))
    .expect("load a real media resource before testing seek state");
    // A finite duration requires media-ext. Cue updates use the native load and seek state.
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__seekReadyMediaLoaded && __seekReadyMedia.readyState === HTMLMediaElement.HAVE_ENOUGH_DATA",
        "true",
        "media fixture should reach canplaythrough",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"(() => {
              const assert = (value, message) => { if (!value) throw Error(message); };
              const media = __seekReadyMedia;
              const track = media.addTextTrack('metadata');
              track.mode = 'hidden';
              const first = new VTTCue(0, 1, 'first'); first.id = 'first';
              const second = new VTTCue(2, 3, 'second'); second.id = 'second';
              track.addCue(first); track.addCue(second);
              const cues = track.cues, active = track.activeCues;
              const start = Object.getOwnPropertyDescriptor(TextTrackCue.prototype, 'startTime');
              const owner = Object.getOwnPropertyDescriptor(TextTrackCue.prototype, 'track').get;
              const length = Object.getOwnPropertyDescriptor(TextTrackCueList.prototype, 'length').get;
              let reads = 0;
              const shadow = (object, key) => Object.defineProperty(object, key, {
                configurable: true,
                get() { reads++; throw Error('author getter: ' + key); }
              });
              for (const cue of [first, second]) {
                for (const key of ['startTime', 'endTime', 'track', 'id']) shadow(cue, key);
              }
              shadow(cues, 'length'); shadow(active, 'length');
              start.set.call(second, -0.5);
              assert(start.get.call(second) === -0.5 && owner.call(second) === track, 'native state');
              assert(cues[0] === second && cues[1] === first, 'native cue ordering');
              media.play().catch(() => {});
              media.currentTime = 0.5;
              assert(active[0] === second && active[1] === first, 'native active cue timing');
              assert(cues.getCueById('second') === second, 'native cue identifier');
              track.removeCue(first);
              assert(length.call(cues) === 1 && cues[0] === second && cues[1] === undefined, 'cue removal');
              assert(length.call(active) === 1 && active[0] === second && active[1] === undefined, 'active removal');
              track.removeCue(second);
              assert(length.call(cues) === 0 && cues[0] === undefined && cues[1] === undefined, 'empty cue list');
              assert(length.call(active) === 0 && active[0] === undefined && active[1] === undefined, 'empty active list');
              assert(cues.getCueById('second') === null && owner.call(second) === null, 'removed cue state');
              media.pause();
              assert(reads === 0, 'internal updates must not invoke author getters');
              return true;
            })()"#,
        )
        .expect("cue operations must use native state"),
        "true"
    );
}

#[test]
fn borrowed_track_apis_create_objects_in_the_receiver_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-track-apis-create-objects-in-the-receiver-realm.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
          for (const [owner, caller] of [[window, child], [child, window]]) {
            const video = owner.document.createElement('video');
            const element = owner.document.createElement('track');
            const mediaProto = caller.HTMLMediaElement.prototype;
            const list = Object.getOwnPropertyDescriptor(mediaProto, 'textTracks').get.call(video);
            if (!(list instanceof owner.TextTrackList) || list !== video.textTracks) return false;
            const track = Object.getOwnPropertyDescriptor(caller.HTMLTrackElement.prototype, 'track').get.call(element);
            if (!(track instanceof owner.TextTrack) || track !== element.track) return false;
            const manual = mediaProto.addTextTrack.call(video, 'subtitles', 'manual', 'en');
            if (!(manual instanceof owner.TextTrack) || list[0] !== manual) return false;
            try {
              mediaProto.addTextTrack.call(video, 'invalid');
              return false;
            } catch (error) {
              if (!(error instanceof caller.TypeError)) return false;
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn media_remove_text_track_checks_manual_membership_across_realms() {
    let mut vm = new_storage_html_test_vm("https://remove-manual-track.test/");
    vm.eval(
        r#"
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const [owner, caller] of [[window, child], [child, window]]) {
          const media = owner.document.createElement('video');
          const element = media.appendChild(owner.document.createElement('track'));
          const list = media.textTracks;
          const first = media.addTextTrack('subtitles');
          const middle = media.addTextTrack('metadata');
          const last = media.addTextTrack('captions');
          const other = caller.document.createElement('audio').addTextTrack('metadata');
          const remove = caller.HTMLMediaElement.prototype.removeTextTrack;
          const reject = (candidate, name) => {
            try {
              remove.call(media, candidate);
            } catch (e) {
              const expected = name === 'TypeError' ? caller.TypeError : caller.DOMException;
              if (e instanceof expected && e.name === name) return;
              throw e;
            }
            throw Error('expected ' + name);
          };
          reject(Object.create(owner.TextTrack.prototype), 'TypeError');
          reject(element.track, 'NotFoundError');
          reject(other, 'NotFoundError');
          if (remove.call(media, middle) !== undefined) throw Error('return value');
          reject(middle, 'NotFoundError');
          if (media.textTracks !== list || list.length !== 3 || list[0] !== element.track ||
              list[1] !== first || list[2] !== last || list[3] !== undefined)
            throw Error('unexpected live track list');
        }
    "#,
    )
    .unwrap();
}

#[test]
fn duplicate_cue_ids_resolve_in_the_current_order_after_retiming_and_renaming() {
    let mut vm = new_parsed_test_vm(
        "https://duplicate-cue-id-order.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const track = document.createElement('video').addTextTrack('metadata');
  const first = new VTTCue(1, 2, 'a');
  const second = new VTTCue(1, 4, 'b');
  first.id = second.id = 'dup';
  track.addCue(first);
  track.addCue(second);
  const list = track.cues;
  const read = () => list.getCueById('dup')?.text;
  const results = [read()];
  first.endTime = 5;
  results.push(read());
  first.id = 'other';
  results.push(read());
  track.removeCue(second);
  results.push(list.getCueById('dup') === null, list.getCueById('other') === first);
  return results.join('|');
})()
"#,
        )
        .expect("resolve duplicate cue IDs in live time order");
    assert_eq!(result, "b|a|b|true|true");
}

#[test]
fn borrowed_cue_members_preserve_timing_text_and_handlers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://cue.test/");
    vm.eval("globalThis.original = new VTTCue(0, 3, 'one')")
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const proto = Object.getPrototypeOf(original);
        Reflect.set(proto, 'startTime', 1, original);
        Reflect.set(proto, 'text', 'two', original);
        Reflect.set(proto, 'pauseOnExit', true, original);
        const enter = () => {};
        Reflect.set(proto, 'onenter', enter, original);
        if (original.startTime !== 1 || original.text !== 'two' ||
            !original.pauseOnExit || original.onenter !== enter) return 'write';
        original.id = 'updated';
        if (Reflect.get(proto, 'id', original) !== 'updated' || Reflect.get(proto, 'endTime', original) !== 3 ||
            proto.getCueAsHTML.call(original).textContent !== 'two') return 'read';
        let converted = false;
        const setter = Object.getOwnPropertyDescriptor(TextTrackCue.prototype, 'startTime').set;
        try {
            setter.call(new Proxy(original, {}), { valueOf() { converted = true; return 0; } });
            return 'author proxy accepted';
        } catch (e) {
            if (!(e instanceof TypeError) || converted) return 'conversion order';
        }
        return 'ok';
    })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn cue_ids_match_exact_utf16_units_in_live_cue_lists() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const track = document.createElement('video').addTextTrack('subtitles');
        track.mode = 'hidden';
        const first = new VTTCue(0, 1, 'replacement');
        first.id = '\ufffd';
        const second = new VTTCue(1, 2, 'surrogate');
        second.id = '\ud800';
        track.addCue(first);
        track.addCue(second);
        const cues = track.cues;
        if (second.id !== '\ud800' || cues.getCueById('\ud800') !== second) return 'high';
        if (cues.getCueById('\ufffd') !== first || cues.getCueById('\udfff') !== null) return 'collision';
        second.id = { toString() { return '\udfff'; } };
        if (cues.getCueById('\ud800') !== null || cues.getCueById('\udfff') !== second) return 'live';
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_and_resource_cross_origin_distinguish_missing_and_empty_values() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {
        for (const tag of ['video', 'audio', 'img', 'script', 'link']) {
            const el = document.createElement(tag);
            el.setAttributeNS('urn:other', 'crossorigin', 'anonymous');
            if (el.crossOrigin !== null) return tag + ' missing';
            for (const [raw, expected] of [['', 'anonymous'], ['USE-Credentials', 'use-credentials'],
                                           ['use-credentials ', 'anonymous']]) {
                el.setAttributeNS(null, 'crossorigin', raw);
                if (el.crossOrigin !== expected) return tag + ' ' + raw;
            }
            el.crossOrigin = null;
            if (el.crossOrigin !== null || el.getAttributeNS('urn:other', 'crossorigin') !== 'anonymous')
                return tag + ' removed';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_cue_updates_use_the_receiver_across_frame_realms() {
    let mut vm = new_parsed_test_vm(
        "https://media-cue-realms.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
    const child = document.querySelector('iframe').contentWindow;
    for (const owner of [window, child]) for (const callee of [window, child]) {
        const media = owner.document.createElement('video');
        const track = callee.HTMLMediaElement.prototype.addTextTrack.call(media, 'metadata');
        track.mode = 'hidden';
        const first = new owner.VTTCue(0, 1, 'first');
        const second = new owner.VTTCue(2, 3, 'second');
        const {addCue, removeCue} = callee.TextTrack.prototype;
        addCue.call(track, first);
        addCue.call(track, second);
        const start = Object.getOwnPropertyDescriptor(callee.TextTrackCue.prototype, 'startTime');
        const list = track.cues;
        Object.defineProperty(second, 'startTime', {get() { throw Error('author getter'); }});
        start.set.call(second, -0.5);
        if (start.get.call(second) !== -0.5 || list[0] !== second || list[1] !== first)
            return false;
        removeCue.call(track, second);
        if (track.cues !== list || list.length !== 1 || list[0] !== first)
            return false;
    }
    return true;
})()
"#,
        )
        .expect("native cue operations should work with a borrowed method");
    assert_eq!(result, "true");
}

#[tokio::test]
async fn media_play_during_ready_seek_preserves_paused_and_playing_promise_tasks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-play-during-seek.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;
    vm.eval(
        "globalThis.__playDuringSeek = {initial:false,order:[]};\
         __seekReadyMedia.playbackRate = 0;\
         __seekReadyMedia.play().then(() => __playDuringSeek.initial = true);",
    )
    .unwrap();
    for _ in 0..8 {
        if vm.eval("__playDuringSeek.initial").unwrap() == "true" {
            break;
        }
        assert!(
            vm.run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert_eq!(vm.eval("__playDuringSeek.initial").unwrap(), "true");
    for (paused, expected) in [
        (false, "resolved,seeked"),
        (true, "playing,resolved,seeked"),
    ] {
        if paused {
            vm.eval("__seekReadyMedia.pause()").unwrap();
        }
        assert_eq!(
            vm.eval(
                "__playDuringSeek.order = [];\
                 __seekReadyMedia.onplaying = () => __playDuringSeek.order.push('playing');\
                 __seekReadyMedia.onseeked = () => __playDuringSeek.order.push('seeked');\
                 __seekReadyMedia.currentTime = 1;\
                 __seekReadyMedia.play().then(() => __playDuringSeek.order.push('resolved'));\
                 __seekReadyMedia.readyState === 4 && __seekReadyMedia.seeking && !__seekReadyMedia.paused",
            )
            .unwrap(),
            "true"
        );
        for _ in 0..8 {
            if vm
                .eval("__playDuringSeek.order.includes('seeked') && __playDuringSeek.order.includes('resolved')")
                .unwrap()
                == "true"
            {
                break;
            }
            assert!(
                vm.run_one_media_element_event_executor_turn(&loader)
                    .await
                    .unwrap()
            );
        }
        assert_eq!(
            vm.eval("__playDuringSeek.order.join(',')").unwrap(),
            expected
        );
    }
    vm.eval("__seekReadyMedia.pause()").unwrap();
}

#[tokio::test]
async fn media_played_history_flushes_on_pause_before_a_clock_task() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-played-pause.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;
    vm.eval(
        "globalThis.__playedReady=false;globalThis.__playedUpdates=0;\
         __seekReadyMedia.ontimeupdate=()=>__playedUpdates++;\
         __seekReadyMedia.play().then(()=>__playedReady=true);",
    )
    .unwrap();
    for _ in 0..8 {
        if vm.eval("__playedReady").unwrap() == "true" {
            break;
        }
        assert!(
            vm.run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert_eq!(vm.eval("__playedReady").unwrap(), "true");
    vm.eval("globalThis.__oldPlayed=__seekReadyMedia.played")
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(
        vm.eval(
            r#"(() => {
              const media=__seekReadyMedia;
              media.pause();
              const history=media.played, end=media.currentTime;
              if (__playedUpdates!==0 || __oldPlayed.length!==0 || history.length!==1
                  || history.start(0)!==0 || history.end(0)!==end || end<=0) return false;
              media.currentTime=2;
              const afterSeek=media.played;
              return media.currentTime===2 && afterSeek!==history && afterSeek.length===1
                  && afterSeek.end(0)===end && __oldPlayed.length===0;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[tokio::test]
async fn media_load_honors_media_src_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-csp.test/page.html",
        &loader,
    );
    vm.set_response_content_security_policies(&["media-src 'self'".to_owned()]);
    vm.set_response_content_security_report_only_policies(&["media-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  globalThis.__lmMediaCspEvents = [];
  document.addEventListener("securitypolicyviolation", event => {
    __lmMediaCspEvents.push(`csp:${event.disposition}:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const video = document.createElement("video");
  video.onloadeddata = () => __lmMediaCspEvents.push("loadeddata");
  video.onerror = () => __lmMediaCspEvents.push("error");
  video.src = "data:video/mp4;base64,AAAAGGZ0eXBtcDQyAAAAAG1wNDJtcDQx";
  (document.body || document.documentElement || document).appendChild(video);
  globalThis.__lmMediaCspVideo = video;
})()
"#,
    )
    .expect("media CSP setup should evaluate");

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        2
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "blocked media loadstart turn")
        .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "blocked media error turn").await;

    assert_eq!(
        vm.eval(
            r#"[
  __lmMediaCspEvents.join("|"),
  __lmMediaCspVideo.readyState,
  __lmMediaCspVideo.networkState
].join("|")"#,
        )
        .expect("media CSP events should evaluate"),
        "csp:report:media-src:data|csp:enforce:media-src:data|error|0|3"
    );
}

#[tokio::test]
async fn media_report_only_csp_reports_without_blocking_load() {
    use base64::Engine as _;

    let mp4 = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../../multi-media/moli-video/tests/fixtures/primary-colors.mp4"
    ));
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-csp-report-only.test/page.html",
        &loader,
    );
    vm.set_response_content_security_report_only_policies(&["media-src 'none'".to_owned()]);
    vm.eval(&format!(
        "globalThis.__reportOnlyMp4 = 'data:video/mp4;base64,{mp4}'"
    ))
    .expect("video fixture should install");

    vm.eval(
        r#"
(() => {
  globalThis.__lmMediaReportOnlyEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmMediaReportOnlyEvents.push(`csp:${event.disposition}:${event.effectiveDirective}`);
  });
  const video = document.createElement('video');
  video.onloadeddata = () => __lmMediaReportOnlyEvents.push('loadeddata');
  video.onerror = () => __lmMediaReportOnlyEvents.push('error');
  video.src = __reportOnlyMp4;
  (document.body || document.documentElement || document).appendChild(video);
  globalThis.__lmMediaReportOnlyVideo = video;
})()
"#,
    )
    .expect("media report-only CSP setup should evaluate");

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "report-only media loadstart turn",
    )
    .await;
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !vm
            .run_one_media_element_event_executor_turn(&loader)
            .await
            .expect("video decoder completion should dispatch")
        {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("local MP4 should decode");

    for phase in [
        "durationchange",
        "resize",
        "loadedmetadata",
        "loadeddata",
        "canplay",
        "canplaythrough",
        "progress",
        "suspend",
    ] {
        run_next_page_media_element_event_for_test(
            &mut vm,
            &loader,
            &format!("report-only media {phase} turn"),
        )
        .await;
    }

    assert_eq!(
        vm.eval(
            r#"[
  __lmMediaReportOnlyEvents.join("|"),
  __lmMediaReportOnlyVideo.readyState,
  __lmMediaReportOnlyVideo.networkState
].join("|")"#,
        )
        .expect("media report-only CSP events should evaluate"),
        "csp:report:media-src|loadeddata|4|1"
    );
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[tokio::test]
async fn media_source_object_url_uses_the_executing_window_during_child_resource_tasks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-source-realm.test/",
        &loader,
    );
    vm.eval(
        r#"
        const frame = document.createElement('iframe');
        frame.id = 'child';
        frame.setAttribute('sandbox', 'allow-scripts');
        frame.srcdoc = '<!doctype html><p>Child</p>';
        document.body.appendChild(frame);
        globalThis.media = document.body.appendChild(document.createElement('video'));
        globalThis.mediaSource = new MediaSource();
        "#,
    )
    .unwrap();
    vm.drain_ready_child_frame_task_executor_turns_for_setup(&loader, 32)
        .await
        .unwrap();

    let eval_in_main_during_child_task =
        |vm: &mut crate::runtime::PageVmTaskExecutorTestHarness, script: &'static str| {
            vm.with_default_context_scope(|scope, host_ptr| {
                let host = unsafe { &mut *host_ptr };
                let child = host.dom_host().element_handle_by_id("child").unwrap();
                assert_eq!(
                    host.storage_context_for_child_browsing_context(child)
                        .unwrap()
                        .storage_key()
                        .origin(),
                    "null"
                );
                // A selected child resource task can invoke a main Window callback.
                let previous =
                    crate::native_bridge::enter_active_child_window_scope(scope, Some(child));
                let source = crate::util::v8str(scope, script);
                let script = v8::Script::compile(scope, source, None).unwrap();
                let result = crate::script_execution::execute_compiled_script(scope, script);
                crate::native_bridge::restore_active_child_window_scope(scope, previous);
                assert!(result.is_ok(), "script should evaluate in the main Window");
                Ok(())
            })
            .unwrap();
        };

    eval_in_main_during_child_task(
        &mut vm,
        r#"
            globalThis.mediaUrl = URL.createObjectURL(mediaSource);
            globalThis.sourceOpened = false;
            mediaSource.onsourceopen = () => { sourceOpened = true; };
            media.src = mediaUrl;
        "#,
    );

    assert_eq!(
        vm.eval("new URL(mediaUrl).origin").unwrap(),
        "https://media-source-realm.test"
    );
    // Allow source selection to reach stable state before revoking its URL.
    for phase in ["MediaSource loadstart", "MediaSource sourceopen"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }
    assert_eq!(vm.eval("sourceOpened").unwrap(), "true");
    eval_in_main_during_child_task(&mut vm, "URL.revokeObjectURL(mediaUrl)");
    assert_eq!(vm.eval("mediaSource.readyState").unwrap(), "open");
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[tokio::test]
async fn media_source_appends_h264_and_paints_the_seeked_frame() {
    use base64::Engine as _;
    use moli_layout::{
        LayoutFlushReason, LayoutPassRequest, LayoutRect, LayoutViewport, PaintFragment,
    };
    use std::time::Duration;

    let mp4 = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../../multi-media/moli-video/tests/fixtures/primary-colors-fragmented.mp4"
    ));
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-source-video.test/",
        &loader,
    );
    vm.eval(&format!("globalThis.fragmentedFile = '{mp4}'"))
        .unwrap();
    vm.eval(
        r#"
        globalThis.testVideo = document.createElement('video');
        globalThis.testSource = new MediaSource();
        globalThis.testUrl = URL.createObjectURL(testSource);
        globalThis.sourceEvents = [];
        testSource.onsourceopen = () => {
          URL.revokeObjectURL(testUrl);
          const bytes = Uint8Array.from(atob(fragmentedFile), byte => byte.charCodeAt(0));
          const buffer = testSource.addSourceBuffer('video/mp4; codecs="avc1.64000a"');
          sourceEvents.push(testSource.sourceBuffers[0] === buffer);
          buffer.onupdatestart = () => sourceEvents.push(buffer.updating);
          buffer.onupdateend = () => {
            sourceEvents.push(buffer.buffered.length);
            testSource.endOfStream();
          };
          buffer.appendBuffer(bytes);
        };
        testVideo.style.cssText = 'position:absolute;inset:0 auto auto 0;width:96px;height:96px';
        (document.body || document.documentElement).appendChild(testVideo);
        testVideo.src = testUrl;
        "#,
    )
    .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while vm
            .eval("testVideo.readyState === 4 && testSource.readyState === 'ended'")
            .unwrap()
            != "true"
        {
            if !vm
                .run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        assert_eq!(
            vm.eval("JSON.stringify(sourceEvents)").unwrap(),
            "[true,true,1]"
        );
        assert_eq!(vm.eval("testVideo.videoWidth").unwrap(), "48");
        vm.eval("testVideo.currentTime = 1.6").unwrap();
        while vm.eval("testVideo.seeking").unwrap() == "true" {
            if !vm
                .run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    })
    .await
    .expect("fragmented video decoded and seeked");

    for (fit, destination) in [
        ("", LayoutRect::new(0.0, 16.0, 96.0, 64.0)),
        ("fill", LayoutRect::new(0.0, 0.0, 96.0, 96.0)),
    ] {
        vm.eval(&format!("testVideo.style.objectFit = '{fit}'"))
            .unwrap();
        let runtime = vm._context_host.borrow();
        let pass = runtime
            .build_layout_pass_for_document(
                runtime.document_handle(),
                LayoutPassRequest::with_paint(
                    LayoutViewport::new(120, 120, 1.0),
                    LayoutFlushReason::Test,
                ),
            )
            .unwrap()
            .unwrap();
        let snapshot = pass.paint_snapshot().unwrap();
        let image = snapshot
            .fragments
            .iter()
            .find_map(|fragment| match fragment {
                PaintFragment::Image(image) => Some(image),
                _ => None,
            })
            .expect("the seeked video frame should be painted");
        assert_eq!(
            image.destination, destination,
            "object-fit declaration {fit:?}"
        );

        let pixels = snapshot
            .image(image.image)
            .unwrap()
            .pixels()
            .unwrap()
            .unwrap();
        let pixel = &pixels.rgba[..4];
        assert!(pixel[0] < 12 && pixel[1] < 12 && pixel[2] > 240 && pixel[3] == 255);
    }
}

#[cfg(all(
    feature = "media-ext",
    target_os = "macos",
    target_pointer_width = "64"
))]
#[tokio::test]
async fn media_source_buffers_h264_and_aac() {
    use base64::Engine as _;
    use std::time::Duration;

    let encode = |bytes| base64::engine::general_purpose::STANDARD.encode(bytes);
    let audio = encode(
        include_bytes!("../../../../../multi-media/moli-video/tests/fixtures/aac-fragmented.mp4")
            .as_slice(),
    );
    let video = encode(
        include_bytes!(
            "../../../../../multi-media/moli-video/tests/fixtures/primary-colors-fragmented.mp4"
        )
        .as_slice(),
    );
    let muxed = encode(
        include_bytes!(
            "../../../../../multi-media/moli-video/tests/fixtures/primary-colors-aac-fragmented.mp4"
        )
        .as_slice(),
    );
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for combined in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://media-source-audio.test/",
            &loader,
        );
        vm.eval(&format!(
            "globalThis.mediaFixtures = {{combined: {combined}, audio: '{audio}', video: '{video}', muxed: '{muxed}'}}"
        )).unwrap();
        vm.eval(
            r#"
            globalThis.media = document.createElement('video');
            media.id = 'media';
            globalThis.source = new MediaSource();
            globalThis.result = null;
            const types = {
              audio: 'audio/mp4; codecs="mp4a.40.2"',
              video: 'video/mp4; codecs="avc1.64000a"',
              muxed: 'video/mp4; codecs="avc1.64000a, mp4a.40.2"'
            };
            const bytes = key => Uint8Array.from(atob(mediaFixtures[key]), c => c.charCodeAt(0));
            const url = URL.createObjectURL(source);
            source.onsourceopen = () => {
              URL.revokeObjectURL(url);
              if (!Object.values(types).every(type => MediaSource.isTypeSupported(type))) {
                result = 'unsupported';
                return;
              }
              const kinds = mediaFixtures.combined ? ['muxed'] : ['audio', 'video'];
              const buffers = kinds.map(kind => source.addSourceBuffer(types[kind]));
              let pending = buffers.length;
              for (let i = 0; i < buffers.length; i++) {
                const buffer = buffers[i];
                buffer.onerror = () => result = 'append error';
                buffer.onupdateend = () => {
                  if (--pending === 0 && result === null) {
                    result = buffers.every((buffer, i) =>
                      source.sourceBuffers[i] === buffer
                      && source.activeSourceBuffers[i] === buffer
                      && buffer.buffered.length === 1
                      && buffer.buffered.end(0) >= 2)
                      && source.sourceBuffers.length === buffers.length;
                    source.endOfStream();
                  }
                };
                buffer.appendBuffer(bytes(kinds[i]));
              }
            };
            media.muted = true;
            (document.body || document.documentElement).appendChild(media);
            media.src = url;
            "#,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while vm
                .eval("result === null || (result === true && media.readyState < 4)")
                .unwrap()
                == "true"
            {
                if !vm
                    .run_one_media_element_event_executor_turn(&loader)
                    .await
                    .unwrap()
                {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        })
        .await
        .expect("H.264 and AAC buffers should finish consuming the fixtures");
        assert_eq!(vm.eval("String(result)").unwrap(), "true");
        assert_eq!(vm.eval("media.videoWidth").unwrap(), "48");
        assert_eq!(vm.eval("media.buffered.length").unwrap(), "1");
        assert_eq!(vm.eval("source.readyState").unwrap(), "ended");

        assert_eq!(vm.eval("(media.play(), media.paused)").unwrap(), "false");
        let media = vm
            ._context_host
            .borrow()
            .dom_host()
            .element_handle_by_id("media")
            .unwrap();
        assert!(vm._context_host.borrow().video_current_time(media).unwrap() > 0.0);

        vm.close_page_context_resources_for_context_teardown();

        assert!(
            !vm._context_host.borrow().manages_video(media),
            "page teardown should release playback while its document host still exists"
        );
    }
}

#[test]
fn invalid_outer_volume_assignment_retains_a_successful_reentrant_write() {
    let mut vm = new_parsed_test_vm(
        "https://media-volume-invalid-outer-write.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  return ['audio', 'video'].map(kind => {
    const media = document.createElement(kind);
    media.muted = true;
    let failure;
    try {
      media.volume = {
        valueOf() {
          media.volume = 0.25;
          return 2;
        },
      };
    } catch (error) {
      failure = error.name;
    }
    return [failure, media.volume, media.muted].join();
  }).join('|');
})()
"#,
        )
        .expect("preserve a nested volume write when outer validation fails");
    assert_eq!(result, "IndexSizeError,0.25,true|IndexSizeError,0.25,true");
}

#[tokio::test]
async fn media_invalid_base_url_fails_before_csp_check() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-csp-fallback.test/path/page.html",
        &loader,
    );
    vm.set_response_content_security_policies(&["media-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const base = document.createElement('base');
  base.href = 'about:blank';
  root.prepend(base);

  globalThis.__lmMediaFallbackCspEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmMediaFallbackCspEvents.push(`csp:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const video = document.createElement('video');
  video.onloadeddata = () => __lmMediaFallbackCspEvents.push('loadeddata');
  video.onerror = () => __lmMediaFallbackCspEvents.push('error');
  video.src = 'asset.mp4';
  root.appendChild(video);
  globalThis.__lmMediaFallbackCspVideo = video;
})()
"#,
    )
    .expect("media fallback CSP setup should evaluate");

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        0,
        "an invalid base URL must fail before CSP queues a violation task"
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "invalid-base media loadstart turn",
    )
    .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "invalid-base media error turn")
        .await;

    assert_eq!(
        vm.eval(
            r#"[
  __lmMediaFallbackCspEvents.join("|"),
  __lmMediaFallbackCspVideo.readyState,
  __lmMediaFallbackCspVideo.networkState
].join("|")"#,
        )
        .expect("media fallback CSP events should evaluate"),
        "error|0|3"
    );
}

#[tokio::test]
async fn invalid_media_src_queues_error_immediately_after_loadstart() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-selection.test/",
        &loader,
    );
    for (tag, src) in [("audio", ""), ("video", "http://[")] {
        let initial = vm
            .eval(&format!(
                r#"
            (() => {{
                const media = document.createElement("{tag}");
                const events = globalThis.mediaEvents = [];
                for (const name of ["volumechange", "loadstart", "error"]) {{
                    media.addEventListener(name, () => {{
                        events.push(name + ":" + media.error?.code);
                        if (name === "volumechange") media.volume = 1;
                    }});
                }}
                media.src = "{src}";
                media.volume = 0;
                return media.error === null && events.length === 0;
            }})()
        "#
            ))
            .unwrap();
        assert_eq!(initial, "true");
        for _ in 0..4 {
            run_next_page_media_element_event_for_test(&mut vm, &loader, "invalid src").await;
        }
        assert_eq!(
            vm.eval("mediaEvents.join()").unwrap(),
            "volumechange:4,loadstart:4,error:4,volumechange:4",
            "{tag}"
        );
        assert!(
            !vm.run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn media_invalid_request_url_fails_before_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-invalid-url.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__lmMediaInvalidUrlEvents = [];
  const video = document.createElement('video');
  video.onloadeddata = () => __lmMediaInvalidUrlEvents.push('loadeddata');
  video.onerror = () => __lmMediaInvalidUrlEvents.push('error');
  video.src = 'http://[';
  (document.body || document.documentElement || document).appendChild(video);
  globalThis.__lmMediaInvalidUrlVideo = video;
})()
"#,
    )
    .expect("invalid media URL setup should evaluate");

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "invalid-URL media loadstart turn",
    )
    .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "invalid-URL media error turn")
        .await;

    assert_eq!(
        vm.eval(
            r#"(() => {
  const firstError = __lmMediaInvalidUrlVideo.error;
  globalThis.__lmMediaInvalidUrlFirstError = firstError;
  const result = [
    __lmMediaInvalidUrlEvents.join("|"),
    __lmMediaInvalidUrlVideo.readyState,
    __lmMediaInvalidUrlVideo.networkState,
    firstError instanceof MediaError,
    firstError && firstError.code,
    firstError && firstError.message.length > 0,
    __lmMediaInvalidUrlVideo.error === firstError
  ].join("|");
  __lmMediaInvalidUrlVideo.load();
  return `${result}|${__lmMediaInvalidUrlVideo.error === null}`;
})()"#,
        )
        .expect("invalid media URL events should evaluate"),
        "error|0|3|true|4|true|true|true"
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "reloaded invalid-URL media emptied turn",
    )
    .await;
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "reloaded invalid-URL media loadstart turn",
    )
    .await;
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "reloaded invalid-URL media error turn",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"[
  __lmMediaInvalidUrlVideo.error instanceof MediaError,
  __lmMediaInvalidUrlVideo.error.code,
  __lmMediaInvalidUrlVideo.error !== __lmMediaInvalidUrlFirstError
].join("|")"#,
        )
        .expect("reloaded invalid media URL error should evaluate"),
        "true|4|true"
    );
}

#[tokio::test]
async fn media_error_uses_the_native_prototype_after_public_constructor_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-error-intrinsics.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
        globalThis.__mediaErrorNativeConstructor = window.MediaError;
        globalThis.__mediaErrorNativePrototype = MediaError.prototype;
        window.MediaError = function ReplacementMediaError() {};
        const video = document.createElement("video");
        video.src = "http://[";
        (document.body || document.documentElement).appendChild(video);
        globalThis.__mediaErrorIntrinsicVideo = video;
        "queued";
        "#,
    )
    .expect("media error intrinsic setup should evaluate");

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "intrinsic media error loadstart turn",
    )
    .await;
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "intrinsic media error failure turn",
    )
    .await;

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
              publicConstructorReplaced: window.MediaError !== __mediaErrorNativeConstructor,
              nativePrototype:
                Object.getPrototypeOf(__mediaErrorIntrinsicVideo.error) ===
                  __mediaErrorNativePrototype,
              nativeInstance:
                __mediaErrorIntrinsicVideo.error instanceof __mediaErrorNativeConstructor,
              code: __mediaErrorIntrinsicVideo.error && __mediaErrorIntrinsicVideo.error.code
            })"#,
        )
        .expect("media error intrinsic result should evaluate"),
        r#"{"publicConstructorReplaced":true,"nativePrototype":true,"nativeInstance":true,"code":4}"#
    );
}

#[tokio::test]
async fn media_blocks_http_dangling_markup_without_blocking_safe_url_inputs() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-dangling-markup.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__lmMediaDanglingMarkupEvents = [];
  const probes = [
    ["audio", "blocked", "asset.mp3?\n<", false],
    ["video", "blocked", "asset.mp4?<\tkey", false],
    ["video", "child-source", "asset.mp4?\n<", true],
    ["audio", "data", "data:audio/mp3,bytes\n<", false]
  ];
  for (const [localName, name, source, useChildSource] of probes) {
    const media = document.createElement(localName);
    media.onerror = () => __lmMediaDanglingMarkupEvents.push(`${localName}:${name}:error`);
    media.oncanplay = () => __lmMediaDanglingMarkupEvents.push(`${localName}:${name}:canplay`);
    if (useChildSource) {
      const sourceElement = document.createElement("source");
      sourceElement.src = source;
      media.appendChild(sourceElement);
    } else {
      media.src = source;
    }
    (document.body || document.documentElement || document).appendChild(media);
  }
})()
"#,
    )
    .expect("media dangling markup setup should evaluate");

    // Three rejected selections have two tasks each; the successful audio
    // selection has five phases through canplay, including durationchange.
    for turn in 0..11 {
        run_next_page_media_element_event_for_test(
            &mut vm,
            &loader,
            &format!("dangling-markup media event turn {turn}"),
        )
        .await;
    }

    assert_eq!(
        vm.eval(r#"__lmMediaDanglingMarkupEvents.sort().join("|")"#)
            .expect("media dangling markup events should evaluate"),
        "audio:blocked:error|audio:data:canplay|video:blocked:error|video:child-source:error"
    );
}

#[tokio::test]
async fn media_dangling_markup_still_dispatches_report_only_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-dangling-csp.test/page.html",
        &loader,
    );
    vm.set_response_content_security_report_only_policies(&["media-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  globalThis.__lmMediaDanglingCspEvents = [];
  document.addEventListener("securitypolicyviolation", event => {
    __lmMediaDanglingCspEvents.push(`csp:${event.disposition}:${event.effectiveDirective}`);
  });
  const video = document.createElement("video");
  video.onerror = () => __lmMediaDanglingCspEvents.push("error");
  video.oncanplay = () => __lmMediaDanglingCspEvents.push("canplay");
  video.src = "asset.mp4?\n<";
  (document.body || document.documentElement || document).appendChild(video);
})()
"#,
    )
    .expect("media dangling markup CSP setup should evaluate");

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "report-only dangling-markup media loadstart turn",
    )
    .await;
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "report-only dangling-markup media error turn",
    )
    .await;

    assert_eq!(
        vm.eval(r#"__lmMediaDanglingCspEvents.join("|")"#)
            .expect("media dangling markup CSP events should evaluate"),
        "csp:report:media-src|error"
    );
}

#[tokio::test]
async fn media_mute_assignments_only_report_effective_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://mute-events.test/", &loader);
    vm.eval(
        r#"
        const changes = [];
        for (const tag of ['audio', 'video']) {
            for (const initial of [false, true]) {
                const media = document.createElement(tag);
                media.defaultMuted = initial;
                media.onvolumechange = () => changes.push(tag + ':' + media.muted);
                media.muted = initial;
                media.defaultMuted = !initial;
                if (media.muted !== initial) throw Error('lost explicit mute preference');
                media.muted = !initial;
                media.muted = !initial;
            }
        }
    "#,
    )
    .unwrap();
    for _ in 0..4 {
        run_next_page_media_element_event_for_test(&mut vm, &loader, "volumechange").await;
    }
    assert_eq!(
        vm.eval("changes.join()").unwrap(),
        "audio:true,audio:false,video:true,video:false"
    );
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn media_volume_events_ignore_signed_zero_and_duplicate_endpoints() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://volume.test/", &loader);
    let initial = vm
        .eval(
            r#"
        const audio = document.createElement('audio');
        const video = document.createElement('video');
        const changes = [];
        for (const media of [audio, video]) {
            media.addEventListener('volumechange', () => changes.push(media.localName));
            media.volume = 1;
            media.volume = 0;
            media.volume = -0;
            media.volume = 0;
            media.volume = 1;
            media.volume = 1;
        }
        changes.length
    "#,
        )
        .unwrap();
    assert_eq!(initial, "0");
    for _ in 0..4 {
        run_next_page_media_element_event_for_test(&mut vm, &loader, "volumechange").await;
    }
    assert_eq!(
        vm.eval("changes.join('|')").unwrap(),
        "audio|audio|video|video"
    );
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn media_play_returns_a_fulfilled_promise() {
    use base64::Engine as _;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-play-promise.test/",
        &loader,
    );
    let source = format!(
        "data:video/webm;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(include_bytes!(
            "../../../../tests/fixtures/media/movie_5.webm"
        ),)
    );
    vm.eval(&format!("globalThis.video = document.createElement('video'); document.body.append(video); globalThis.__mediaSourceReady = false; video.onsuspend = () => {{ __mediaSourceReady = true; }}; video.src = {source:?};"))
        .expect("media source should load through its owned tasks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while vm.eval("__mediaSourceReady").unwrap() != "true" {
        let _ = vm
            .run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap();
        assert!(
            std::time::Instant::now() < deadline,
            "the decoded video's download must complete"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    vm.exec(
        r#"
(() => {
  const events = globalThis.__mediaPlayEvents = [];
  video.addEventListener("play", () => events.push("play"));
  video.addEventListener("playing", () => events.push("playing"));
  const promise = video.play();
  globalThis.__mediaPlayPromiseProbe = {
    promiseTag: Object.prototype.toString.call(promise),
    paused: video.paused,
    outcome: "pending"
  };
  promise.then(value => {
    globalThis.__mediaPlayPromiseProbe.outcome = value === undefined
      ? "fulfilled:undefined"
      : "fulfilled:other";
  });
})()
"#,
        None,
    )
    .expect("media play promise probe should execute");

    assert_eq!(
        vm.eval(
            "JSON.stringify({...__mediaPlayPromiseProbe, events: __mediaPlayEvents.join(',')})"
        )
        .expect("play must not fulfill synchronously"),
        r#"{"promiseTag":"[object Promise]","paused":false,"outcome":"pending","events":""}"#
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "play event turn").await;
    assert_eq!(
        vm.eval("__mediaPlayEvents.join(',') + ':' + __mediaPlayPromiseProbe.outcome")
            .unwrap(),
        "play:pending"
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "playing event turn").await;
    assert_eq!(
        vm.eval(
            "JSON.stringify({...__mediaPlayPromiseProbe, events: __mediaPlayEvents.join(',')})"
        )
        .expect("play promise must fulfill after playing"),
        r#"{"promiseTag":"[object Promise]","paused":false,"outcome":"fulfilled:undefined","events":"play,playing"}"#
    );
}

#[test]
fn borrowed_media_errors_read_the_native_decode_failure() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let context = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context, |scope, _| {
        let value =
            moli_webapi::media_error::new_media_error_value(scope, 3, "bad sample").unwrap();
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "sample");
        assert_eq!(
            global.create_data_property(scope, key.into(), value.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    let result = vm.eval(r#"(() => {
        const proto = Object.getPrototypeOf(sample);
        if (Reflect.get(proto, 'code', sample) !== MediaError.MEDIA_ERR_DECODE || Reflect.get(proto, 'message', sample) !== 'bad sample') return 'error';
        for (const name of ['code', 'message']) {
            const original = Reflect.get(proto, name, sample);
            Object.defineProperty(sample, name, {value: 'shadow'});
            const get = Object.getOwnPropertyDescriptor(MediaError.prototype, name).get;
            if (get.call(sample) !== original) return name;
            try { get.call({}); return 'receiver'; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_numeric_setters_parse_webidl_values() {
    let mut vm = new_storage_test_vm("https://media-numeric-setters-webidl.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  if (!document.body) {
    html.appendChild(document.createElement('body'));
  }
  const video = document.createElement('video');
  let volumeCalls = 0;
  let playbackRateCalls = 0;
  let currentTimeCalls = 0;
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  video.volume = {
    valueOf() {
      volumeCalls += 1;
      return '0.25';
    }
  };
  const volumeObject = `${video.volume}:${volumeCalls}`;
  const volumeUpperRange = probe(() => { video.volume = 2; });
  const volumeLowerRange = probe(() => { video.volume = -1; });
  const volumeAfterInvalid = video.volume;
  const volumeInfinity = probe(() => { video.volume = Infinity; });
  const volumeSymbol = probe(() => { video.volume = Symbol('volume'); });

  video.playbackRate = {
    valueOf() {
      playbackRateCalls += 1;
      return '1.5';
    }
  };
  const playbackRateObject = `${video.playbackRate}:${playbackRateCalls}`;
  const playbackRateThrowing = probe(() => {
    video.playbackRate = {
      valueOf() {
        throw new RangeError('rate');
      }
    };
  });
  const playbackRateNaN = probe(() => { video.playbackRate = NaN; });

  video.currentTime = {
    valueOf() {
      currentTimeCalls += 1;
      return '3.5';
    }
  };
  const currentTimeObject = `${video.currentTime}:${currentTimeCalls}`;
  video.currentTime = -4;
  const currentTimeNegativeDefault = video.currentTime;
  const currentTimeSymbol = probe(() => { video.currentTime = Symbol('time'); });
  const currentTimeInfinity = probe(() => { video.currentTime = Infinity; });

  return [
    volumeObject,
    volumeUpperRange,
    volumeLowerRange,
    volumeAfterInvalid,
    volumeInfinity,
    volumeSymbol,
    playbackRateObject,
    playbackRateThrowing,
    playbackRateNaN,
    currentTimeObject,
    currentTimeNegativeDefault,
    currentTimeSymbol,
    currentTimeInfinity
  ].join('|');
})()
"##,
        )
        .expect("media numeric setters should parse WebIDL values");

    assert_eq!(
        result,
        "0.25:1|throw:IndexSizeError|throw:IndexSizeError|0.25|throw:TypeError|throw:TypeError|1.5:1|throw:RangeError|throw:TypeError|3.5:1|-4|throw:TypeError|throw:TypeError"
    );
}

#[test]
fn media_volume_locked_selector_parses_for_adjustable_media() {
    let mut vm = new_parsed_test_vm(
        "https://media-volume-locked.test/",
        r#"<!doctype html>
        <style>
          #media:not(:volume-locked) { color: green; }
          #media:volume-locked { color: red; }
        </style>
        <audio id="media"></audio>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const media = document.getElementById('media');
  media.volume = 0.25;
  const adjustableVolume = media.volume;
  media.volume = 0;
  media.muted = true;
  return [
    CSS.supports('selector(:volume-locked)'),
    document.querySelector(':volume-locked') === null,
    document.createElement('video').matches(':volume-locked'),
    media.matches(':muted:not(:volume-locked)'),
    getComputedStyle(media).color,
    adjustableVolume,
    media.volume
  ].join('|');
})()
"#,
        )
        .expect("volume-locked selectors should parse and match through CSSOM and DOM queries");

    assert_eq!(result, "true|true|false|true|rgb(0, 128, 0)|0.25|0");
}

#[tokio::test]
async fn media_pseudo_classes_update_has_ancestor_styles() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-pseudo-classes.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;

    let result = vm
        .eval(
            r##"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement("html"));
  }
  if (!document.head) {
    document.documentElement.appendChild(document.createElement("head"));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement("body"));
  }
  const style = document.createElement("style");
  style.textContent = `
    #subject {
      background-color: rgb(0, 0, 0);
      border: 2px solid rgb(0, 0, 0);
      color: rgb(0, 0, 0);
      accent-color: rgb(0, 0, 0);
    }
    #subject:has(:muted) { background-color: rgb(255, 0, 0); }
    #subject:has(:playing) { border-color: rgb(0, 128, 0); }
    #subject:has(:paused) { color: rgb(255, 165, 0); }
    #subject:has(:seeking) { accent-color: rgb(0, 0, 255); }
  `;
  document.head.appendChild(style);

  const subject = document.createElement("section");
  subject.id = "subject";
  const video = globalThis.__seekReadyMedia;
  subject.appendChild(video);
  document.body.appendChild(subject);

  let volumeEvents = 0;
  video.addEventListener("volumechange", () => { volumeEvents += 1; });
  let seekingEvents = 0;
  let seekedEvents = 0;
  video.addEventListener("seeking", () => {
    seekingEvents += 1;
  });
  video.addEventListener("seeked", () => {
    seekedEvents += 1;
  });
  globalThis.__lmMediaPseudo = { video, subject, counts: { get volumeEvents() { return volumeEvents; }, get seekingEvents() { return seekingEvents; }, get seekedEvents() { return seekedEvents; } } };

  const snapshot = () => [
    video.matches(":muted"),
    video.matches(":playing"),
    video.matches(":paused"),
    video.matches(":seeking"),
    subject.matches("#subject:has(:muted)"),
    subject.matches("#subject:has(:playing)"),
    subject.matches("#subject:has(:paused)"),
    subject.matches("#subject:has(:seeking)"),
    getComputedStyle(subject).backgroundColor,
    getComputedStyle(subject).borderColor,
    getComputedStyle(subject).color,
    getComputedStyle(subject).accentColor,
    seekingEvents,
    seekedEvents
  ].join(",");

  const supports = [
    CSS.supports("selector(:muted)"),
    CSS.supports("selector(:playing)"),
    CSS.supports("selector(:paused)"),
    CSS.supports("selector(:seeking)")
  ].join(",");
  const before = snapshot();
  video.muted = true;
  const afterMuted = snapshot();
  video.play();
  const afterPlay = snapshot();
  video.currentTime = 1;
  const afterSeeking = snapshot();
  return [supports, before, afterMuted, afterPlay, afterSeeking].join("|");
})()
"##,
        )
        .expect("media pseudo-class style invalidation probe should evaluate");

    assert_eq!(
        result,
        "true,true,true,true|false,false,true,false,false,false,true,false,rgb(0, 0, 0),rgb(0, 0, 0),rgb(255, 165, 0),rgb(0, 0, 0),0,0|true,false,true,false,true,false,true,false,rgb(255, 0, 0),rgb(0, 0, 0),rgb(255, 165, 0),rgb(0, 0, 0),0,0|true,true,false,false,true,true,false,false,rgb(255, 0, 0),rgb(0, 128, 0),rgb(0, 0, 0),rgb(0, 0, 0),0,0|true,true,false,true,true,true,false,true,rgb(255, 0, 0),rgb(0, 128, 0),rgb(0, 0, 0),rgb(0, 0, 255),0,0"
    );

    assert!(
        !vm.has_ready_timeout(),
        "media seeking events must not create Page timer descriptors"
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "media volumechange event turn")
        .await;
    assert_eq!(
        vm.eval("[__lmMediaPseudo.counts.volumeEvents, __lmMediaPseudo.counts.seekingEvents, __lmMediaPseudo.counts.seekedEvents].join(',')").unwrap(),
        "1,0,0",
    );
    for event in ["play", "playing"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, event).await;
        assert_eq!(vm.eval("[__lmMediaPseudo.counts.seekingEvents, __lmMediaPseudo.counts.seekedEvents].join(',')").unwrap(), "0,0");
    }

    run_next_page_media_element_event_for_test(&mut vm, &loader, "media seeking event turn").await;

    assert_eq!(
        vm.eval(
            "[__lmMediaPseudo.video.seeking, __lmMediaPseudo.counts.seekingEvents, __lmMediaPseudo.counts.seekedEvents].join(',')"
        )
        .expect("media seeking event turn should evaluate"),
        "true,1,0"
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "media timeupdate event turn")
        .await;
    assert_eq!(
        vm.eval("[__lmMediaPseudo.video.seeking, __lmMediaPseudo.counts.seekedEvents].join(',')")
            .unwrap(),
        "false,0"
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "media seeked event turn").await;

    let after_task = vm
        .eval(
            r##"
(() => {
  const { video, subject, counts } = globalThis.__lmMediaPseudo;
  return [
    video.seeking,
    video.matches(":seeking"),
    subject.matches("#subject:has(:seeking)"),
    getComputedStyle(subject).accentColor,
    counts.seekingEvents,
    counts.seekedEvents
  ].join(",");
})()
"##,
        )
        .expect("media seek completion task should evaluate");

    assert_eq!(after_task, "false,false,false,rgb(0, 0, 0),1,1");
}

#[test]
fn cold_media_time_assignments_do_not_start_a_seek() {
    let mut vm = new_parsed_test_vm(
        "https://cold-media-time-assignments-do-not.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const time = Object.getOwnPropertyDescriptor(child.HTMLMediaElement.prototype, "currentTime");
                for (const tag of ["audio", "video"]) {
                    const element = document.createElement(tag);
                    for (const value of [1, -1, Number.MAX_VALUE, 0, -0, 2]) {
                        time.set.call(element, value);
                        check(Object.is(time.get.call(element), value === 0 ? 0 : value), tag + " " + value);
                        check(element.readyState === 0 && !element.seeking, "no seek before metadata");
                    }
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn default_playback_rate_is_independent_until_media_load_and_uses_restricted_doubles() {
    let mut vm = new_parsed_test_vm(
        "https://media-default-rate-and-events.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  for (const tag of ['audio','video']) {
    const el=document.createElement(tag);
    if (el.defaultPlaybackRate!==1 || el.playbackRate!==1) return 'default';
    el.playbackRate=2;
    el.defaultPlaybackRate={valueOf(){return 1.25;}};
    if (el.playbackRate!==2 || el.defaultPlaybackRate!==1.25) return 'independent';
    try {el.defaultPlaybackRate=Infinity;return 'infinity';}
    catch(e){if (!(e instanceof TypeError)) throw e;}
    el.load();
    if (el.playbackRate!==1.25 || el.cloneNode().defaultPlaybackRate!==1) return 'load';
  }
  return 'ok';
})()
"##,
        )
        .expect("retain default playback rates and queue ratechange events");
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn media_current_time_before_metadata_is_a_default_start_position() {
    use base64::Engine;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-default-start.test/",
        &loader,
    );
    let initial = vm
        .eval(
            r#"
        const media = document.createElement('audio');
        const mediaEvents = [];
        for (const type of ['loadedmetadata', 'seeking', 'seeked']) {
            media.addEventListener(type, () => mediaEvents.push(type));
        }
        media.currentTime = -2;
        const negative = [media.currentTime, media.seeking];
        media.currentTime = 1;
        media.load();
        JSON.stringify([negative, media.currentTime, media.seeking, media.cloneNode().currentTime])
    "#,
        )
        .unwrap();
    assert_eq!(initial, "[[-2,false],1,false,0]");
    let audio = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../../multi-media/moli-video/tests/fixtures/aac-fragmented.mp4"
    ));
    vm.eval(&format!("media.src = 'data:audio/mp4;base64,{audio}'"))
        .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "mediaEvents.join(',')",
        "loadedmetadata,seeking,seeked",
        "apply the default position when metadata becomes available",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify([media.currentTime, media.seeking])")
            .unwrap(),
        "[1,false]"
    );
}

#[tokio::test]
async fn media_fragment_seeks_the_selected_source_unless_script_supplies_a_start() {
    use base64::Engine;
    let audio = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../tests/fixtures/media/sound_5.oga"
    ));
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (initial, expected) in [(0, "2.5"), (1, "1")] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://media-fragment.test/",
            &loader,
        );
        vm.eval(&format!(
            r#"
            const media = document.createElement('audio');
            const source = document.createElement('source');
            source.src = 'data:audio/ogg;base64,{audio}#track=a&t=npt%3A00:02.5,4';
            const events = [];
            for (const type of ['loadedmetadata', 'seeking', 'seeked']) {{
              media.addEventListener(type, () => events.push(type + ':' + media.currentTime));
            }}
            media.currentTime = {initial};
            media.append(source);
            document.body.append(media);
        "#
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "events.join(',')",
            &format!("loadedmetadata:{expected},seeking:{expected},seeked:{expected}"),
            "the initial seek should use the selected source or the pending script position",
        )
        .await;
        assert_eq!(
            vm.eval("!media.seeking && media.currentSrc === source.src")
                .unwrap(),
            "true"
        );
    }
}

#[tokio::test]
async fn media_play_preserves_the_latest_start_position_until_metadata() {
    for (before_play, play_time) in [("media.currentTime = 1;", 1), ("", 0)] {
        let (media_url, request_rx, release_tx, server) =
            spawn_gated_media_resource_server(200).await;
        let document_url = media_url.replace("/media", "/page");
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_enabled(
            crate::types::SubresourceResourceType::Audio,
            true,
        );
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);
        vm.eval(&format!(
            r#"
        const media = document.createElement('audio');
        const playbackEvents = [];
        for (const type of ['play', 'waiting', 'playing', 'loadedmetadata']) {{
            media.addEventListener(type, () => playbackEvents.push([type, media.currentTime]));
        }}
        media.src = {media_url:?};
        document.body.appendChild(media);
        "#
        ))
        .expect("start the media request");
        let request = tokio::time::timeout(std::time::Duration::from_secs(10), request_rx)
            .await
            .expect("media request should arrive before the test deadline")
            .expect("media server should record the request");
        assert!(request.starts_with("GET /media HTTP/1.1"));

        assert_eq!(
            vm.eval(&format!(
                r#"
        {before_play}
        media.play();
        const afterPlay = [media.readyState, media.currentTime];
        media.currentTime = 2;
        JSON.stringify([afterPlay, media.currentTime, media.seeking, playbackEvents])
        "#
            ))
            .expect("set the start position while the response is pending"),
            format!(r#"[[0,{play_time}],2,false,[]]"#)
        );

        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "JSON.stringify(playbackEvents)",
            r#"[["play",2],["waiting",2]]"#,
            "play waits for the pending response without synthesizing readiness",
        )
        .await;
        release_tx.send(()).expect("release media response");
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "JSON.stringify(playbackEvents.at(-1))",
            r#"["loadedmetadata",2]"#,
            "metadata applies the latest start position",
        )
        .await;
        assert_eq!(
            vm.eval("media.currentTime = -1; JSON.stringify([media.currentTime, media.seeking])")
                .expect("a write after loadedmetadata seeks immediately"),
            "[0,true]"
        );
        server.await.expect("media server should finish");
    }
}

#[tokio::test]
async fn media_seek_after_adoption_replaces_pending_start_position() {
    let (media_url, request_rx, release_tx, server) = spawn_gated_media_resource_server(200).await;
    let document_url = media_url.replace("/media", "/page");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_enabled(crate::types::SubresourceResourceType::Audio, true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);
    vm.eval(&format!(
        r#"
        const media = document.createElement('audio');
        media.src = {media_url:?};
        media.currentTime = 1;
        media.play();
        "#
    ))
    .expect("play media while its response is pending");
    let request = tokio::time::timeout(std::time::Duration::from_secs(10), request_rx)
        .await
        .expect("media request should arrive before the test deadline")
        .expect("media server should record the request");
    assert!(request.starts_with("GET /media HTTP/1.1"));

    assert_eq!(
        vm.eval(
            r#"
        const previousTime = media.currentTime;
        const otherDocument = document.implementation.createHTMLDocument('');
        const adopted = otherDocument.adoptNode(media) === media &&
            media.ownerDocument === otherDocument && media.parentNode === null;
        media.currentTime = 2;
        JSON.stringify([previousTime, adopted, media.currentTime])
        "#,
        )
        .expect("seek the adopted element while the old response is pending"),
        "[1,true,2]"
    );
    release_tx.send(()).expect("release media response");
    server.await.expect("media server should finish");
}

#[tokio::test]
async fn media_play_preserves_the_default_start_position_for_deferred_loads() {
    use base64::Engine;

    let audio = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
        "../../../../../multi-media/moli-video/tests/fixtures/aac-fragmented.mp4"
    ));
    for (attribute, value, after_play) in [
        ("preload", "none", "media.load();"),
        ("loading", "lazy", ""),
    ] {
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://media-deferred-start.test/",
            &loader,
        );
        assert_eq!(
            vm.eval(&format!(
                r#"
        const media = document.createElement('audio');
        media.setAttribute({attribute:?}, {value:?});
        media.src = 'data:audio/mp4;base64,{audio}';
        let startAtMetadata;
        media.addEventListener('loadedmetadata', () => startAtMetadata = media.currentTime);
        const beforeSelection = [media.readyState, media.networkState];
        media.currentTime = 1;
        media.play();
        {after_play}
        JSON.stringify([beforeSelection, media.currentTime, media.seeking])
        "#
            ))
            .expect("start playback of a deferred media resource"),
            "[[0,3],1,false]",
            "{attribute}={value}"
        );
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(startAtMetadata)",
            "1",
            "deferred media applies the start position when metadata arrives",
        )
        .await;
    }
}

#[tokio::test]
async fn media_play_without_a_source_preserves_the_default_start_position() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-pending-start.test/",
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
        const media = document.createElement('audio');
        const playbackEvents = [];
        for (const type of ['play', 'waiting', 'playing', 'seeking', 'seeked']) {
            media.addEventListener(type, () => playbackEvents.push([type, media.currentTime]));
        }
        media.currentTime = 1;
        media.play();
        const afterPlay = [media.currentTime, media.seeking];
        media.currentTime = 2;
        JSON.stringify([afterPlay, media.currentTime, media.seeking, playbackEvents])
        "#,
        )
        .expect("update the pending start position without a media source"),
        r#"[[1,false],2,false,[]]"#
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify([media.readyState, media.currentTime, media.seeking, playbackEvents])",
        r#"[0,2,false,[["play",2],["waiting",2]]]"#,
        "play queues waiting without starting a seek before metadata",
    )
    .await;
}

#[tokio::test]
async fn media_seek_completion_ignores_stale_seek_tokens() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-stale-seek-token.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  if (!document.body) {
    html.appendChild(document.createElement('body'));
  }
  const video = globalThis.__seekReadyMedia;
  document.body.appendChild(video);
  let seekingEvents = 0;
  let seekedEvents = 0;
  video.addEventListener('seeking', () => { seekingEvents += 1; });
  video.addEventListener('seeked', () => { seekedEvents += 1; });
  video.currentTime = 1;
  video.currentTime = 2;
  globalThis.__lmStaleSeek = { video, get seekingEvents() { return seekingEvents; }, get seekedEvents() { return seekedEvents; } };
  return [video.seeking, video.currentTime, seekingEvents, seekedEvents].join(',');
})()
"#,
        )
        .expect("stale seek setup should evaluate");

    assert_eq!(result, "true,2,0,0");

    for _ in 0..5 {
        if !vm
            .run_one_media_element_event_executor_turn(&loader)
            .await
            .expect("selected dispatcher should advance stale seek completions")
        {
            break;
        }
    }

    let after_tasks = vm
        .eval(
            r#"
(() => {
  const state = globalThis.__lmStaleSeek;
  return [state.video.seeking, state.video.currentTime, state.seekingEvents, state.seekedEvents].join(',');
})()
"#,
        )
        .expect("stale seek completion result should evaluate");

    assert_eq!(after_tasks, "false,2,2,1");
}

#[tokio::test]
async fn slotted_media_state_invalidates_shadow_stylesheet_source() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://slotted-media-state-shadow.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;

    let result = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const host = document.createElement('section');
  const shadow = host.attachShadow({ mode: 'open' });
  const style = document.createElement('style');
  style.textContent = `
    ::slotted(video) { color: rgb(255, 0, 0); }
    ::slotted(video:seeking) { color: rgb(0, 0, 255); }
  `;
  shadow.appendChild(style);
  shadow.appendChild(document.createElement('slot'));
  const video = globalThis.__seekReadyMedia;
  host.appendChild(video);
  document.body.appendChild(host);
  const before = [video.matches(':seeking'), getComputedStyle(video).color].join(',');
  video.currentTime = 1;
  const during = [video.matches(':seeking'), getComputedStyle(video).color].join(',');
  globalThis.__lmSlottedMedia = video;
  return [before, during].join('|');
})()
"#,
        )
        .expect("slotted media-state setup should evaluate");

    assert_eq!(result, "false,rgb(255, 0, 0)|true,rgb(0, 0, 255)");

    for _ in 0..4 {
        if !vm
            .run_one_media_element_event_executor_turn(&loader)
            .await
            .expect("selected dispatcher should advance slotted media completion")
        {
            break;
        }
    }

    let after = vm
        .eval(
            r#"
(() => {
  const video = globalThis.__lmSlottedMedia;
  return [video.matches(':seeking'), getComputedStyle(video).color].join(',');
})()
"#,
        )
        .expect("slotted media-state result should evaluate");

    assert_eq!(after, "false,rgb(255, 0, 0)");
}

#[test]
fn borrowed_track_and_cue_list_members_follow_live_changes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://lists.test/");
    vm.eval(
        r#"
        const video = document.createElement('video');
        const el = document.createElement('track');
        el.id = 'sub';
        el.label = 'Titles';
        video.append(el);
        globalThis.tracks = video.textTracks;
        globalThis.targetTrack = el.track;
        targetTrack.mode = 'hidden';
        globalThis.cueList = targetTrack.cues;
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const tracksProto = Object.getPrototypeOf(tracks);
        const targetTrackProto = Object.getPrototypeOf(targetTrack);
        const cueListProto = Object.getPrototypeOf(cueList);
        if (Reflect.get(tracksProto, 'length', tracks) !== 1 || tracksProto.getTrackById.call(tracks, 'sub') !== el.track) return 'track list';
        if (Reflect.get(targetTrackProto, 'label', targetTrack) !== 'Titles' || Reflect.get(targetTrackProto, 'cues', targetTrack) !== el.track.cues) return 'metadata';
        const fn = () => {};
        Reflect.set(tracksProto, 'onaddtrack', fn, tracks);
        Reflect.set(targetTrackProto, 'oncuechange', fn, targetTrack);
        if (video.textTracks.onaddtrack !== fn || el.track.oncuechange !== fn) return 'handlers';
        const cue = new VTTCue(0, 1, 'sample');
        cue.id = 'test';
        targetTrackProto.addCue.call(targetTrack, cue);
        if (Reflect.get(cueListProto, 'length', cueList) !== 1 || cueListProto.getCueById.call(cueList, 'test') !== cue || cue.track !== el.track)
            return 'membership';
        targetTrackProto.removeCue.call(targetTrack, cue);
        if (Reflect.get(cueListProto, 'length', cueList) || cue.track !== null) return 'removal';
        try {
            Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'length').get.call(cueList);
            return 'wrong list';
        } catch (e) {
            if (!(e instanceof TypeError)) return 'wrong error';
        }
        return 'ok';
    })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn manual_text_tracks_ignore_inherited_array_setters() {
    let mut vm =
        new_storage_html_test_vm("https://manual-text-tracks-ignore-inherited-array-setters.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const video = document.createElement('video');
          const first = video.addTextTrack('metadata', 'first');
          const list = video.textTracks;
          let calls = 0, second;
          Object.defineProperty(Array.prototype, '1', {
            configurable: true,
            set() { calls++; }
          });
          try { second = video.addTextTrack('captions', 'second'); }
          finally { delete Array.prototype[1]; }
          const third = video.addTextTrack('subtitles', 'third');
          return calls === 0 && list === video.textTracks && list.length === 3 &&
              list[0] === first && list[1] === second && list[2] === third;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn media_text_track_surface_exposes_reflected_tracks_and_lists() {
    let mut vm = new_storage_test_vm("https://media-text-track-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const manual = video.addTextTrack('subtitles', 'Manual', 'en');
  const track = document.createElement('track');
  track.kind = 'CAPTIONS';
  track.label = 'Caption';
  track.srclang = 'fr';
  video.appendChild(track);
  const elementTrack = track.track;
  const cue = new VTTCue(0, 1, 'caption');
  cue.id = 'cue-id';
  manual.addCue(cue);
  manual.mode = 'showing';
  track.label = 'Caption 2';
  track.srclang = 'fr-CA';

  return [
    track.kind,
    track.getAttribute('kind'),
    track.default,
    track.readyState,
    elementTrack instanceof TextTrack,
    elementTrack.kind,
    elementTrack.label,
    elementTrack.language,
    video.textTracks === video.textTracks,
    video.textTracks.length,
    video.textTracks[0].label,
    video.textTracks[1].label,
    manual.kind,
    manual.label,
    manual.language,
    manual.cues instanceof TextTrackCueList,
    manual.cues.length,
    manual.cues[0] === cue,
    manual.cues.getCueById('cue-id') === cue,
    cue.track === manual
  ].join('|');
})()
"#,
        )
        .expect("media text track surface should evaluate");

    assert_eq!(
        result,
        "captions|CAPTIONS|false|0|true|captions|Caption 2|fr-CA|true|2|Caption 2|Manual|subtitles|Manual|en|true|1|true|true|true"
    );
}

#[test]
fn media_element_prototype_constants_are_declared() {
    let mut vm = new_storage_test_vm("https://media-element-constants-declared.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const constants = [
    ["NETWORK_EMPTY", 0],
    ["NETWORK_IDLE", 1],
    ["NETWORK_LOADING", 2],
    ["NETWORK_NO_SOURCE", 3],
    ["HAVE_NOTHING", 0],
    ["HAVE_METADATA", 1],
    ["HAVE_CURRENT_DATA", 2],
    ["HAVE_FUTURE_DATA", 3],
    ["HAVE_ENOUGH_DATA", 4]
  ];
  const descriptorShape = (owner, name, expected) => {
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return [
      name,
      descriptor && descriptor.value,
      descriptor && descriptor.value === expected,
      descriptor && descriptor.enumerable,
      descriptor && descriptor.writable,
      descriptor && descriptor.configurable
    ].join(":");
  };
  const constructorOwn = (ctor) =>
    constants
      .map(([name]) => name)
      .filter(name => Object.prototype.hasOwnProperty.call(ctor, name));
  const prototypeKeysContainConstants = (prototype) =>
    Object.keys(prototype).some(name =>
      constants.some(([constant]) => constant === name)
    );
  const video = document.createElement("video");
  const audio = document.createElement("audio");
  return JSON.stringify({
    media: constants.map(([name, value]) =>
      descriptorShape(HTMLMediaElement.prototype, name, value)
    ),
    audio: constants.map(([name, value]) =>
      descriptorShape(HTMLAudioElement.prototype, name, value)
    ),
    video: constants.map(([name, value]) =>
      descriptorShape(HTMLVideoElement.prototype, name, value)
    ),
    constructorOwn: {
      media: constructorOwn(HTMLMediaElement),
      audio: constructorOwn(HTMLAudioElement),
      video: constructorOwn(HTMLVideoElement)
    },
    instanceOwn: {
      audio: constants
        .map(([name]) => name)
        .filter(name => Object.prototype.hasOwnProperty.call(audio, name)),
      video: constants
        .map(([name]) => name)
        .filter(name => Object.prototype.hasOwnProperty.call(video, name))
    },
    keysContainConstants: [
      prototypeKeysContainConstants(HTMLMediaElement.prototype),
      prototypeKeysContainConstants(HTMLAudioElement.prototype),
      prototypeKeysContainConstants(HTMLVideoElement.prototype)
    ],
    inheritedValues: [
      audio.networkState === audio.NETWORK_EMPTY,
      video.networkState === video.NETWORK_EMPTY,
      audio.readyState === audio.HAVE_NOTHING,
      video.readyState === video.HAVE_NOTHING
    ]
  });
})()
"#,
        )
        .expect("media element constants descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"media":["NETWORK_EMPTY:0:true:true:false:false","NETWORK_IDLE:1:true:true:false:false","NETWORK_LOADING:2:true:true:false:false","NETWORK_NO_SOURCE:3:true:true:false:false","HAVE_NOTHING:0:true:true:false:false","HAVE_METADATA:1:true:true:false:false","HAVE_CURRENT_DATA:2:true:true:false:false","HAVE_FUTURE_DATA:3:true:true:false:false","HAVE_ENOUGH_DATA:4:true:true:false:false"],"audio":["NETWORK_EMPTY:0:true:true:false:false","NETWORK_IDLE:1:true:true:false:false","NETWORK_LOADING:2:true:true:false:false","NETWORK_NO_SOURCE:3:true:true:false:false","HAVE_NOTHING:0:true:true:false:false","HAVE_METADATA:1:true:true:false:false","HAVE_CURRENT_DATA:2:true:true:false:false","HAVE_FUTURE_DATA:3:true:true:false:false","HAVE_ENOUGH_DATA:4:true:true:false:false"],"video":["NETWORK_EMPTY:0:true:true:false:false","NETWORK_IDLE:1:true:true:false:false","NETWORK_LOADING:2:true:true:false:false","NETWORK_NO_SOURCE:3:true:true:false:false","HAVE_NOTHING:0:true:true:false:false","HAVE_METADATA:1:true:true:false:false","HAVE_CURRENT_DATA:2:true:true:false:false","HAVE_FUTURE_DATA:3:true:true:false:false","HAVE_ENOUGH_DATA:4:true:true:false:false"],"constructorOwn":{"media":["NETWORK_EMPTY","NETWORK_IDLE","NETWORK_LOADING","NETWORK_NO_SOURCE","HAVE_NOTHING","HAVE_METADATA","HAVE_CURRENT_DATA","HAVE_FUTURE_DATA","HAVE_ENOUGH_DATA"],"audio":["NETWORK_EMPTY","NETWORK_IDLE","NETWORK_LOADING","NETWORK_NO_SOURCE","HAVE_NOTHING","HAVE_METADATA","HAVE_CURRENT_DATA","HAVE_FUTURE_DATA","HAVE_ENOUGH_DATA"],"video":["NETWORK_EMPTY","NETWORK_IDLE","NETWORK_LOADING","NETWORK_NO_SOURCE","HAVE_NOTHING","HAVE_METADATA","HAVE_CURRENT_DATA","HAVE_FUTURE_DATA","HAVE_ENOUGH_DATA"]},"instanceOwn":{"audio":[],"video":[]},"keysContainConstants":[true,true,true],"inheritedValues":[true,true,true,true]}"#
    );
}

#[test]
fn media_error_constants_are_declared_on_constructor_and_prototype() {
    let mut vm = new_storage_test_vm("https://media-error-constants-declared.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const constants = [
    ["MEDIA_ERR_ABORTED", 1],
    ["MEDIA_ERR_NETWORK", 2],
    ["MEDIA_ERR_DECODE", 3],
    ["MEDIA_ERR_SRC_NOT_SUPPORTED", 4]
  ];
  const descriptorShape = (owner, name, expected) => {
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return [
      name,
      descriptor && descriptor.value,
      descriptor && descriptor.value === expected,
      descriptor && descriptor.enumerable,
      descriptor && descriptor.writable,
      descriptor && descriptor.configurable
    ].join(":");
  };
  const keysContainConstants = owner =>
    Object.keys(owner).some(name =>
      constants.some(([constant]) => constant === name)
    );
  return JSON.stringify({
    constructor: constants.map(([name, value]) =>
      descriptorShape(MediaError, name, value)
    ),
    prototype: constants.map(([name, value]) =>
      descriptorShape(MediaError.prototype, name, value)
    ),
    keysContainConstants: [
      keysContainConstants(MediaError),
      keysContainConstants(MediaError.prototype)
    ],
    constructorMatchesPrototype: constants.every(([name]) =>
      MediaError[name] === MediaError.prototype[name]
    )
  });
})()
"#,
        )
        .expect("MediaError constants descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"constructor":["MEDIA_ERR_ABORTED:1:true:true:false:false","MEDIA_ERR_NETWORK:2:true:true:false:false","MEDIA_ERR_DECODE:3:true:true:false:false","MEDIA_ERR_SRC_NOT_SUPPORTED:4:true:true:false:false"],"prototype":["MEDIA_ERR_ABORTED:1:true:true:false:false","MEDIA_ERR_NETWORK:2:true:true:false:false","MEDIA_ERR_DECODE:3:true:true:false:false","MEDIA_ERR_SRC_NOT_SUPPORTED:4:true:true:false:false"],"keysContainConstants":[true,true],"constructorMatchesPrototype":true}"#
    );
}

#[test]
fn media_error_instance_attributes_are_readonly_prototype_accessors() {
    let mut vm = new_storage_test_vm("https://media-error-attributes-declared.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const shape = name => {
    const descriptor = Object.getOwnPropertyDescriptor(MediaError.prototype, name);
    return [
      typeof descriptor.get,
      descriptor.set === undefined,
      descriptor.enumerable,
      descriptor.configurable
    ].join(":");
  };
  let codeBrand;
  let messageBrand;
  try { Reflect.get(MediaError.prototype, "code", {}); } catch (error) { codeBrand = error.name; }
  try { Reflect.get(MediaError.prototype, "message", {}); } catch (error) { messageBrand = error.name; }
  return [shape("code"), shape("message"), codeBrand, messageBrand].join("|");
})()
"#,
        )
        .expect("MediaError attribute descriptor probe should evaluate");

    assert_eq!(
        result,
        "function:true:true:true|function:true:true:true|TypeError|TypeError"
    );
}

#[test]
fn cue_html_fragments_are_independent_of_later_text_and_dom_edits() {
    let mut vm = new_parsed_test_vm(
        "https://vtt-fragment-snapshot.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const cue = new VTTCue(1, 2, '<b>A</b>');
  const old = cue.getCueAsHTML();
  const first = old.firstChild;
  cue.text = '<i>changed</i>';
  const current = cue.getCueAsHTML();
  first.textContent = 'local';
  const fresh = cue.getCueAsHTML();
  return [
    old !== current, first.localName, current.firstChild.localName,
    current.textContent, fresh.firstChild !== current.firstChild,
    fresh.textContent, old.textContent, cue.text,
  ].join('|');
})()
"#,
        )
        .expect("isolate WebVTT fragments from later cue and DOM edits");
    assert_eq!(result, "true|b|i|changed|true|changed|local|<i>changed</i>");
}

#[test]
fn html_track_element_constants_are_declared_on_constructor_and_prototype() {
    let mut vm = new_storage_test_vm("https://html-track-constants-declared.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const constants = [
    ["NONE", 0],
    ["LOADING", 1],
    ["LOADED", 2],
    ["ERROR", 3]
  ];
  const descriptorShape = (owner, name, expected) => {
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return [
      name,
      descriptor && descriptor.value,
      descriptor && descriptor.value === expected,
      descriptor && descriptor.enumerable,
      descriptor && descriptor.writable,
      descriptor && descriptor.configurable
    ].join(":");
  };
  const track = document.createElement("track");
  return JSON.stringify({
    constructor: constants.map(([name, value]) =>
      descriptorShape(HTMLTrackElement, name, value)
    ),
    prototype: constants.map(([name, value]) =>
      descriptorShape(HTMLTrackElement.prototype, name, value)
    ),
    instanceOwn: constants
      .map(([name]) => name)
      .filter(name => Object.prototype.hasOwnProperty.call(track, name)),
    keysContainConstants: Object.keys(HTMLTrackElement).some(name =>
      constants.some(([constant]) => constant === name)
    ) || Object.keys(HTMLTrackElement.prototype).some(name =>
      constants.some(([constant]) => constant === name)
    ),
    readyStateMatchesNone: track.readyState === HTMLTrackElement.NONE
  });
})()
"#,
        )
        .expect("HTMLTrackElement constants descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"constructor":["NONE:0:true:true:false:false","LOADING:1:true:true:false:false","LOADED:2:true:true:false:false","ERROR:3:true:true:false:false"],"prototype":["NONE:0:true:true:false:false","LOADING:1:true:true:false:false","LOADED:2:true:true:false:false","ERROR:3:true:true:false:false"],"instanceOwn":[],"keysContainConstants":true,"readyStateMatchesNone":true}"#
    );
}

#[test]
fn text_track_metadata_follows_unqualified_owner_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://text-track-owner-attributes.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
        (() => {
          const element = document.createElement('track');
          for (const [name, value] of Object.entries({kind: 'metadata', label: 'other', srclang: 'ru', id: 'foreign'})) {
            element.setAttributeNS('urn:other', name, value);
          }
          const track = element.track;
          const read = () => [track.kind, track.label, track.language, track.id].join('|');
          if (read() !== 'subtitles|||') return false;
          for (const [name, value] of Object.entries({kind: 'captions', label: 'English', srclang: 'en', id: 'english'})) {
            element.setAttributeNS(null, name, value);
          }
          if (read() !== 'captions|English|en|english') return false;
          element.removeAttributeNS(null, 'kind');
          return element.track === track && read() === 'subtitles|English|en|english';
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn track_kind_tokens_match_the_public_track_for_missing_and_invalid_values() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const e = document.createElement('track');
        e.kind = ' captions ';
        const t = e.track;
        for (const [raw, want] of [[' captions ', 'metadata'], ['CAPTIONS','captions'],
                                   ['', 'metadata'], [null, 'subtitles'], ['ChApTeRs','chapters']]) {
            if (raw === null) e.removeAttribute('kind');
            else e.setAttribute('kind', raw);
            if (e.kind !== want || t.kind !== want || t !== e.track) return String(raw);
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn preconfigured_track_keeps_its_identity_when_attached_to_media() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const node = document.createElement('track');
        node.setAttribute('kind', 'CAPTIONS');
        node.setAttribute('label', '字幕');
        node.setAttribute('srclang', 'zh-Hans');
        const track = node.track;
        if ([track.kind, track.label, track.language].join('|') !== 'captions|字幕|zh-Hans') return 'initial';
        const video = document.createElement('video');
        video.appendChild(node);
        if (video.textTracks[0] !== track || node.track !== track) return 'identity';
        node.setAttribute('srclang', 'en');
        node.removeAttribute('label');
        if (track.language !== 'en' || track.label !== '') return 'stale';
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn explicit_mute_preference_survives_default_muted_attribute_changes() {
    let mut vm = new_parsed_test_vm(
        "https://explicit-muted-preference.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const media = document.createElement('audio');
  const read = () => [media.muted, media.defaultMuted, media.hasAttribute('muted')].join();
  media.muted = false;
  media.defaultMuted = true;
  const values = [read()];
  media.muted = true;
  media.removeAttribute('muted');
  values.push(read());
  media.muted = false;
  values.push(read());
  return values.join('|');
})()
"#,
        )
        .expect("separate an explicit mute preference from defaultMuted changes");
    assert_eq!(result, "false,true,true|true,false,false|false,false,false");
}

#[test]
fn element_text_track_kind_uses_the_current_attribute_and_its_missing_default() {
    let mut vm = new_storage_test_vm("https://text-track-kind.test/");
    let kinds = vm
        .eval(
            r#"
(() => {
    const element = document.createElement('track');
    element.kind = 'CAPTIONS';
    const track = element.track;
    const kinds = [track.kind];
    element.removeAttribute('kind');
    kinds.push(track.kind);
    element.setAttribute('kind', 'invalid');
    kinds.push(track.kind);
    element.kind = 'descriptions';
    kinds.push(track.kind);
    kinds.push(document.createElement('video').addTextTrack('chapters').kind);
    return kinds.join('|');
})()
"#,
        )
        .expect("track kind should reflect the current native attribute");
    assert_eq!(kinds, "captions|subtitles|metadata|descriptions|chapters");
}

#[test]
fn media_text_track_surface_is_declared_on_interface_prototypes() {
    let mut vm = new_storage_test_vm("https://media-text-track-declared-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const trackElement = document.createElement('track');
  trackElement.id = 'caption-track';
  video.appendChild(trackElement);
  const elementTrack = trackElement.track;
  const manual = video.addTextTrack('subtitles', 'Manual', 'en');
  manual.mode = 'hidden';
  const cue = new VTTCue(0, 1, 'caption');
  cue.id = 'cue-id';
  manual.addCue(cue);
  const second = new VTTCue(1, 2, 'second');
  second.id = 'second';
  manual.addCue(second);
  const list = video.textTracks;
  const cues = manual.cues;
  const ownFrom = (object, names) =>
    Object.getOwnPropertyNames(object).filter(name => names.includes(name));
  const accessorDescriptor = (object, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(object, name);
    return {
      enumerable: descriptor.enumerable,
      configurable: descriptor.configurable,
      getter: `${descriptor.get.name}:${descriptor.get.length}`,
      setter: descriptor.set ? `${descriptor.set.name}:${descriptor.set.length}` : null
    };
  };
  const methodDescriptor = (object, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(object, name);
    return {
      enumerable: descriptor.enumerable,
      writable: descriptor.writable,
      configurable: descriptor.configurable,
      name: descriptor.value.name,
      length: descriptor.value.length
    };
  };
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  const listSurfaceNames = ['length', 'onchange', 'onaddtrack', 'onremovetrack', 'getTrackById'];
  const cueListSurfaceNames = ['length', 'getCueById'];
  const trackSurfaceNames = [
    'kind', 'label', 'language', 'id', 'mode', 'cues', 'activeCues',
    'oncuechange', 'addCue', 'removeCue'
  ];
  const secondLookupBeforeRemove = cues.getCueById('second') === second;
  manual.removeCue(second);
  const mode = Object.getOwnPropertyDescriptor(TextTrack.prototype, 'mode');
  mode.set.call(manual, 'showing');

  return JSON.stringify({
    own: {
      list: ownFrom(list, listSurfaceNames),
      cues: ownFrom(cues, cueListSurfaceNames),
      track: ownFrom(manual, trackSurfaceNames)
    },
    prototypes: {
      list: ownFrom(TextTrackList.prototype, listSurfaceNames),
      cues: ownFrom(TextTrackCueList.prototype, cueListSurfaceNames),
      track: ownFrom(TextTrack.prototype, trackSurfaceNames)
    },
    chains: [
      Object.getPrototypeOf(TextTrackList.prototype) === EventTarget.prototype,
      Object.getPrototypeOf(TextTrack.prototype) === EventTarget.prototype
    ],
    accessors: {
      listLength: accessorDescriptor(TextTrackList.prototype, 'length'),
      onchange: accessorDescriptor(TextTrackList.prototype, 'onchange'),
      onaddtrack: accessorDescriptor(TextTrackList.prototype, 'onaddtrack'),
      cueListLength: accessorDescriptor(TextTrackCueList.prototype, 'length'),
      mode: accessorDescriptor(TextTrack.prototype, 'mode'),
      oncuechange: accessorDescriptor(TextTrack.prototype, 'oncuechange')
    },
    methods: {
      getTrackById: methodDescriptor(TextTrackList.prototype, 'getTrackById'),
      getCueById: methodDescriptor(TextTrackCueList.prototype, 'getCueById'),
      addCue: methodDescriptor(TextTrack.prototype, 'addCue'),
      removeCue: methodDescriptor(TextTrack.prototype, 'removeCue')
    },
    borrowed: [
      Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'length').get.call(list),
      Object.getOwnPropertyDescriptor(TextTrackCueList.prototype, 'length').get.call(cues),
      mode.get.call(manual)
    ],
    forged: [
      probe(() => mode.get.call({})),
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'length').get.call({})
      ),
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackCueList.prototype, 'getCueById')
          .value.call({}, 'cue-id')
      )
    ],
    crossBrand: [
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'length').get.call(cues)
      ),
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackCueList.prototype, 'length').get.call(list)
      ),
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'getTrackById')
          .value.call(cues, 'cue-id')
      ),
      probe(() =>
        Object.getOwnPropertyDescriptor(TextTrackCueList.prototype, 'getCueById')
          .value.call(list, 'caption-track')
      )
    ],
    getTrackByIdBehavior: [
      list.getTrackById('caption-track') === elementTrack,
      list.getTrackById('missing') === null
    ],
    getCueByIdBehavior: [
      cues.getCueById('cue-id') === cue,
      secondLookupBeforeRemove,
      cues.getCueById('second') === null,
      second.track === null
    ]
  });
})()
"#,
        )
        .expect("media text track declared surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"own":{"list":[],"cues":[],"track":[]},"prototypes":{"list":["length","onchange","onaddtrack","onremovetrack","getTrackById"],"cues":["length","getCueById"],"track":["kind","id","label","language","mode","cues","activeCues","oncuechange","addCue","removeCue"]},"chains":[true,true],"accessors":{"listLength":{"enumerable":true,"configurable":true,"getter":"get length:0","setter":null},"onchange":{"enumerable":true,"configurable":true,"getter":"get onchange:0","setter":"set onchange:1"},"onaddtrack":{"enumerable":true,"configurable":true,"getter":"get onaddtrack:0","setter":"set onaddtrack:1"},"cueListLength":{"enumerable":true,"configurable":true,"getter":"get length:0","setter":null},"mode":{"enumerable":true,"configurable":true,"getter":"get mode:0","setter":"set mode:1"},"oncuechange":{"enumerable":true,"configurable":true,"getter":"get oncuechange:0","setter":"set oncuechange:1"}},"methods":{"getTrackById":{"enumerable":true,"writable":true,"configurable":true,"name":"getTrackById","length":1},"getCueById":{"enumerable":true,"writable":true,"configurable":true,"name":"getCueById","length":1},"addCue":{"enumerable":true,"writable":true,"configurable":true,"name":"addCue","length":1},"removeCue":{"enumerable":true,"writable":true,"configurable":true,"name":"removeCue","length":1}},"borrowed":[2,1,"showing"],"forged":["TypeError","TypeError","TypeError"],"crossBrand":["TypeError","TypeError","TypeError","TypeError"],"getTrackByIdBehavior":[true,true],"getCueByIdBehavior":[true,true,true,true]}"#
    );
}

#[test]
fn track_event_track_uses_prototype_private_slot() {
    let mut vm = new_storage_test_vm("https://track-event-private-slot.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const first = video.addTextTrack('subtitles', 'First', 'en');
  const second = video.addTextTrack('captions', 'Second', 'en');
  const event = new TrackEvent('addtrack', { track: first });
  const empty = new TrackEvent('addtrack');
  const descriptor = Object.getOwnPropertyDescriptor(TrackEvent.prototype, 'track');
  const ownBefore = Object.getOwnPropertyNames(event).filter(name => name === 'track');
  event.track = second;
  const fake = { track: second };
  let fakeTrackThrowsTypeError = false;
  try { descriptor.get.call(fake); }
  catch (error) { fakeTrackThrowsTypeError = error instanceof TypeError; }

  return JSON.stringify({
    hasGetter: typeof descriptor.get === 'function',
    getterName: descriptor.get.name,
    getterLength: descriptor.get.length,
    hasSetter: 'set' in descriptor && descriptor.set === undefined,
    enumerable: descriptor.enumerable,
    configurable: descriptor.configurable,
    ownBefore,
    trackAfterAssignment: event.track === first,
    assignmentCreatedOwn: Object.prototype.hasOwnProperty.call(event, 'track'),
    emptyTrackIsNull: empty.track === null,
    fakeTrackThrowsTypeError
  });
})()
"#,
        )
        .expect("TrackEvent private slot probe should evaluate");

    assert_eq!(
        result,
        r#"{"hasGetter":true,"getterName":"get track","getterLength":0,"hasSetter":true,"enumerable":true,"configurable":true,"ownBefore":[],"trackAfterAssignment":true,"assignmentCreatedOwn":false,"emptyTrackIsNull":true,"fakeTrackThrowsTypeError":true}"#
    );
}

#[test]
fn media_list_id_lookups_require_an_argument_before_string_conversion() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const video = document.createElement('video');
        const el = document.createElement('track');
        el.id = 'undefined';
        video.appendChild(el);
        const track = el.track;
        track.mode = 'hidden';
        const cue = new VTTCue(0, 1, 'caption');
        cue.id = 'undefined';
        track.addCue(cue);
        for (const [list, key, expected] of [[track.cues, 'getCueById', cue],
                                             [video.textTracks, 'getTrackById', track]]) {
            try { list[key](); return key + ' omitted'; }
            catch (e) { if (!(e instanceof TypeError)) return key + ' type'; }
            if (list[key](undefined) !== expected) return key + ' undefined';
            const marker = {};
            try { list[key]({toString() { throw marker; }}); return key + ' conversion'; }
            catch (e) { if (e !== marker) return key + ' exception'; }
            if (list[key]('missing') !== null) return key + ' miss';
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn text_track_reuses_its_cue_list_after_mutations_while_disabled() {
    let mut vm = new_parsed_test_vm(
        "https://cue-list-disabled-interval.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const track = document.createElement('video').addTextTrack('metadata');
  const cue = new VTTCue(1, 3, 'first');
  track.addCue(cue);
  const saved = track.cues;
  track.mode = 'disabled';
  const hidden = track.cues === null;
  cue.id = 'renamed';
  const next = new VTTCue(2, 5, 'second');
  track.addCue(next);
  track.mode = 'hidden';
  return [
    hidden, saved === track.cues, saved.length,
    saved.getCueById('renamed') === cue, saved[1] === next,
  ].join('|');
})()
"#,
        )
        .expect("retain cue list identity across a disabled interval");
    assert_eq!(result, "true|true|2|true|true");
}

#[test]
fn media_text_track_reflection_and_cue_list_indexing_match_wpt_edges() {
    let mut vm = new_storage_test_vm("https://media-text-track-wpt-edges.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const emptySrcTrack = document.createElement('track');
  emptySrcTrack.src = '';
  const emptyTrackSrc = `${emptySrcTrack.src}:${emptySrcTrack.getAttribute('src')}`;

  const track = document.createElement('track');
  track.label = 'bar';
  track.srclang = 'en';
  video.appendChild(track);
  const elementTrack = track.track;
  track.removeAttribute('label');
  track.removeAttribute('srclang');
  const reflected = `${elementTrack.label}:${elementTrack.language}`;

  const manual = video.addTextTrack('subtitles');
  const cues = manual.cues;
  let strictCreate = 'no-throw';
  try {
    Function('cues', '"use strict"; cues[0] = "x";')(cues);
  } catch (error) {
    strictCreate = error.name;
  }
  cues[0] = 'x';
  const emptyIndex = cues[0] === undefined;

  const first = new VTTCue(0, 1, 'first');
  first.id = 'first';
  const second = new VTTCue(1, 2, 'second');
  second.id = 'second';
  manual.addCue(first);
  manual.addCue(second);
  second.startTime = 0;
  const tieOrder = `${cues[0].id}:${cues[1].id}`;
  let strictSet = 'no-throw';
  try {
    Function('cues', '"use strict"; cues[0] = "x";')(cues);
  } catch (error) {
    strictSet = error.name;
  }
  cues[0] = 'x';
  const retained = cues[0] === second;
  manual.removeCue(second);
  manual.removeCue(first);
  const removedIndex = cues[0] === undefined;

  return [emptyTrackSrc, reflected, strictCreate, emptyIndex, tieOrder, strictSet, retained, removedIndex].join('|');
})()
"#,
        )
        .expect("media text track WPT edge probe should evaluate");

    assert_eq!(
        result,
        "https://media-text-track-wpt-edges.test/:|:|TypeError|true|second:first|TypeError|true|true"
    );
}
#[tokio::test]
async fn media_text_track_data_src_loads_after_media_parent_and_clears_cues() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-text-track-loading.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  const source = 'data:text/vtt,WEBVTT%0A%0A2%0A00%3A00%3A02.000%20--%3E%2000%3A00%3A03.000%0Atwo%0A%0A1%0A00%3A00%3A00.000%20--%3E%2000%3A00%3A01.000%0Aone';
  const video = document.createElement('video');
  const track = document.createElement('track');
  track.src = source;
  track.default = true;
  const beforeParent = track.readyState;
  video.appendChild(track);
  const beforePreferenceTask = track.track.cues === null;
  video.play();
  globalThis.__lmTrackLoadProbe = { track };
  return [beforeParent, beforePreferenceTask, track.readyState, track.track.mode].join('|');
})()
"#,
        )
        .expect("media text track data source setup should evaluate");

    assert_eq!(before, "0|true|0|disabled");

    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track load-start networking turn")
    );
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track terminal networking turn")
    );

    let after_first_load = vm
        .eval(
            r#"
(() => {
  const track = globalThis.__lmTrackLoadProbe.track;
  const cues = track.track.cues;
  const loaded = `${track.readyState}:${cues.length}:${cues[0].id}:${cues[1].id}`;
  const cue = new VTTCue(1.5, 2, 'middle');
  cue.id = 'middle';
  track.track.addCue(cue);
  const sorted = `${cues.length}:${cues[1].id}`;
  track.src = 'data:text/vtt,WEBVTT';
  globalThis.__lmTrackLoadProbe.cues = cues;
  return [loaded, sorted, cues.length, track.readyState, track.track.cues === cues].join('|');
})()
"#,
        )
        .expect("media text track data source should load and clear cues");

    assert_eq!(after_first_load, "2:2:1:2|3:middle|0|0|true");

    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track reload-start networking turn")
    );
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track reload terminal networking turn")
    );

    let after_second_load = vm
        .eval(
            r#"
(() => {
  const track = globalThis.__lmTrackLoadProbe.track;
  const cues = globalThis.__lmTrackLoadProbe.cues;
  return [track.readyState, cues.length, track.track.cues === cues].join('|');
})()
"#,
        )
        .expect("media text track empty source should finish loading");

    assert_eq!(after_second_load, "2|0|true");

    let before_missing_source = vm
        .eval(
            r#"
(() => {
  const track = globalThis.__lmTrackLoadProbe.track;
  globalThis.__lmTrackLoadProbe.errors = 0;
  track.addEventListener('error', () => globalThis.__lmTrackLoadProbe.errors += 1);
  track.removeAttribute('src');
  return `${track.readyState}:${globalThis.__lmTrackLoadProbe.errors}`;
})()
"#,
        )
        .expect("removing the text-track source should queue failure");
    assert_eq!(before_missing_source, "0:0");

    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("missing text-track source start should settle")
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::TextTrackLoad,
            &loader,
        )
        .await
        .expect("missing text-track source failure should settle")
    );
    assert_eq!(
        vm.eval(
            "`${globalThis.__lmTrackLoadProbe.track.readyState}:${globalThis.__lmTrackLoadProbe.errors}`"
        )
        .expect("missing text-track source state should evaluate"),
        "3:1"
    );
}

#[tokio::test]
async fn text_track_blob_url_is_resolved_when_src_is_set() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-track-blob.test/",
        &loader,
    );
    vm.eval(
        r#"
        const video = document.createElement('video');
        const track = document.createElement('track');
        const events = [];
        const makeURL = text => URL.createObjectURL(new Blob([
          'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n' + text + '\n'
        ], { type: 'text/vtt' }));
        const first = makeURL('first');
        track.src = first;
        URL.revokeObjectURL(first);
        video.appendChild(track);
        track.onload = () => events.push(track.track.cues[0].text);
        track.onerror = () => events.push('error');
        track.track.mode = 'hidden';
        "#,
    )
    .expect("enable the track after revocation");

    for (setup, expected) in [
        ("", "2|first"),
        // Change the track URL while keeping the same Blob lookup key.
        ("track.src = first + '#again'", "3|first,error"),
        (
            "const next = makeURL('next'); track.setAttribute('src', next); URL.revokeObjectURL(next)",
            "2|first,error,next",
        ),
    ] {
        vm.eval(setup).expect("set the next track source");
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "[track.readyState, events.join(',')].join('|')",
            expected,
            "track state and events after Blob URL revocation",
        )
        .await;
    }
}

#[tokio::test]
async fn media_text_track_load_honors_media_src_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-track-csp.test/",
        &loader,
    );
    vm.set_response_content_security_policies(&["media-src 'self'".to_owned()]);

    vm.eval(
        r#"
(() => {
  globalThis.__lmTrackCspEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmTrackCspEvents.push(`csp:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const video = document.createElement('video');
  const track = document.createElement('track');
  track.default = true;
  track.addEventListener('load', () => __lmTrackCspEvents.push('load'));
  track.addEventListener('error', () => __lmTrackCspEvents.push('error'));
  video.appendChild(track);
  (document.body || document.documentElement || document).appendChild(video);
  track.src = 'data:text/vtt,WEBVTT';
  globalThis.__lmTrackCspElement = track;
})()
"#,
    )
    .expect("text track CSP setup should evaluate");

    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track CSP load-start networking turn"),
        "track source should queue one typed load-start task"
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::TextTrackLoad,
            &loader,
        )
        .await
        .expect("text-track CSP failure terminal DOM-manipulation turn"),
        "blocked track source should queue one typed failure terminal task"
    );

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  events: __lmTrackCspEvents.sort(),
  readyState: __lmTrackCspElement.readyState,
  cueCount: __lmTrackCspElement.track.cues.length,
})"#,
        )
        .expect("text track CSP result should evaluate"),
        r#"{"events":["csp:media-src:data","error"],"readyState":3,"cueCount":0}"#
    );
}

#[tokio::test]
async fn media_text_track_list_addtrack_events_are_queued() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-text-track-addtrack.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const trackElement = document.createElement('track');
  video.appendChild(trackElement);
  const first = trackElement.track;
  const list = video.textTracks;
  const events = [];
  list.onaddtrack = event => {
    events.push([
      event.target === list,
      event instanceof TrackEvent,
      event.track === (events.length === 0 ? first : video.textTracks[1])
    ].join(':'));
    if (events.length === 1) {
      video.addTextTrack('captions', 'Caption Track', 'en');
    }
  };
  globalThis.__lmTrackListAddTrackProbe = { video, first, list, events };
  return [list.length, events.length].join('|');
})()
"#,
        )
        .expect("media text track addtrack setup should evaluate");

    assert_eq!(before, "1|0");

    run_next_page_media_element_event_for_test(&mut vm, &loader, "first addtrack event turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "second addtrack event turn")
        .await;

    let after = vm
        .eval(
            r#"
(() => {
  const probe = globalThis.__lmTrackListAddTrackProbe;
  return [probe.list.length, probe.events.join('|')].join('|');
})()
"#,
        )
        .expect("media text track addtrack events should fire");

    assert_eq!(after, "2|true:true:true|true:true:true");
}

#[tokio::test]
async fn media_remove_text_track_queues_one_event_and_detaches_the_track() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://remove-track-events.test/",
        &loader,
    );
    let initial = vm
        .eval(
            r#"
        const audio = document.createElement('audio');
        const list = audio.textTracks;
        const events = [];
        list.onaddtrack = list.onremovetrack = list.onchange = event => {
          events.push([event.type, event.target === list, event.track === track,
                       event instanceof TrackEvent, event.isTrusted].join(':'));
        };
        const track = audio.addTextTrack('metadata');
        const cue = new VTTCue(0, 1, 'retained');
        track.addCue(cue);
        audio.removeTextTrack(track);
        track.mode = 'showing';
        if (track.cues[0] !== cue || cue.track !== track) throw Error('lost cue');
        [list.length, events.length].join(':')
    "#,
        )
        .unwrap();
    assert_eq!(initial, "0:0");
    for event in ["addtrack", "removetrack"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, event).await;
        assert_eq!(
            vm.eval("events.shift()").unwrap(),
            format!("{event}:true:true:true:true")
        );
    }
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn media_ratechange_queues_one_task_per_effective_rate_change() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://media-rate.test/", &loader);
    let initial = vm
        .eval(
            r#"
        const audio = document.createElement('audio');
        const video = document.createElement('video');
        const changes = [];
        for (const media of [audio, video]) {
            media.addEventListener('ratechange', () => changes.push(media.localName));
            media.defaultPlaybackRate = 1;
            media.defaultPlaybackRate = 1.5;
            media.defaultPlaybackRate = 1.5;
            media.playbackRate = 1;
            media.playbackRate = 2;
            media.playbackRate = 2;
        }
        changes.length
    "#,
        )
        .unwrap();
    assert_eq!(initial, "0");
    for _ in 0..4 {
        run_next_page_media_element_event_for_test(&mut vm, &loader, "ratechange").await;
    }
    assert_eq!(
        vm.eval("changes.join('|')").unwrap(),
        "audio|audio|video|video"
    );
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn media_text_track_mode_change_notifications_are_coalesced() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-text-track-change.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  const media = document.createElement('video');
  const first = media.addTextTrack('subtitles');
  const second = media.addTextTrack('captions');
  first.mode = 'showing';
  first.mode = 'hidden';
  second.mode = 'disabled';
  second.mode = 'disabled';

  const list = media.textTracks;
  const events = [];
  globalThis.__trackChangeEvents = events;
  globalThis.__trackChangeDone = false;
  media.addEventListener('volumechange', () => __trackChangeDone = true, {once: true});
  list.onchange = event => {
    events.push([
      first.mode, second.mode, event.target === list,
      event instanceof Event, event.isTrusted, 'track' in event
    ].join(':'));
    if (events.length === 1) first.mode = 'showing';
    if (events.length === 2) media.volume = 0.5;
  };
  return events.length;
})()
"#,
        )
        .expect("mode changes should queue a text track list notification");
    assert_eq!(before, "0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__trackChangeDone",
        "true",
        "the first change handler should be able to schedule another notification",
    )
    .await;

    assert_eq!(
        vm.eval("__trackChangeEvents.join('|')").unwrap(),
        "hidden:disabled:true:true:true:false|showing:disabled:true:true:true:false"
    );
}

#[tokio::test]
async fn media_text_track_lists_follow_atomic_moves_and_removal() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-text-track-list-moves.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  const from = document.body.appendChild(document.createElement('video'));
  const to = document.body.appendChild(document.createElement('video'));
  const first = from.textTracks;
  const second = to.textTracks;
  const element = document.createElement('track');
  const track = element.track;
  const events = [];
  globalThis.__trackMembershipEvents = events;
  for (const [label, list] of [['first', first], ['second', second]]) {
    for (const type of ['addtrack', 'removetrack']) {
      list.addEventListener(type, event => {
        events.push([
          label, event.type, event.target === list, event instanceof TrackEvent,
          event.isTrusted, event.track === track
        ].join(':'));
      });
    }
  }
  from.appendChild(element);
  const added = first[0] === track && first.length === 1;
  to.moveBefore(element, null);
  const moved = first.length === 0 && second[0] === track && second.length === 1;
  element.remove();
  return [added, moved, second.length === 0, events.length].join(':');
})()
"#,
        )
        .expect("retained lists should update as the track moves");
    assert_eq!(before, "true:true:true:0");

    for phase in [
        "addition",
        "old media removal",
        "new media addition",
        "removal",
    ] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }

    assert_eq!(
        vm.eval("__trackMembershipEvents.join('|')").unwrap(),
        concat!(
            "first:addtrack:true:true:true:true|first:removetrack:true:true:true:true|",
            "second:addtrack:true:true:true:true|second:removetrack:true:true:true:true"
        )
    );
}

#[tokio::test]
async fn media_active_cues_update_after_media_load_and_play() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-active-cues.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const video = document.createElement('video');
  const track = video.addTextTrack('subtitles');
  const first = new VTTCue(0, 1, 'first');
  const second = new VTTCue(1, 2, 'second');
  track.addCue(first);
  track.addCue(second);
  track.mode = 'showing';
  const active = track.activeCues;
  globalThis.__lmActiveCueProbe = { video, track, active, loaded: false };
  video.onloadeddata = () => {
    const beforePlay = `${active.length}:${video.readyState}`;
    video.play();
    const afterPlay = `${active.length}:${active[0] && active[0].text}`;
    const third = new VTTCue(0, 2, 'third');
    track.addCue(third);
    globalThis.__lmActiveCueProbe.result = [
      beforePlay,
      afterPlay,
      `${active.length}:${active[0].text}:${active[1].text}`
    ].join('|');
    globalThis.__lmActiveCueProbe.loaded = true;
  };
  document.body.appendChild(video);
  video.src = 'data:video/webm;base64,AA==';
  return `${active.length}:${globalThis.__lmActiveCueProbe.loaded}`;
})()
"#,
        )
        .expect("media active cue setup should evaluate");

    assert_eq!(before, "0:false");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__lmActiveCueProbe.loaded",
        "true",
        "loadeddata should run the media active cue probe",
    )
    .await;

    let after = vm
        .eval(
            r#"
[
  globalThis.__lmActiveCueProbe.loaded,
  globalThis.__lmActiveCueProbe.result
].join('|')
"#,
        )
        .expect("media active cue result should evaluate");

    assert_eq!(after, "true|0:2|1:first|2:third:first");
}

#[tokio::test]
async fn default_track_eligibility_uses_current_unqualified_attributes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://elements.test/", &loader);
    vm.eval(
        r#"
        const video = document.createElement('video');
        (document.body || document.documentElement || document).appendChild(video);
        // Queue selection on the first track, then remove its default before the task runs.
        const tracks = ['removed', 'foreign', 'showing', 'chapters'].map(name => {
            const element = document.createElement('track');
            element.setAttributeNS('urn:test', 'default', '');
            element.setAttributeNS('urn:test', 'kind', 'metadata');
            video.append(element);
            if (name !== 'foreign') element.default = true;
            if (name === 'removed') element.default = false;
            if (name === 'chapters') element.kind = 'ChApTeRs';
            return element.track;
        });
        "#,
    )
    .unwrap();
    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    let modes = vm
        .eval("tracks.map(track => track.mode).join('|')")
        .unwrap();
    assert_eq!(modes, "disabled|disabled|showing|hidden");
}

#[tokio::test]
async fn default_metadata_and_chapter_tracks_load_in_hidden_mode() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://default-text-track-modes.test/",
        &loader,
    );
    vm.eval(
        r#"
(() => {
    const media = document.createElement('video');
    (document.body || document.documentElement || document).appendChild(media);
    const kinds = ['metadata', 'chapters', 'captions', 'descriptions'];
    globalThis.__defaultTextTracksForMode = kinds.map(kind => {
        const node = document.createElement('track');
        node.kind = kind;
        node.default = true;
        media.appendChild(node);
        return node.track;
    });
})()
"#,
    )
    .expect("default tracks should initialize");

    run_page_text_track_selection_for_test(&mut vm, &loader).await;

    let modes = vm
        .eval("__defaultTextTracksForMode.map(track => track.mode).join('|')")
        .expect("default tracks should use their kind's mode");
    assert_eq!(modes, "hidden|hidden|showing|showing");
}

#[tokio::test]
async fn paused_media_seek_updates_active_cues_at_boundary() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://paused-media-active-cues.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;

    let before = vm
        .eval(
            r#"
(() => {
  const media = __seekReadyMedia;
  const track = media.addTextTrack('subtitles');
  track.mode = 'hidden';
  track.addCue(new VTTCue(0, 1, 'ending'));
  track.addCue(new VTTCue(1, 1, 'empty'));
  const starting = new VTTCue(1, 2, 'starting');
  track.addCue(starting);
  const active = track.activeCues;
  globalThis.__pausedCueResult = 'pending';
  media.addEventListener('seeked', () => {
    globalThis.__pausedCueResult = [media.paused, active.length, active[0] === starting].join(':');
  }, { once: true });
  globalThis.__pausedActiveCues = active;
  media.currentTime = 1;
  return active.length;
})()
"#,
        )
        .expect(
            "a paused seek should start with the poster still represented by an empty cue list",
        );
    assert_eq!(before, "0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__pausedCueResult",
        "true:1:true",
        "seeked should observe only the cue starting at the new playback position",
    )
    .await;

    assert_eq!(
        vm.eval("__seekReadyMedia.load(); __pausedActiveCues.length")
            .expect("loading a new resource should clear the live list of active cues"),
        "0"
    );
}

#[tokio::test]
async fn media_seek_queues_cue_events_in_track_order() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://media-seek-cue-events.test/",
        &loader,
    );
    load_video_metadata_for_seek_test(&mut vm, &loader).await;
    vm.eval(
        r#"
(() => {
  const media = __seekReadyMedia;
  document.body.appendChild(media);
  const element = media.appendChild(document.createElement('track'));
  globalThis.__cueSeekElement = element;
  globalThis.__cueSeekTrackLoaded = false;
  element.addEventListener('load', () => __cueSeekTrackLoaded = true, { once: true });
  element.src = 'data:text/vtt,WEBVTT%0A%0A';
  element.track.mode = 'hidden';
})()
"#,
    )
    .expect("an empty text track should start loading");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__cueSeekTrackLoaded",
        "true",
        "the track should finish loading before adding cues",
    )
    .await;

    let immediately = vm
        .eval(
            r#"
(() => {
  const media = __seekReadyMedia;
  const element = __cueSeekElement;
  const first = element.track;
  const second = media.addTextTrack('metadata');
  const order = [];
  globalThis.__cueSeek = {order, first, element, done: false};
  const observe = (target, type, name) => {
    target.addEventListener(type, event => {
      order.push(event.target === target && event.isTrusted ? name : 'unexpected event');
    });
  };
  for (const [track, label] of [[second, 'second'], [first, 'first']]) {
    const cue = new VTTCue(1, 2, label);
    track.addCue(cue);
    observe(cue, 'enter', label + ' enter');
    observe(track, 'cuechange', label + ' change');
  }
  observe(element, 'cuechange', 'element change');
  const skipped = new VTTCue(0.25, 0.25, 'skipped');
  first.addCue(skipped);
  observe(skipped, 'enter', 'skipped enter');
  observe(skipped, 'exit', 'skipped exit');
  media.addEventListener('seeked', () => {
    order.push('seeked');
    globalThis.__cueSeek.done = true;
  }, { once: true });
  media.currentTime = 1;
  return order.length;
})()
"#,
        )
        .expect("a seek should enqueue cue events");
    assert_eq!(immediately, "0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__cueSeek.done",
        "true",
        "seeked should run after the queued cue events",
    )
    .await;

    assert_eq!(
        vm.eval("__cueSeek.order.join('|')").unwrap(),
        "first enter|second enter|first change|element change|second change|seeked"
    );
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const {first, element} = __cueSeek;
  const before = first.activeCues.length;
  const previous = element.parentNode;
  const next = document.body.appendChild(document.createElement('video'));
  next.moveBefore(element, null);
  const moved = first.activeCues.length;
  previous.moveBefore(element, null);
  const returned = first.activeCues.length;
  element.remove();
  return [before, moved, returned, first.activeCues.length].join(':');
})()
"#,
        )
        .expect("a text track should use its new media timeline when moved"),
        "1:0:1:0"
    );
}

#[tokio::test]
async fn default_track_inserted_while_playing_refreshes_active_cues() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://default-track-active-cues.test/",
        &loader,
    );

    let before = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const video = document.createElement('video');
  document.body.appendChild(video);
  video.play();
  const trackElement = document.createElement('track');
  trackElement.default = true;
  trackElement.src = 'data:text/vtt,WEBVTT%0A%0A00%3A00%3A00.000%20--%3E%2000%3A00%3A01.000%0Aactive';
  video.appendChild(trackElement);
  globalThis.__lmDefaultTrackProbe = {
    track: trackElement.track,
    beforeMode: trackElement.track.mode,
    beforeActive: trackElement.track.activeCues
  };
  return `${globalThis.__lmDefaultTrackProbe.beforeMode}:${globalThis.__lmDefaultTrackProbe.beforeActive}`;
})()
"#,
        )
        .expect("default text track setup should evaluate");

    assert_eq!(before, "disabled:null");

    for event_type in ["play", "waiting"] {
        assert!(
            vm.run_next_media_element_event_of_kind_for_test(
                crate::page_task_queue::RendererPageMediaElementEventTaskKind::Playback,
                &loader,
            )
            .await
            .expect("playback task should execute"),
            "{event_type} should precede the inserted track's tasks"
        );
    }
    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("default text-track load-start networking turn")
    );
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("default text-track terminal networking turn")
    );

    let after = vm
        .eval(
            r#"
[
  globalThis.__lmDefaultTrackProbe.track.mode,
  globalThis.__lmDefaultTrackProbe.track.activeCues.length,
  globalThis.__lmDefaultTrackProbe.track.activeCues[0].text
].join('|')
"#,
        )
        .expect("default text track active cue result should evaluate");

    assert_eq!(after, "showing|1|active");
}
#[test]
fn vtt_cue_get_cue_as_html_returns_text_fragment() {
    let mut vm = new_storage_test_vm("https://vtt-cue-html.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const empty = new VTTCue(0, 1, '');
  const emptyFragment = empty.getCueAsHTML();
  const text = new VTTCue(0, 1, 'hello');
  const textFragment = text.getCueAsHTML();
  return [
    emptyFragment instanceof DocumentFragment,
    emptyFragment.childNodes.length,
    emptyFragment.firstChild === null,
    textFragment.firstChild instanceof Text,
    textFragment.firstChild.data,
    textFragment.textContent,
    textFragment.childNodes.length
  ].join('|');
})()
"#,
        )
        .expect("VTTCue getCueAsHTML probe should evaluate");

    // WebVTT 6.4 returns the initially empty node list for empty input.
    assert_eq!(result, "true|0|true|true|hello|hello|1");
}
#[test]
fn vtt_cue_get_cue_as_html_builds_supported_markup_fragment() {
    let mut vm = new_storage_test_vm("https://vtt-cue-markup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const cue = new VTTCue(0, 1, 'A <b>bold</b> <i.larger>italic</i> <ruby>Bear<rt>bear</rt></ruby> <c.red.upper>class</c> <v.blue Speaker>voice</v>');
  const fragment = cue.getCueAsHTML();
  const b = fragment.querySelector('b');
  const i = fragment.querySelector('i');
  const ruby = fragment.querySelector('ruby');
  const rt = fragment.querySelector('rt');
  const spans = fragment.querySelectorAll('span');
  return [
    fragment.textContent,
    b && b.textContent,
    i && i.className,
    ruby && ruby.textContent,
    rt && rt.textContent,
    spans[0] && spans[0].className,
    spans[1] && spans[1].className,
    spans[1] && spans[1].title
  ].join('|');
})()
"#,
        )
        .expect("VTTCue getCueAsHTML markup probe should evaluate");

    assert_eq!(
        result,
        "A bold italic Bearbear class voice|bold|larger|Bearbear|bear|red upper|blue|Speaker"
    );
}

#[test]
fn vtt_cue_surface_is_declared_on_interface_prototypes() {
    let mut vm = new_storage_test_vm("https://vtt-cue-declared-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const cue = new VTTCue(1, 2, 'hello');
  const expectedNames = [
    'addEventListener',
    'removeEventListener',
    'dispatchEvent',
    'startTime',
    'endTime',
    'text',
    'id',
    'vertical',
    'snapToLines',
    'line',
    'position',
    'size',
    'align',
    'getCueAsHTML',
    'pauseOnExit',
    'onenter',
    'onexit',
    'track'
  ];
  const descriptor = (object, name) => {
    const desc = Object.getOwnPropertyDescriptor(object, name);
    if (Object.prototype.hasOwnProperty.call(desc, 'value')) {
      return {
        enumerable: desc.enumerable,
        writable: desc.writable,
        configurable: desc.configurable,
        value: desc.value,
        name: typeof desc.value === 'function' ? desc.value.name : undefined,
        length: typeof desc.value === 'function' ? desc.value.length : undefined
      };
    }
    return {
      enumerable: desc.enumerable,
      configurable: desc.configurable,
      hasGetter: typeof desc.get === 'function',
      hasSetter: typeof desc.set === 'function'
    };
  };
  cue.onenter = () => {};
  const onenterAssigned = typeof cue.onenter === 'function';
  cue.onenter = undefined;
  const onenterUndefined = cue.onenter === null;
  const startTime = Object.getOwnPropertyDescriptor(TextTrackCue.prototype, 'startTime');
  const text = Object.getOwnPropertyDescriptor(VTTCue.prototype, 'text');
  const getCueAsHTML =
    Object.getOwnPropertyDescriptor(VTTCue.prototype, 'getCueAsHTML').value;
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  startTime.set.call(cue, 1.5);
  return JSON.stringify({
    ownNames: Object.getOwnPropertyNames(cue).filter(name => expectedNames.includes(name)),
    ownKeys: Object.keys(cue).filter(name => expectedNames.includes(name)),
    internalNames: Object.getOwnPropertyNames(cue)
      .filter(name => name.startsWith('__moli')).sort(),
    textTrackCueNames: Object.getOwnPropertyNames(TextTrackCue.prototype)
      .filter(name => expectedNames.includes(name)),
    vttCueNames: Object.getOwnPropertyNames(VTTCue.prototype)
      .filter(name => expectedNames.includes(name)),
    chains: [
      Object.getPrototypeOf(VTTCue.prototype) === TextTrackCue.prototype,
      Object.getPrototypeOf(TextTrackCue.prototype) === EventTarget.prototype,
      cue instanceof EventTarget
    ],
    startTime: descriptor(TextTrackCue.prototype, 'startTime'),
    text: descriptor(VTTCue.prototype, 'text'),
    getCueAsHTML: descriptor(VTTCue.prototype, 'getCueAsHTML'),
    pauseOnExit: descriptor(TextTrackCue.prototype, 'pauseOnExit'),
    onenter: descriptor(TextTrackCue.prototype, 'onenter'),
    track: descriptor(TextTrackCue.prototype, 'track'),
    borrowedStartTime: startTime.get.call(cue),
    forged: [
      probe(() => startTime.get.call({})),
      probe(() => text.set.call({}, 'forged')),
      probe(() => getCueAsHTML.call({}))
    ],
    defaults: [
      cue.startTime,
      cue.endTime,
      cue.text,
      cue.id,
      cue.vertical,
      cue.snapToLines,
      cue.line,
      cue.position,
      cue.size,
      cue.align,
      cue.pauseOnExit,
      cue.onexit === null,
      cue.track === null,
      cue.getCueAsHTML().textContent
    ],
    onenterAssigned,
    onenterUndefined
  });
})()
"#,
        )
        .expect("VTTCue declared surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"ownNames":[],"ownKeys":[],"internalNames":[],"textTrackCueNames":["track","id","startTime","endTime","pauseOnExit","onenter","onexit"],"vttCueNames":["vertical","snapToLines","line","position","size","align","getCueAsHTML","text"],"chains":[true,true,true],"startTime":{"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"text":{"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"getCueAsHTML":{"enumerable":true,"writable":true,"configurable":true,"name":"getCueAsHTML","length":0},"pauseOnExit":{"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"onenter":{"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"track":{"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"borrowedStartTime":1.5,"forged":["TypeError","TypeError","TypeError"],"defaults":[1.5,2,"hello","","",true,"auto","auto",100,"center",false,true,true,"hello"],"onenterAssigned":true,"onenterUndefined":true}"#
    );
}

#[test]
fn script_type_and_language_classification_matches_wpt_matrix() {
    let mut vm = new_storage_test_vm("https://script-type-language.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const failures = [];
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  const placeholder = document.createElement('div');
  document.documentElement.appendChild(placeholder);
  window.ran = false;
  const probe = (attr, value, expected) => {
    window.ran = false;
    const script = document.createElement('script');
    script.setAttribute(attr, value);
    script.textContent = 'window.ran = true;';
    placeholder.appendChild(script);
    if (window.ran !== expected) {
      failures.push(`${attr}=${JSON.stringify(value)}:${window.ran}->${expected}`);
    }
  };
  const typeShouldRun = value => probe('type', value, true);
  const typeShouldNotRun = value => probe('type', value, false);
  const languageShouldRun = value => probe('language', value, true);
  const languageShouldNotRun = value => probe('language', value, false);

  const application = ['ecmascript', 'javascript', 'x-ecmascript', 'x-javascript'];
  const text = [
    'ecmascript', 'javascript', 'javascript1.0', 'javascript1.1',
    'javascript1.2', 'javascript1.3', 'javascript1.4', 'javascript1.5',
    'jscript', 'livescript', 'x-ecmascript', 'x-javascript'
  ];
  const legacyTypes = ['javascript1.6', 'javascript1.7', 'javascript1.8', 'javascript1.9'];
  const spaces = [' ', '\t', '\n', '\r', '\f'];

  typeShouldRun('');
  typeShouldNotRun(' ');
  application.map(t => 'application/' + t).forEach(typeShouldRun);
  application.map(t => ('application/' + t).toUpperCase()).forEach(typeShouldRun);
  spaces.forEach(s => {
    application.map(t => 'application/' + t + s).forEach(typeShouldRun);
    application.map(t => s + 'application/' + t).forEach(typeShouldRun);
  });
  application.map(t => 'application/' + t + '\0').forEach(typeShouldNotRun);
  application.map(t => 'application/' + t + '\0foo').forEach(typeShouldNotRun);
  text.map(t => 'text/' + t).forEach(typeShouldRun);
  text.map(t => ('text/' + t).toUpperCase()).forEach(typeShouldRun);
  legacyTypes.map(t => 'text/' + t).forEach(typeShouldNotRun);
  spaces.forEach(s => {
    text.map(t => 'text/' + t + s).forEach(typeShouldRun);
    text.map(t => s + 'text/' + t).forEach(typeShouldRun);
  });
  text.map(t => 'text/' + t + '\0').forEach(typeShouldNotRun);
  text.map(t => 'text/' + t + '\0foo').forEach(typeShouldNotRun);
  text.forEach(typeShouldNotRun);
  legacyTypes.forEach(typeShouldNotRun);

  languageShouldRun('');
  languageShouldNotRun(' ');
  text.forEach(languageShouldRun);
  text.map(t => t.toUpperCase()).forEach(languageShouldRun);
  legacyTypes.forEach(languageShouldNotRun);
  spaces.forEach(s => {
    text.map(t => t + s).forEach(languageShouldNotRun);
    text.map(t => s + t).forEach(languageShouldNotRun);
  });
  text.map(t => t + 'xyz').forEach(languageShouldNotRun);
  text.map(t => 'xyz' + t).forEach(languageShouldNotRun);
  text.map(t => t + '\0').forEach(languageShouldNotRun);
  text.map(t => t + '\0foo').forEach(languageShouldNotRun);

  return failures.join('\n');
})()
"#,
        )
        .expect("script type/language probe should evaluate");

    assert_eq!(result, "");
}
#[test]
fn cue_alignment_and_vertical_convert_once_and_ignore_unknown_tokens() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const cue = new VTTCue(0, 1, 'caption');
        for (const [member, values] of [['vertical', ['rl','lr','']], ['align', ['left','right','center','end','start']]]) {
            for (const token of values) {
                let conversions = 0;
                cue[member] = { toString() { ++conversions; return token; } };
                if (cue[member] !== token || conversions !== 1) return member + ' conversion';
                cue[member] = token ? token.toUpperCase() : 'horizontal';
                if (cue[member] !== token) return member + ' invalid';
                const marker = {};
                try { cue[member] = { toString() { throw marker; } }; return 'missing exception'; }
                catch (e) { if (e !== marker || cue[member] !== token) return member + ' exception'; }
            }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn cue_line_and_position_convert_objects_as_keywords() {
    let mut vm = new_storage_test_vm("https://cue-attributes.test/");
    assert_eq!(vm.eval(r#"(() => {
        const cue = new VTTCue(0, 1, 'caption');
        for (const name of ['line', 'position']) {
            let hints = [];
            cue[name] = { [Symbol.toPrimitive](hint) { hints.push(hint); return 'auto'; } };
            if (cue[name] !== 'auto' || hints.join() !== 'string') throw Error('conversion');
            cue[name] = 15.5;
            for (const invalid of ['25', NaN, Infinity, true, null, new Number(25)]) {
                let error;
                try { cue[name] = invalid; } catch (e) { error = e; }
                if (!(error instanceof TypeError) || cue[name] !== 15.5) throw Error('invalid union');
            }
        }
        cue.line = -2;
        let error;
        try { cue.position = -2; } catch (e) { error = e; }
        if (error?.name !== 'IndexSizeError' || cue.position !== 15.5 || cue.line !== -2) throw Error('range');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn script_created_vtt_regions_validate_values_and_keep_cue_identity() {
    let mut vm = new_storage_html_test_vm("https://vtt-region.test/");
    vm.eval(r#"
      (() => {
        const assert = (ok, message) => { if (!ok) throw Error(message); };
        const throws = (fn, name) => {
          try { fn(); } catch (e) { assert(e.name === name, e); return; }
          throw Error('Expected ' + name);
        };
        const foreign = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const cue = new VTTCue(0, 1, 'text');
        const region = new foreign.VTTRegion();
        assert(cue.region === null && region.id === '' && region.lines === 3 && region.scroll === '', 'defaults');
        for (const [key, initial] of Object.entries({
          width: 100, regionAnchorX: 0, regionAnchorY: 100, viewportAnchorX: 0, viewportAnchorY: 100
        })) {
          assert(region[key] === initial, key);
          region[key] = 12.5;
          for (const value of [-1, 101]) throws(() => region[key] = value, 'IndexSizeError');
          throws(() => region[key] = Infinity, 'TypeError');
          assert(region[key] === 12.5, 'failed write to ' + key);
        }
        region.lines = -1;
        region.id = '\udc00';
        region.scroll = 'up';
        region.scroll = 'invalid';
        assert(region.id === '\udc00' && region.lines === 4294967295 && region.scroll === 'up', 'conversion');
        cue.region = region;
        throws(() => cue.region = {}, 'TypeError');
        assert(cue.region === region, 'foreign region identity');
        cue.region = undefined;
        assert(cue.region === null, 'clear');
      })()
    "#).unwrap();
}

#[test]
fn vtt_cue_accessors_follow_webidl_and_resort_track_cues() {
    let mut vm = new_storage_test_vm("https://vtt-cue-accessors.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const video = document.createElement('video');
  const track = video.addTextTrack('subtitles');
  const cue = new VTTCue(1, 2, 'one');
  const later = new VTTCue(3, 4, 'two');
  const emptyIdCue = new VTTCue(5, 6, 'empty');
  cue.id = null;
  cue.pauseOnExit = 'yes';
  const idAndPause = `${cue.id}:${cue.pauseOnExit}`;
  cue.pauseOnExit = null;
  const pauseAfterNull = cue.pauseOnExit;
  const startNaN = probe(() => { cue.startTime = NaN; });
  const endPositiveInfinity = probe(() => { cue.endTime = Infinity; });
  const endNegativeInfinity = probe(() => { cue.endTime = -Infinity; });
  cue.position = 25;
  const positionNumber = cue.position;
  cue.position = 'auto';
  const positionAuto = cue.position;
  let entered = false;
  cue.onenter = () => { entered = true; };
  cue.dispatchEvent(new Event('enter'));
  cue.onenter = undefined;
  const onenterUndefined = cue.onenter === null;
  let listenerEntered = false;
  const listener = () => { listenerEntered = true; };
  cue.addEventListener('enter', listener, false);
  cue.dispatchEvent(new Event('enter'));
  cue.removeEventListener('enter', listener, false);
  listenerEntered = false;
  cue.dispatchEvent(new Event('enter'));
  const listenerRemoved = !listenerEntered;
  track.addCue(cue);
  track.addCue(later);
  track.addCue(emptyIdCue);
  later.startTime = 0.5;
  const order = track.cues[0] === later && track.cues[1] === cue;
  const emptyIdLookup = track.cues.getCueById('') === null;
  return [
    idAndPause,
    pauseAfterNull,
    startNaN,
    endPositiveInfinity,
    cue.endTime,
    endNegativeInfinity,
    positionNumber,
    positionAuto,
    entered,
    onenterUndefined,
    listenerRemoved,
    order,
    emptyIdLookup
  ].join('|');
})()
"#,
        )
        .expect("VTTCue accessors should evaluate");

    assert_eq!(
        result,
        "null:true|false|throw:TypeError|ok|Infinity|throw:TypeError|25|auto|true|true|true|true|true"
    );
}
#[test]
fn manual_tracks_refresh_the_retained_list_without_another_getter_call() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const video = document.createElement("video");
        const audio = document.createElement("audio");
        const first = video.addTextTrack("subtitles", "first", "en");
        const list = video.textTracks;
        const other = audio.textTracks;
        if (list.length !== 1 || list[0] !== first) return "initial list";
        const second = video.addTextTrack("captions", "second", "de");
        if (list.length !== 2 || list[0] !== first || list[1] !== second) return "held list";
        if (other.length !== 0 || other === list) return "owner";
        if (video.textTracks !== list || list.length !== 2) return "identity";
        return "ok";
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn text_track_cache_keeps_list_identity_when_a_source_is_replaced() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const el = document.createElement('track');
        el.src = 'one.vtt';
        const track = el.track;
        track.mode = 'hidden';
        const list = track.cues;
        track.addCue(new VTTCue(0, 1, 'a'));
        if (!list || list.length !== 1) return 'first cue';
        el.src = 'two.vtt';
        if (el.track !== track || track.cues !== list || list.length !== 0) return 'clear';
        const cue = new VTTCue(1, 2, 'b');
        track.addCue(cue);
        return el.track.cues[0] === cue && list.length === 1 ? 'ok' : 'replacement';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn get_track_by_id_uses_live_owner_metadata_after_argument_conversion() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const video = document.createElement('video');
        const el = document.createElement('track');
        el.id = 'first';
        video.append(el);
        const list = video.textTracks;
        const track = el.track;
        Object.defineProperty(track, 'id', {get() { throw Error('author getter'); }});
        if (list.getTrackById('first') !== track) return 'initial';
        const argument = { toString() { el.id = 'live'; return 'live'; } };
        if (list.getTrackById(argument) !== track || list.getTrackById('first') !== null)
            return 'mutation';
        el.id = '\ufffd';
        if (list.getTrackById('\ud800') !== null || list.getTrackById('\ufffd') !== track)
            return 'code units';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn text_track_id_and_cue_order_follow_wpt_edges() {
    let mut vm = new_storage_test_vm("https://text-track-order.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const video = document.createElement('video');
  const trackElement = document.createElement('track');
  trackElement.id = 'LoremIpsum';
  video.appendChild(trackElement);
  const elementTrack = trackElement.track;
  elementTrack.id = 'newvalue';
  const idReadonly = `${elementTrack.id}:${video.textTracks.getTrackById('LoremIpsum') === elementTrack}`;

  const concat = cues => Array.prototype.reduce.call(cues, (acc, cue) => acc + cue.text, '');
  const track = video.addTextTrack('subtitles');
  track.addCue(new VTTCue(2, 5, '1'));
  track.addCue(new VTTCue(2, 5, '2'));
  track.addCue(new VTTCue(2, 5, '3'));
  const initial = concat(track.cues);
  track.cues[0].startTime = 4;
  const movedLast = concat(track.cues);
  track.cues[2].startTime = 2;
  const restoredInsertionOrder = concat(track.cues);
  track.cues[2].endTime = 9;
  const endMovedFirst = concat(track.cues);
  return [idReadonly, initial, movedLast, restoredInsertionOrder, endMovedFirst].join('|');
})()
"#,
        )
        .expect("TextTrack id and cue order probe should evaluate");

    assert_eq!(result, "LoremIpsum:true|123|231|123|312");
}
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn borrowed_media_sources_preserve_list_identity_and_closed_state() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const source = new MediaSource();
        const proto = Object.getPrototypeOf(source);
        if (Reflect.get(proto, 'readyState', source) !== 'closed' || !Number.isNaN(Reflect.get(proto, 'duration', source))) return 'state';
        if (Reflect.get(proto, 'sourceBuffers', source) !== source.sourceBuffers ||
            Reflect.get(proto, 'activeSourceBuffers', source) !== source.activeSourceBuffers ||
            Reflect.get(proto, 'sourceBuffers', source) === source.activeSourceBuffers) return 'lists';
        for (const action of [() => proto.endOfStream.call(source), () => { Reflect.set(proto, 'duration', 1, source); }]) {
            try { action(); return 'open'; }
            catch (e) { if (e.name !== 'InvalidStateError') throw e; }
        }
        try { Reflect.set(proto, 'duration', -1, source); return 'duration'; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn media_source_object_urls_preserve_native_brands_and_reject_fetch() {
    let loader = static_http_loader([]);
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            "https://media-source-url.test/",
            &loader,
        );
    let fixture = include_str!("../../../../tests/fixtures/media-source-url.js");
    vm.eval("globalThis.mediaSourceUrlResult = null; if (!document.documentElement) document.appendChild(document.createElement('html'));").unwrap();
    vm.eval(&format!(
        "{fixture}\nmediaSourceUrlProbe().then(value => {{ mediaSourceUrlResult = value; }}, error => {{ mediaSourceUrlResult = {{error: String(error.stack || error)}}; }});"
    )).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while vm.eval("mediaSourceUrlResult !== null").unwrap() != "true" {
            browser_context_runtime.drain_shared_worker_service_lane();
            drain_service_worker_test_turn(&mut vm, &browser_context_runtime, &loader).await;
        }
    })
    .await
    .expect("MediaSource URL checks should finish");
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(mediaSourceUrlResult)").unwrap()).unwrap();
    let checks = result["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    let failures: Vec<_> = checks
        .iter()
        .filter(|check| check["pass"] != true)
        .collect();
    assert_eq!(result["state"], "pass", "{failures:?}");
    assert_eq!(checks.len(), 34);
}

#[test]
fn media_source_constructor_preserves_prototype_chain_and_static_surface() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const descriptor = Object.getOwnPropertyDescriptor(MediaSource, "isTypeSupported");
              return JSON.stringify({
              ctorType: typeof MediaSource,
              staticType: typeof MediaSource.isTypeSupported,
              staticName: MediaSource.isTypeSupported.name,
              staticLength: MediaSource.isTypeSupported.length,
              staticDescriptor: [
                !!descriptor,
                descriptor && descriptor.enumerable,
                descriptor && descriptor.writable,
                descriptor && descriptor.configurable
              ],
              keysContainStatic: Object.keys(MediaSource).includes("isTypeSupported"),
              instanceOf: (() => {
                const mediaSource = new MediaSource();
                return mediaSource instanceof MediaSource;
              })(),
              prototypeMatches: (() => {
                const mediaSource = new MediaSource();
                return Object.getPrototypeOf(mediaSource) === MediaSource.prototype;
              })(),
              constructorName: (() => {
                const mediaSource = new MediaSource();
                return mediaSource.constructor && mediaSource.constructor.name;
              })(),
              ownKeys: (() => Object.keys(new MediaSource()))()
            });
            })()
            "#,
        )
        .expect("MediaSource constructor probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctorType":"function","staticType":"function","staticName":"isTypeSupported","staticLength":1,"staticDescriptor":[true,true,true,true],"keysContainStatic":true,"instanceOf":true,"prototypeMatches":true,"constructorName":"MediaSource","ownKeys":[]}"#
    );
}
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[tokio::test]
async fn borrowed_source_buffers_apply_offsets_to_the_attached_buffer() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://buffer.test/", &loader);
    vm.eval(
        r#"
        globalThis.video = document.createElement('video');
        globalThis.source = new MediaSource();
        (document.body || document.documentElement).appendChild(video);
        video.src = URL.createObjectURL(source);
    "#,
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while vm.eval("source.readyState").unwrap() != "open" {
            if !vm
                .run_one_media_element_event_executor_turn(&loader)
                .await
                .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }
    })
    .await
    .unwrap();
    vm.eval(
        r#"
        globalThis.buffer = source.addSourceBuffer('video/mp4; codecs="avc1.64000a"');
        const proto = Object.getPrototypeOf(buffer);
    "#,
    )
    .unwrap();
    let result = vm
        .eval(
            r#"(() => {
        if (Reflect.get(proto, 'updating', buffer) || Reflect.get(proto, 'buffered', buffer).length !== 0) return 'state';
        Reflect.set(proto, 'timestampOffset', -1.25, buffer);
        if (buffer.timestampOffset !== -1.25) return 'write';
        try { Reflect.set(proto, 'timestampOffset', Infinity, buffer); return 'infinity'; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        return Reflect.get(proto, 'timestampOffset', buffer);
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "-1.25");
}

#[test]
fn media_source_is_type_supported_applies_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://media-source-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = (callback) => {
    try {
      return String(callback());
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const values = [];
  values.push(probe(() => MediaSource.isTypeSupported()));
  values.push(probe(() => MediaSource.isTypeSupported(Symbol('type'))));
  values.push(probe(() => MediaSource.isTypeSupported({ toString() { throw new RangeError('boom'); } })));
  values.push(probe(() => MediaSource.isTypeSupported(null)));

  let calls = 0;
  values.push(probe(() => MediaSource.isTypeSupported({
    toString() {
      calls += 1;
      return 'video/mp4; codecs="avc1.42E01E"';
    },
  })));
  values.push(String(calls));
  return values.join('|');
})()
"#,
        )
        .expect("MediaSource.isTypeSupported WebIDL conversion probe should evaluate");

    assert_eq!(
        result,
        "throw:TypeError|throw:TypeError|throw:RangeError|false|true|1"
    );
}
#[test]
fn zhihu_probe_media_devices_surface_exposes_promise_methods() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
            (() => {
              globalThis.__mediaDevicesProbe = "pending";
              const devices = navigator.mediaDevices;
              const proto = Object.getPrototypeOf(devices);
              const fakeDevices = Object.create(MediaDevices.prototype);
              const summarizeMethodDescriptor = name => {
                const descriptor = Object.getOwnPropertyDescriptor(proto, name);
                return [
                  !!descriptor,
                  typeof descriptor?.value,
                  descriptor?.value?.name,
                  descriptor?.value?.length,
                  descriptor?.enumerable,
                  descriptor?.writable,
                  descriptor?.configurable
                ].join(":");
              };
              const methodOutcome = async (method, receiver, ...args) => {
                let value;
                try {
                  value = devices[method].call(receiver, ...args);
                } catch (error) {
                  return `throw:${error && error.name}`;
                }
                const isPromise = value instanceof Promise;
                try {
                  await value;
                  return `resolved:${isPromise}`;
                } catch (error) {
                  return `rejected:${isPromise}:${error && error.name}`;
                }
              };
              const enumeratePromise = devices.enumerateDevices();
              const userMediaPromise = devices.getUserMedia({ audio: true }).catch(() => null);
              return Promise.all([
                methodOutcome("enumerateDevices", fakeDevices),
                methodOutcome("getUserMedia", fakeDevices, { audio: true })
              ]).then((fakeOutcomes) => {
                globalThis.__mediaDevicesProbe = JSON.stringify({
                  ctorType: typeof MediaDevices,
                  ctorName: devices.constructor && devices.constructor.name,
                  tag: Object.prototype.toString.call(devices),
                  protoCtor: proto && proto.constructor && proto.constructor.name,
                  enumerateDevicesType: typeof devices.enumerateDevices,
                  enumerateDevicesName: devices.enumerateDevices && devices.enumerateDevices.name,
                  enumerateDevicesLength: devices.enumerateDevices && devices.enumerateDevices.length,
                  enumerateDevicesDescriptor: summarizeMethodDescriptor("enumerateDevices"),
                  enumerateDevicesPromiseTag: Object.prototype.toString.call(enumeratePromise),
                  enumerateDevicesThenType: typeof enumeratePromise.then,
                  getUserMediaType: typeof devices.getUserMedia,
                  getUserMediaName: devices.getUserMedia && devices.getUserMedia.name,
                  getUserMediaLength: devices.getUserMedia && devices.getUserMedia.length,
                  getUserMediaDescriptor: summarizeMethodDescriptor("getUserMedia"),
                  getUserMediaPromiseTag: Object.prototype.toString.call(userMediaPromise),
                  getUserMediaThenType: typeof userMediaPromise.then,
                  fakeOutcomes: fakeOutcomes.join("|")
                });
              });
            })()
            "#,
        None,
    )
    .expect("mediaDevices probe should schedule");

    let result = vm
        .eval("String(globalThis.__mediaDevicesProbe)")
        .expect("mediaDevices probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctorType":"function","ctorName":"MediaDevices","tag":"[object MediaDevices]","protoCtor":"MediaDevices","enumerateDevicesType":"function","enumerateDevicesName":"enumerateDevices","enumerateDevicesLength":0,"enumerateDevicesDescriptor":"true:function:enumerateDevices:0:true:true:true","enumerateDevicesPromiseTag":"[object Promise]","enumerateDevicesThenType":"function","getUserMediaType":"function","getUserMediaName":"getUserMedia","getUserMediaLength":1,"getUserMediaDescriptor":"true:function:getUserMedia:1:true:true:true","getUserMediaPromiseTag":"[object Promise]","getUserMediaThenType":"function","fakeOutcomes":"rejected:true:TypeError|rejected:true:TypeError"}"#
    );
}
#[test]
fn offline_audio_context_renders_pcm_and_analyser_bins_from_the_same_graph() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        (() => {
          const Ctor = window.OfflineAudioContext || window.webkitOfflineAudioContext;
          if (!Ctor) {
            globalThis.__audioProbe = { available: false };
            return;
          }
          const ctx = new Ctor(1, 24000, 44100);
          const osc = ctx.createOscillator();
          osc.type = "triangle";
          osc.frequency.setValueAtTime(44100 * 80 / 2048, ctx.currentTime);
          const comp = ctx.createDynamicsCompressor();
          for (const [name, value] of [["threshold", -30], ["knee", 20], ["ratio", 8], ["attack", 0.005], ["release", 0.25]]) {
            comp[name].setValueAtTime(value, ctx.currentTime);
          }
          const analyser = ctx.createAnalyser();
          osc.connect(comp).connect(analyser).connect(ctx.destination);
          osc.start(0);
          globalThis.__audioProbe = {
            available: true,
            offlineType: typeof window.OfflineAudioContext,
            webkitType: typeof window.webkitOfflineAudioContext,
            sharedCtor: window.OfflineAudioContext === window.webkitOfflineAudioContext,
            done: false,
            nonzeroSamples: null,
            frequencyBins: null,
            promiseTag: null,
            ctxCtor: ctx.constructor && ctx.constructor.name,
            oscCtor: osc.constructor && osc.constructor.name,
            compCtor: comp.constructor && comp.constructor.name,
            destinationCtor: ctx.destination && ctx.destination.constructor && ctx.destination.constructor.name,
            reductionType: typeof comp.reduction,
            frequencyValue: osc.frequency && osc.frequency.value,
            thresholdValue: comp.threshold && comp.threshold.value,
            length: ctx.length,
            sampleRate: ctx.sampleRate,
            stateBefore: ctx.state,
          };
          ctx.oncomplete = (event) => {
            const data = event.renderedBuffer.getChannelData(0);
            globalThis.__audioProbe.done = true;
            globalThis.__audioProbe.nonzeroSamples = data.reduce((count, sample) => count + (Math.abs(sample) > 1e-6), 0);
            const bins = new Float32Array(analyser.frequencyBinCount);
            analyser.getFloatFrequencyData(bins);
            globalThis.__audioProbe.frequencyBins = bins.length;
            globalThis.__audioProbe.peakBin = bins.reduce((peak, value, i) => value > bins[peak] ? i : peak, 0);
            globalThis.__audioProbe.bufferCtor = event.renderedBuffer.constructor && event.renderedBuffer.constructor.name;
            globalThis.__audioProbe.stateAfter = ctx.state;
          };
          const rendering = ctx.startRendering();
          globalThis.__audioProbe.promiseTag = Object.prototype.toString.call(rendering);
        })()
        "#,
        None,
    )
    .expect("offline audio probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__audioProbe)")
        .expect("offline audio probe should be readable");

    let value: serde_json::Value =
        serde_json::from_str(&result).expect("offline audio probe should return valid json");
    assert_eq!(value["available"], true);
    assert_eq!(value["offlineType"], "function");
    assert_eq!(value["webkitType"], "undefined");
    assert_eq!(value["sharedCtor"], false);
    assert_eq!(value["done"], true);
    assert_eq!(value["promiseTag"], "[object Promise]");
    assert_eq!(value["ctxCtor"], "OfflineAudioContext");
    assert_eq!(value["oscCtor"], "OscillatorNode");
    assert_eq!(value["compCtor"], "DynamicsCompressorNode");
    assert_eq!(value["destinationCtor"], "AudioDestinationNode");
    assert_eq!(value["bufferCtor"], "AudioBuffer");
    assert_eq!(value["reductionType"], "number");
    assert_eq!(value["length"], 24000);
    assert_eq!(value["sampleRate"], 44100.0);
    assert_eq!(value["stateBefore"], "suspended");
    assert_eq!(value["stateAfter"], "closed");
    assert!(value["nonzeroSamples"].as_u64().unwrap() > 23_000);
    assert_eq!(value["frequencyBins"], 1024);
    assert_eq!(value["peakBin"], 80);
}

#[test]
fn offline_audio_context_without_connected_sources_renders_silence() {
    let mut vm = new_storage_test_vm("https://short-audio-fingerprint.test/");

    vm.exec(
        r#"
        globalThis.__shortAudioProbe = { done: false };
        const ctx = new OfflineAudioContext(1, 500, 44100);
        ctx.oncomplete = event => {
          const data = event.renderedBuffer.getChannelData(0);
          const nonzero = Array.from(data).filter(value => value !== 0);
          globalThis.__shortAudioProbe = {
            done: true,
            length: data.length,
            nonzero: nonzero.length,
            sum: nonzero.reduce((acc, value) => acc + Math.abs(value), 0)
          };
        };
        ctx.startRendering();
        "#,
        None,
    )
    .expect("short offline audio probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__shortAudioProbe)")
        .expect("short offline audio probe should be readable");
    let value: serde_json::Value =
        serde_json::from_str(&result).expect("short offline audio probe should return valid json");
    assert_eq!(value["done"], true);
    assert_eq!(value["length"], 500);
    assert_eq!(value["nonzero"], 0, "an empty graph must render silence");
    assert_eq!(value["sum"], 0);
}

#[test]
fn offline_audio_context_updates_compressor_reduction_on_complete() {
    let mut vm = new_storage_test_vm("https://compressor-reduction.test/");

    vm.exec(
        r#"
        const ctx = new OfflineAudioContext(1, 500, 44100);
        const osc = ctx.createOscillator();
        const comp = ctx.createDynamicsCompressor();
        osc.connect(comp);
        comp.connect(ctx.destination);
        osc.start(0);
        globalThis.__compressorReductionProbe = {
          before: comp.reduction,
          afterStart: null,
          oncomplete: null,
          afterPromise: null
        };
        ctx.oncomplete = () => {
          globalThis.__compressorReductionProbe.oncomplete = comp.reduction;
        };
        const rendering = ctx.startRendering();
        globalThis.__compressorReductionProbe.afterStart = comp.reduction;
        rendering.then(() => {
          globalThis.__compressorReductionProbe.afterPromise = comp.reduction;
        });
        "#,
        None,
    )
    .expect("compressor reduction timing probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__compressorReductionProbe)")
        .expect("compressor reduction timing probe should be readable");
    let value: serde_json::Value =
        serde_json::from_str(&result).expect("compressor reduction probe should return valid json");
    assert_eq!(value["before"], 0);
    assert_eq!(value["afterStart"], 0);
    assert!(
        value["oncomplete"].as_f64().unwrap_or_default() < 0.0,
        "compressor reduction should update before oncomplete: {result}"
    );
    assert!(
        value["afterPromise"].as_f64().unwrap_or_default() < 0.0,
        "compressor reduction should stay updated after rendering promise settles: {result}"
    );
}

#[test]
fn zhihu_probe_offline_audio_oncomplete_runs_after_start_rendering_returns() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        globalThis.__audioPhases = [];
        const Ctor = window.OfflineAudioContext || window.webkitOfflineAudioContext;
        const ctx = new Ctor(1, 44100, 44100);
        const osc = ctx.createOscillator();
        const comp = ctx.createDynamicsCompressor();
        osc.connect(comp);
        comp.connect(ctx.destination);
        ctx.startRendering();
        globalThis.__audioPhases.push("after-start");
        ctx.oncomplete = () => globalThis.__audioPhases.push("complete");
        globalThis.__audioPhases.push("after-handler");
        "#,
        None,
    )
    .expect("offline audio async ordering probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__audioPhases)")
        .expect("offline audio phases should be readable");
    assert_eq!(result, r#"["after-start","after-handler","complete"]"#);
}

#[test]
fn web_audio_declared_objects_keep_brands_and_hidden_properties() {
    let mut vm = new_storage_test_vm("https://audio-declared-objects.test/");

    vm.exec(
        r#"
(() => {
  const ctx = new OfflineAudioContext(1, 32, 8000);
  const osc = ctx.createOscillator();
  const comp = ctx.createDynamicsCompressor();
  globalThis.__webAudioDeclaredProbe = { completion: null };
  ctx.oncomplete = event => {
    globalThis.__webAudioDeclaredProbe.completion = {
      tag: Object.prototype.toString.call(event),
      ctor: event.constructor && event.constructor.name,
      type: event.type,
      contextState: ctx.state,
      renderedBufferTag: Object.prototype.toString.call(event.renderedBuffer),
      renderedBufferCtor: event.renderedBuffer.constructor && event.renderedBuffer.constructor.name,
      renderedBufferLength: event.renderedBuffer.length,
      renderedBufferSampleRate: event.renderedBuffer.sampleRate,
      renderedBufferDuration: event.renderedBuffer.duration,
      renderedBufferEnumerable: Object.prototype.propertyIsEnumerable.call(event, "renderedBuffer"),
      targetIsContext: event.target === ctx,
      currentTargetIsContext: event.currentTarget === ctx
    };
  };
  const rendering = ctx.startRendering();
  osc.frequency.setValueAtTime(123, 0);
  Object.assign(globalThis.__webAudioDeclaredProbe, {
    ctxTag: Object.prototype.toString.call(ctx),
    ctxCtor: ctx.constructor && ctx.constructor.name,
    ctxLength: ctx.length,
    ctxSampleRate: ctx.sampleRate,
    ctxState: ctx.state,
    lengthEnumerable: Object.prototype.propertyIsEnumerable.call(ctx, "length"),
    destinationTag: Object.prototype.toString.call(ctx.destination),
    destinationCtor: ctx.destination.constructor && ctx.destination.constructor.name,
    destinationKeys: Object.keys(ctx.destination).join(","),
    oscTag: Object.prototype.toString.call(osc),
    oscCtor: osc.constructor && osc.constructor.name,
    oscKeys: Object.keys(osc).join(","),
    oscType: osc.type,
    frequencyTag: Object.prototype.toString.call(osc.frequency),
    frequencyCtor: osc.frequency.constructor && osc.frequency.constructor.name,
    frequencyValue: osc.frequency.value,
    frequencyEnumerable: Object.prototype.propertyIsEnumerable.call(osc, "frequency"),
    setValueAtTimeType: typeof osc.frequency.setValueAtTime,
    compTag: Object.prototype.toString.call(comp),
    compCtor: comp.constructor && comp.constructor.name,
    compKeys: Object.keys(comp).join(","),
    thresholdTag: Object.prototype.toString.call(comp.threshold),
    reduction: comp.reduction,
    reductionOwn: Object.prototype.hasOwnProperty.call(comp, "reduction"),
    promiseTag: Object.prototype.toString.call(rendering)
  });
})()
"#,
        None,
    )
    .expect("web audio declared object probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__webAudioDeclaredProbe)")
        .expect("web audio declared object probe should evaluate");

    assert_eq!(
        result,
        r#"{"completion":{"tag":"[object OfflineAudioCompletionEvent]","ctor":"OfflineAudioCompletionEvent","type":"complete","contextState":"closed","renderedBufferTag":"[object AudioBuffer]","renderedBufferCtor":"AudioBuffer","renderedBufferLength":32,"renderedBufferSampleRate":8000,"renderedBufferDuration":0.004,"renderedBufferEnumerable":false,"targetIsContext":true,"currentTargetIsContext":true},"ctxTag":"[object OfflineAudioContext]","ctxCtor":"OfflineAudioContext","ctxLength":32,"ctxSampleRate":8000,"ctxState":"running","lengthEnumerable":false,"destinationTag":"[object AudioDestinationNode]","destinationCtor":"AudioDestinationNode","destinationKeys":"","oscTag":"[object OscillatorNode]","oscCtor":"OscillatorNode","oscKeys":"","oscType":"sine","frequencyTag":"[object AudioParam]","frequencyCtor":"AudioParam","frequencyValue":123,"frequencyEnumerable":false,"setValueAtTimeType":"function","compTag":"[object DynamicsCompressorNode]","compCtor":"DynamicsCompressorNode","compKeys":"","thresholdTag":"[object AudioParam]","reduction":0,"reductionOwn":false,"promiseTag":"[object Promise]"}"#
    );
}

#[test]
fn web_audio_methods_preserve_own_and_shared_prototype_descriptors() {
    let mut vm = new_storage_test_vm("https://audio-declared-own-methods.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = new OfflineAudioContext(1, 32, 8000);
  const osc = ctx.createOscillator();
  const comp = ctx.createDynamicsCompressor();
  const analyser = ctx.createAnalyser();
  const describe = (object, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(object, name);
    if (!descriptor) {
      return `${name}:missing`;
    }
    return [
      name,
      descriptor.enumerable,
      descriptor.writable,
      descriptor.configurable,
      typeof descriptor.value,
      descriptor.value.name,
      descriptor.value.length
    ].join(":");
  };

  return JSON.stringify({
    ctxKeys: Object.keys(ctx).join(","),
    inheritedEvents: ["addEventListener", "removeEventListener", "dispatchEvent"].every(name => !Object.hasOwn(ctx, name) && ctx[name] === EventTarget.prototype[name]),
    oscKeys: Object.keys(osc).join(","),
    compKeys: Object.keys(comp).join(","),
    analyserKeys: Object.keys(analyser).join(","),
    paramKeys: Object.keys(osc.frequency).join(","),
    ctx: ["addEventListener", "removeEventListener", "dispatchEvent"].map(name => describe(EventTarget.prototype, name)),
    graph: ["connect", "disconnect"].map(name => describe(AudioNode.prototype, name)),
    shared: [ctx.destination, osc, comp, analyser].every(node =>
      ["connect", "disconnect"].every(name =>
        !Object.hasOwn(node, name) && node[name] === AudioNode.prototype[name])),
    oscStart: describe(AudioScheduledSourceNode.prototype, "start"),
    sharedStart: !Object.hasOwn(osc, "start") && osc.start === AudioScheduledSourceNode.prototype.start,
    param: describe(AudioParam.prototype, "setValueAtTime")
  });
})()
"#,
        )
        .expect("web audio declared own method descriptors should evaluate");

    assert_eq!(
        result,
        r#"{"ctxKeys":"","inheritedEvents":true,"oscKeys":"","compKeys":"","analyserKeys":"","paramKeys":"","ctx":["addEventListener:true:true:true:function:addEventListener:2","removeEventListener:true:true:true:function:removeEventListener:2","dispatchEvent:true:true:true:function:dispatchEvent:1"],"graph":["connect:true:true:true:function:connect:1","disconnect:true:true:true:function:disconnect:0"],"shared":true,"oscStart":"start:true:true:true:function:start:0","sharedStart":true,"param":"setValueAtTime:true:true:true:function:setValueAtTime:2"}"#
    );
}

#[test]
fn web_audio_private_backing_slots_ignore_public_spoofing() {
    let mut vm = new_storage_test_vm("https://audio-private-backing-slots.test/");

    vm.exec(
        r#"
(() => {
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith("__moliOfflineAudio") || name === "__moliDynamicsCompressorReduction")
    .sort()
    .join(",");
  const ctx = new OfflineAudioContext(1, 32, 8000);
  const comp = ctx.createDynamicsCompressor();
  const ctxOwnInternalBefore = internalNames(ctx);
  const compOwnInternalBefore = internalNames(comp);
  ctx.__moliOfflineAudioLength = 999;
  ctx.__moliOfflineAudioSampleRate = 123;
  ctx.__moliOfflineAudioChannelCount = 7;
  ctx.__moliOfflineAudioCompressors = [];
  Object.prototype.__moliOfflineAudioCompleteContext = { spoof: "prototype-context" };
  Object.prototype.__moliOfflineAudioCompleteBuffer = { spoof: "prototype-buffer" };
  ctx.__moliOfflineAudioCompleteContext = { spoof: "context" };
  ctx.__moliOfflineAudioCompleteBuffer = { spoof: "buffer" };
  comp.__moliDynamicsCompressorReduction = 99;
  globalThis.__webAudioPrivateProbe = {
    ctxOwnInternalBefore,
    compOwnInternalBefore,
    ctxOwnInternalAfterSpoof: internalNames(ctx),
    reductionBefore: comp.reduction,
    complete: null
  };
  ctx.oncomplete = event => {
    const buffer = event.renderedBuffer;
    const bufferOwnInternalBefore = internalNames(buffer);
    buffer.__moliOfflineAudioBuffer = { length: 1, 0: 999 };
    const data = buffer.getChannelData(0);
    globalThis.__webAudioPrivateProbe.complete = {
      bufferOwnInternalBefore,
      bufferOwnInternalAfterSpoof: internalNames(buffer),
      targetStable: event.target === ctx,
      currentTargetStable: event.currentTarget === ctx,
      renderedBufferStable: buffer instanceof AudioBuffer,
      bufferLength: buffer.length,
      bufferSampleRate: buffer.sampleRate,
      dataTag: Object.prototype.toString.call(data),
      dataLength: data.length,
      reductionAfter: comp.reduction
    };
  };
  ctx.startRendering();
})()
"#,
        None,
    )
    .expect("web audio private backing slot probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__webAudioPrivateProbe)")
        .expect("web audio private backing slot probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctxOwnInternalBefore":"","compOwnInternalBefore":"","ctxOwnInternalAfterSpoof":"__moliOfflineAudioChannelCount,__moliOfflineAudioCompleteBuffer,__moliOfflineAudioCompleteContext,__moliOfflineAudioCompressors,__moliOfflineAudioLength,__moliOfflineAudioSampleRate","reductionBefore":0,"complete":{"bufferOwnInternalBefore":"","bufferOwnInternalAfterSpoof":"__moliOfflineAudioBuffer","targetStable":true,"currentTargetStable":true,"renderedBufferStable":true,"bufferLength":32,"bufferSampleRate":8000,"dataTag":"[object Float32Array]","dataLength":32,"reductionAfter":0}}"#
    );
}

#[test]
fn offline_audio_context_analyser_supports_probe_data_methods() {
    let mut vm = new_storage_test_vm("https://audio-analyser-probe.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = new OfflineAudioContext(1, 64, 44100);
  const osc = ctx.createOscillator();
  const analyser = ctx.createAnalyser();
  osc.connect(analyser);
  analyser.connect(ctx.destination);

  const floats = new Float32Array(4);
  const time = new Float32Array(4);
  const bytes = new Uint8Array(4);
  const byteTime = new Uint8Array(4);
  analyser.getFloatFrequencyData(floats);
  analyser.getFloatTimeDomainData(time);
  analyser.getByteFrequencyData(bytes);
  analyser.getByteTimeDomainData(byteTime);

  return JSON.stringify({
    ctorType: typeof AnalyserNode,
    tag: Object.prototype.toString.call(analyser),
    ctor: analyser.constructor && analyser.constructor.name,
    fftSize: analyser.fftSize,
    frequencyBinCount: analyser.frequencyBinCount,
    minDecibels: analyser.minDecibels,
    maxDecibels: analyser.maxDecibels,
    smoothingTimeConstant: analyser.smoothingTimeConstant,
    connectResultCtor: analyser.connect(ctx.destination).constructor.name,
    methods: [
      typeof ctx.createAnalyser,
      typeof analyser.getFloatFrequencyData,
      typeof analyser.getByteFrequencyData,
      typeof analyser.getFloatTimeDomainData,
      typeof analyser.getByteTimeDomainData
    ],
    floats: Array.from(floats, String),
    time: Array.from(time),
    bytes: Array.from(bytes),
    byteTime: Array.from(byteTime)
  });
})()
"#,
        )
        .expect("offline audio analyser probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctorType":"function","tag":"[object AnalyserNode]","ctor":"AnalyserNode","fftSize":2048,"frequencyBinCount":1024,"minDecibels":-100,"maxDecibels":-30,"smoothingTimeConstant":0.8,"connectResultCtor":"AudioDestinationNode","methods":["function","function","function","function","function"],"floats":["-Infinity","-Infinity","-Infinity","-Infinity"],"time":[0,0,0,0],"bytes":[0,0,0,0],"byteTime":[128,128,128,128]}"#
    );
}

#[test]
fn audio_context_exposes_realtime_worklet_surface() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-worklet.test/");

    let result = vm
        .eval(
            r#"
        (() => {
          const context = new AudioContext();
          return JSON.stringify({
            contextType: typeof AudioContext,
            webkitSame: webkitAudioContext === AudioContext,
            contextTag: Object.prototype.toString.call(context),
            state: context.state,
            sampleRate: context.sampleRate,
            destinationTag: Object.prototype.toString.call(context.destination),
            workletTag: Object.prototype.toString.call(context.audioWorklet),
            addModuleType: typeof context.audioWorklet.addModule,
            nodeType: typeof AudioWorkletNode
          });
        })()
        "#,
        )
        .expect("audio worklet surface should evaluate");
    assert_eq!(
        result,
        r#"{"contextType":"function","webkitSame":true,"contextTag":"[object AudioContext]","state":"suspended","sampleRate":44100,"destinationTag":"[object AudioDestinationNode]","workletTag":"[object AudioWorklet]","addModuleType":"function","nodeType":"function"}"#
    );
}

#[tokio::test]
async fn web_audio_internal_maps_and_errors_ignore_public_primordial_overrides() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://audio-primordial-overrides.test/",
        &loader,
    );

    vm.exec(
        r#"
(() => {
  const IntrinsicMap = Map;
  const IntrinsicError = Error;
  const IntrinsicTypeError = TypeError;
  globalThis.Map = function() {
    throw new IntrinsicError("WebAudio must not construct the public Map");
  };
  globalThis.Error = function() {
    throw new IntrinsicError("WebAudio must not construct the public Error");
  };
  globalThis.TypeError = function() {
    throw new IntrinsicError("WebAudio must not construct the public TypeError");
  };

  const context = new AudioContext();
  const rejected = context.audioWorklet.addModule.call({}, "data:text/javascript,");
  const closed = context.close();
  globalThis.__webAudioPrimordialProbe = {
    contextTag: Object.prototype.toString.call(context),
    closedTag: Object.prototype.toString.call(closed),
    closedState: context.state,
    rejection: "pending"
  };
  rejected.catch(error => {
    globalThis.__webAudioPrimordialProbe.rejection =
      `${error.name}:${error instanceof IntrinsicTypeError}`;
  });
  closed.then(() => {
    globalThis.__webAudioPrimordialProbe.closedState = context.state;
  });

  globalThis.Map = IntrinsicMap;
  globalThis.Error = IntrinsicError;
  globalThis.TypeError = IntrinsicTypeError;
})()
"#,
        None,
    )
    .expect("WebAudio primordial override probe should execute");

    for phase in [
        "startup",
        "startup statechange",
        "close",
        "closed statechange",
    ] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }

    let result = vm
        .eval("JSON.stringify(globalThis.__webAudioPrimordialProbe)")
        .expect("WebAudio primordial override probe should evaluate");
    assert_eq!(
        result,
        r#"{"contextTag":"[object AudioContext]","closedTag":"[object Promise]","closedState":"closed","rejection":"TypeError:true"}"#
    );
}

#[test]
fn navigator_get_autoplay_policy_accepts_declared_overloads() {
    let mut vm = new_storage_test_vm("https://autoplay-policy.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const errorName = callback => {
    try {
      callback();
      return "none";
    } catch (error) {
      return error.name;
    }
  };
  const audioContext = new AudioContext();
  return [
    typeof navigator.getAutoplayPolicy,
    navigator.getAutoplayPolicy.length,
    navigator.getAutoplayPolicy("mediaelement"),
    navigator.getAutoplayPolicy("audiocontext"),
    navigator.getAutoplayPolicy(document.createElement("audio")),
    navigator.getAutoplayPolicy(document.createElement("video")),
    navigator.getAutoplayPolicy(audioContext),
    errorName(() => navigator.getAutoplayPolicy()),
    errorName(() => navigator.getAutoplayPolicy("invalid")),
    errorName(() => navigator.getAutoplayPolicy({})),
    errorName(() => navigator.getAutoplayPolicy(Object.create(AudioContext.prototype))),
    errorName(() => navigator.getAutoplayPolicy.call({}, "mediaelement"))
  ].join("|");
})()
"#,
        )
        .expect("navigator autoplay policy probe should evaluate");

    assert_eq!(
        result,
        "function|1|allowed|allowed|allowed|allowed|allowed|TypeError|TypeError|TypeError|TypeError|TypeError"
    );
}

#[test]
fn audio_worklet_context_store_ignores_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://audio-worklet-private-context.test/");

    vm.exec(
        r#"
(() => {
  const context = new AudioContext();
  const worklet = context.audioWorklet;
  const internal = "__moliContext";
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name === internal)
    .join(",");
  const initialNames = internalNames(worklet);
  Object.getPrototypeOf(worklet)[internal] = { spoof: "prototype" };
  worklet[internal] = { spoof: "own" };
  const fake = Object.create(worklet);
  const fakeResult = worklet.addModule.call(fake, "data:text/javascript,");
  globalThis.__audioWorkletContextProbe = {
    initialNames,
    spoofedNames: internalNames(worklet),
    publicSpoof: worklet[internal] && worklet[internal].spoof,
    fakePromiseTag: Object.prototype.toString.call(fakeResult),
    fakeOutcome: "pending"
  };
  fakeResult.then(
    () => { globalThis.__audioWorkletContextProbe.fakeOutcome = "resolved"; },
    error => { globalThis.__audioWorkletContextProbe.fakeOutcome = error && error.name; }
  );
})()
"#,
        None,
    )
    .expect("audio worklet private context probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__audioWorkletContextProbe)")
        .expect("audio worklet private context probe should evaluate");

    assert_eq!(
        result,
        r#"{"initialNames":"","spoofedNames":"__moliContext","publicSpoof":"own","fakePromiseTag":"[object Promise]","fakeOutcome":"TypeError"}"#
    );
}

#[test]
fn web_audio_numeric_entrypoints_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        (() => {
          const results = {};
          function record(name, callback) {
            try {
              callback();
              results[name] = "no throw";
            } catch (error) {
              results[name] = error && error.name;
            }
          }

          record("ctorMissing", () => new OfflineAudioContext(1, 16));
          record("ctorSymbol", () => new OfflineAudioContext(Symbol("channels"), 16, 44100));

          const ctx = new OfflineAudioContext("1.9", "16.9", "44100");
          results.length = ctx.length;
          results.sampleRate = ctx.sampleRate;

          const osc = ctx.createOscillator();
          record("setMissingTime", () => osc.frequency.setValueAtTime(1));
          record("setSymbol", () => osc.frequency.setValueAtTime(Symbol("value"), 0));
          osc.frequency.setValueAtTime("123.5", ctx.currentTime);
          results.frequency = osc.frequency.value;

          ctx.oncomplete = (event) => {
            const buffer = event.renderedBuffer;
            record("channelMissing", () => buffer.getChannelData());
            record("channelSymbol", () => buffer.getChannelData(Symbol("channel")));
            record("channelRange", () => buffer.getChannelData(1));
            results.channel0 = Object.prototype.toString.call(buffer.getChannelData("0.9"));
          };
          ctx.startRendering();
          globalThis.__audioWebIdlProbe = results;
        })()
        "#,
        None,
    )
    .expect("audio WebIDL argument probe should execute");

    let result = vm
        .eval("JSON.stringify(globalThis.__audioWebIdlProbe)")
        .expect("audio WebIDL argument probe should be readable");

    assert_eq!(
        result,
        r#"{"ctorMissing":"TypeError","ctorSymbol":"TypeError","length":16,"sampleRate":44100,"setMissingTime":"TypeError","setSymbol":"TypeError","frequency":123.5,"channelMissing":"TypeError","channelSymbol":"TypeError","channelRange":"IndexSizeError","channel0":"[object Float32Array]"}"#
    );
}
#[test]
fn zhihu_probe_match_media_orientation_matches_chromium_headless_profile() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            JSON.stringify({
              landscape: matchMedia("(orientation: landscape)").matches,
              portrait: matchMedia("(orientation: portrait)").matches,
              screenLandscape: matchMedia("screen and (orientation: landscape)").matches,
              screenPortrait: matchMedia("screen and (orientation: portrait)").matches,
              mediaLandscape: matchMedia("(orientation: landscape)").media,
              mediaPortrait: matchMedia("(orientation: portrait)").media
            })
            "#,
        )
        .expect("orientation matchMedia probe should evaluate");

    assert_eq!(
        result,
        r#"{"landscape":true,"portrait":false,"screenLandscape":true,"screenPortrait":false,"mediaLandscape":"(orientation: landscape)","mediaPortrait":"(orientation: portrait)"}"#
    );
}
#[test]
fn match_media_uses_desktop_viewport_and_input_capabilities() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            JSON.stringify({
              minWidth: matchMedia("(min-width: 768px)").matches,
              exactWidth: matchMedia("(width: 1920px)").matches,
              maxWidth: matchMedia("(max-width: 768px)").matches,
              minHeight: matchMedia("(min-height: 720px)").matches,
              exactHeight: matchMedia("(height: 1080px)").matches,
              minDeviceWidth: matchMedia("(min-device-width: 1px)").matches,
              exactDeviceWidth: matchMedia("(device-width: 1920px)").matches,
              maxDeviceWidth: matchMedia("(max-device-width: 1px)").matches,
              minDeviceHeight: matchMedia("(min-device-height: 1px)").matches,
              exactDeviceHeight: matchMedia("(device-height: 1080px)").matches,
              pointer: matchMedia("(pointer)").matches,
              pointerFine: matchMedia("(pointer: fine)").matches,
              pointerCoarse: matchMedia("(pointer: coarse)").matches,
              hover: matchMedia("(hover)").matches,
              hoverHover: matchMedia("(hover: hover)").matches,
              hoverNone: matchMedia("(hover: none)").matches,
              anyPointerFine: matchMedia("(any-pointer: fine)").matches,
              anyHoverHover: matchMedia("(any-hover: hover)").matches
            })
            "#,
        )
        .expect("desktop matchMedia probe should evaluate");

    assert_eq!(
        result,
        r#"{"minWidth":true,"exactWidth":true,"maxWidth":false,"minHeight":true,"exactHeight":true,"minDeviceWidth":true,"exactDeviceWidth":true,"maxDeviceWidth":false,"minDeviceHeight":true,"exactDeviceHeight":true,"pointer":true,"pointerFine":true,"pointerCoarse":false,"hover":true,"hoverHover":true,"hoverNone":false,"anyPointerFine":true,"anyHoverHover":true}"#
    );
}

#[test]
fn match_media_overflow_uses_the_emulated_media_type() {
    let mut vm = new_storage_test_vm("https://match-media-overflow.test/");
    let matches = r#"
        JSON.stringify([
          '(overflow-block)',
          '(overflow-block: none)',
          '(overflow-block: scroll)',
          '(overflow-block: paged)',
          '(overflow-inline)',
          '(overflow-inline: none)',
          '(overflow-inline: scroll)',
        ].map(query => matchMedia(query).matches))
    "#;
    let screen = "[true,false,true,false,true,false,true]";
    assert_eq!(vm.eval(matches).unwrap(), screen);

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        media: Some("print".to_owned()),
        ..Default::default()
    });
    assert_eq!(
        vm.eval(matches).unwrap(),
        "[true,false,false,true,false,true,false]"
    );

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides::default());
    assert_eq!(vm.eval(matches).unwrap(), screen);
}

fn viewport_surface_800_600_on_1920_1080_screen() -> crate::protocol_types::ViewportSurface {
    crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        outer_width: 800,
        outer_height: 600,
        device_pixel_ratio: 1.0,
        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,

        ..Default::default()
    }
}

#[test]
fn match_media_uses_renderer_viewport_surface_for_viewport_and_screen_queries() {
    let mut vm = new_storage_test_vm("https://match-media-viewport-surface.test/");
    vm.set_viewport_surface(Some(viewport_surface_800_600_on_1920_1080_screen()))
        .expect("viewport surface should update");

    let result = vm
        .eval(
            r#"
            JSON.stringify({
              width: matchMedia("(width: 800px)").matches,
              notDefaultWidth: matchMedia("(width: 1920px)").matches,
              height: matchMedia("(height: 600px)").matches,
              deviceWidth: matchMedia("(device-width: 1920px)").matches,
              notViewportDeviceWidth: matchMedia("(device-width: 800px)").matches,
              deviceHeight: matchMedia("(device-height: 1080px)").matches,
              combined: matchMedia("(width: 800px) and (device-width: 1920px)").matches,
              wrongCombined: matchMedia("(width: 800px) and (device-width: 800px)").matches
            })
            "#,
        )
        .expect("viewport surface matchMedia probe should evaluate");

    assert_eq!(
        result,
        r#"{"width":true,"notDefaultWidth":false,"height":true,"deviceWidth":true,"notViewportDeviceWidth":false,"deviceHeight":true,"combined":true,"wrongCombined":false}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn match_media_viewport_surface_change_dispatches_change_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm("https://match-media-viewport-change.test/");

    let initial = vm
        .eval(
            r#"
(() => {
  const mql = matchMedia("(width: 800px) and (device-width: 1920px)");
  globalThis.__viewportMql = mql;
  globalThis.__viewportMqlEvents = [];
  mql.addEventListener("change", event => {
    globalThis.__viewportMqlEvents.push({
      type: event.type,
      media: event.media,
      matches: event.matches,
      targetIsMql: event.target === mql,
      currentTargetIsMql: event.currentTarget === mql
    });
  });
  return `${mql.matches}|${mql.media}`;
})()
"#,
        )
        .expect("viewport matchMedia change setup should evaluate");

    assert_eq!(initial, "false|(width: 800px) and (device-width: 1920px)");

    vm.set_viewport_surface(Some(viewport_surface_800_600_on_1920_1080_screen()))
        .expect("viewport surface should update");
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );

    let result = vm
        .eval(
            r#"
JSON.stringify({
  matches: globalThis.__viewportMql.matches,
  events: globalThis.__viewportMqlEvents
})
"#,
        )
        .expect("viewport matchMedia change result should evaluate");

    assert_eq!(
        result,
        r#"{"matches":true,"events":[{"type":"change","media":"(width: 800px) and (device-width: 1920px)","matches":true,"targetIsMql":true,"currentTargetIsMql":true}]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn match_media_change_event_uses_event_prototype_and_declared_properties() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://match-media-change-event.test/");

    let initial = vm
        .eval(
            r#"
(() => {
  const mql = matchMedia("(prefers-color-scheme: dark)");
  globalThis.__mqlChangeEvents = [];
  mql.addEventListener("change", event => {
    globalThis.__mqlChangeEvents.push({
      tag: Object.prototype.toString.call(event),
      ctor: event.constructor && event.constructor.name,
      protoCtor: Object.getPrototypeOf(event)?.constructor?.name ?? null,
      keys: Object.keys(event).join(","),
      type: event.type,
      media: event.media,
      matches: event.matches,
      mediaEnumerable: Object.prototype.propertyIsEnumerable.call(event, "media"),
      matchesEnumerable: Object.prototype.propertyIsEnumerable.call(event, "matches"),
      targetIsMql: event.target === mql,
      currentTargetIsMql: event.currentTarget === mql,
      bubbles: event.bubbles,
      isTrusted: event.isTrusted,
      cancelable: event.cancelable
    });
  });
  return `${mql.matches}|${mql.media}`;
})()
"#,
        )
        .expect("matchMedia change event setup should evaluate");

    assert_eq!(initial, "false|(prefers-color-scheme: dark)");

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("dark".to_owned()),
        ..Default::default()
    });
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );

    let result = vm
        .eval("JSON.stringify(globalThis.__mqlChangeEvents)")
        .expect("matchMedia change event probe should evaluate");

    assert_eq!(
        result,
        r#"[{"tag":"[object MediaQueryListEvent]","ctor":"MediaQueryListEvent","protoCtor":"MediaQueryListEvent","keys":"isTrusted","type":"change","media":"(prefers-color-scheme: dark)","matches":true,"mediaEnumerable":false,"matchesEnumerable":false,"targetIsMql":true,"currentTargetIsMql":true,"bubbles":false,"isTrusted":true,"cancelable":false}]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn match_media_declared_slots_ignore_string_property_spoofing() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://match-media-declared-slots.test/");

    let initial = vm
        .eval(
            r#"
(() => {
  const mql = matchMedia("(prefers-color-scheme: dark)");
  globalThis.__mqlSlotProbe = [];
  const ownSlots = Object.getOwnPropertyNames(mql)
    .filter(name => name.startsWith("__moliMediaQueryList"))
    .sort();
  function descriptorShape(name) {
    const descriptor = Object.getOwnPropertyDescriptor(MediaQueryList.prototype, name);
    return [
      typeof descriptor.get,
      descriptor.get.name,
      descriptor.get.length,
      typeof descriptor.set,
      descriptor.set ? descriptor.set.name : "",
      descriptor.set ? descriptor.set.length : -1,
      descriptor.enumerable,
      descriptor.configurable,
      Object.prototype.hasOwnProperty.call(mql, name)
    ].join(":");
  }

  MediaQueryList.prototype.__moliMediaQueryListMedia = "(prefers-color-scheme: light)";
  MediaQueryList.prototype.__moliMediaQueryListMatches = true;
  MediaQueryList.prototype.__moliMediaQueryListOnchange = () => {
    __mqlSlotProbe.push("proto-onchange");
  };
  MediaQueryList.prototype.__moliMediaQueryListListeners = {
    change: [() => __mqlSlotProbe.push("proto-listener")]
  };
  Object.assign(mql, {
    __moliMediaQueryListMedia: "(prefers-color-scheme: light)",
    __moliMediaQueryListMatches: true,
    __moliMediaQueryListOnchange: () => {
      __mqlSlotProbe.push("own-onchange");
    },
    __moliMediaQueryListListeners: {
      change: [() => __mqlSlotProbe.push("own-listener")]
    }
  });

  const before = [
    mql.media,
    mql.matches,
    mql.onchange === null
  ].join("|");
  mql.onchange = () => {
    __mqlSlotProbe.push("stale-handler");
  };
  mql.onchange = event => {
    __mqlSlotProbe.push(`handler:${event.media}:${event.matches}:${event.target === mql}`);
  };
  mql.addEventListener("change", event => {
    __mqlSlotProbe.push(`listener:${event.media}:${event.matches}`);
  });
  mql.addEventListener("change", event => {
    __mqlSlotProbe.push(`once:${event.media}:${event.matches}`);
  }, { once: true });
  const removed = event => {
    __mqlSlotProbe.push(`removed:${event.media}:${event.matches}`);
  };
  mql.addEventListener("change", removed);
  mql.removeEventListener("change", removed);
  const afterSet = [
    typeof mql.onchange,
    mql.onchange === mql.__moliMediaQueryListOnchange
  ].join(":");

  return JSON.stringify({
    ownSlots,
    before,
    afterSet,
    descriptors: {
      media: descriptorShape("media"),
      matches: descriptorShape("matches"),
      onchange: descriptorShape("onchange")
    }
  });
})()
"#,
        )
        .expect("matchMedia declared slot spoofing setup should evaluate");

    assert_eq!(
        initial,
        r#"{"ownSlots":[],"before":"(prefers-color-scheme: dark)|false|true","afterSet":"function:false","descriptors":{"media":"function:get media:0:undefined::-1:true:true:false","matches":"function:get matches:0:undefined::-1:true:true:false","onchange":"function:get onchange:0:function:set onchange:1:true:true:false"}}"#
    );

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("dark".to_owned()),
        ..Default::default()
    });
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );

    let result = vm
        .eval("JSON.stringify(globalThis.__mqlSlotProbe)")
        .expect("matchMedia declared slot spoofing events should evaluate");

    assert_eq!(
        result,
        r#"["handler:(prefers-color-scheme: dark):true:true","listener:(prefers-color-scheme: dark):true","once:(prefers-color-scheme: dark):true"]"#
    );

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("light".to_owned()),
        ..Default::default()
    });
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );

    let result = vm
        .eval("JSON.stringify(globalThis.__mqlSlotProbe)")
        .expect("matchMedia declared slot spoofing second event should evaluate");

    assert_eq!(
        result,
        r#"["handler:(prefers-color-scheme: dark):true:true","listener:(prefers-color-scheme: dark):true","once:(prefers-color-scheme: dark):true","handler:(prefers-color-scheme: dark):false:true","listener:(prefers-color-scheme: dark):false"]"#
    );
}

#[test]
fn media_query_list_listeners_use_event_listener_callback_interface_semantics() {
    let mut vm = new_storage_test_vm("https://mql-callback-interface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const mql = matchMedia("(min-width: 0px)");
  const calls = [];

  let operationGets = 0;
  const objectListener = {};
  Object.defineProperty(objectListener, "handleEvent", {
    configurable: true,
    get() {
      operationGets++;
      return function(event) {
        calls.push(
          `object:${this === objectListener}:${event.currentTarget === mql}:${window.event === event}`
        );
      };
    }
  });
  mql.addListener(objectListener);
  // The legacy and EventTarget APIs are aliases. A duplicate registration must
  // neither add a second call nor replace the original registration options.
  mql.addEventListener("change", objectListener, { once: true });

  let callableOperationGets = 0;
  function callable(event) {
    "use strict";
    calls.push(`callable:${this === mql}:${event.currentTarget === mql}`);
  }
  Object.defineProperty(callable, "handleEvent", {
    get() {
      callableOperationGets++;
      throw new Error("the callable branch must not resolve handleEvent");
    }
  });
  mql.addListener(callable);

  const removedBeforeVisit = () => calls.push("removed");
  const late = () => calls.push("late");
  const mutator = () => {
    calls.push("mutator");
    mql.removeListener(removedBeforeVisit);
    mql.addListener(late);
  };
  mql.addListener(mutator);
  mql.addListener(removedBeforeVisit);

  let onceCalls = 0;
  const once = () => {
    onceCalls++;
    // `once` is removed before callback entry, so re-registration is a fresh
    // listener and must survive this dispatch.
    mql.addEventListener("change", once, { once: true });
  };
  mql.addEventListener("change", once, { once: true });

  mql.dispatchEvent(new Event("change"));
  mql.dispatchEvent(new Event("change"));

  mql.removeEventListener("change", objectListener);
  mql.removeListener(callable);
  mql.dispatchEvent(new Event("change"));

  return JSON.stringify({
    calls,
    operationGets,
    callableOperationGets,
    onceCalls
  });
})()
"#,
        )
        .expect("MediaQueryList callback-interface semantics should evaluate");

    assert_eq!(
        result,
        r#"{"calls":["object:true:true:true","callable:true:true","mutator","object:true:true:true","callable:true:true","mutator","late","mutator","late"],"operationGets":2,"callableOperationGets":0,"onceCalls":3}"#
    );
}

#[test]
fn media_controls_list_is_live_forwarded_and_has_a_distinct_supported_token_set() {
    let mut vm = new_parsed_test_vm(
        "https://media-controls-list-tokens.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  for (const el of [new Audio(), document.createElement('video')]) {
    const list = el.controlsList;
    if (!(list instanceof DOMTokenList) || list === el.classList || list.length) return 'initial';
    el.controlsList = 'nodownload nofullscreen nodownload';
    if (list !== el.controlsList || list.length !== 2 || list[0] !== 'nodownload') return 'forward';
    list.remove('nodownload');
    if (el.getAttribute('controlslist') !== 'nofullscreen') return 'write';
    el.setAttribute('controlslist', 'custom');
    if (!list.contains('custom') || list.supports('custom')) return 'tokens';
    for (const name of ['NODOWNLOAD','nofullscreen','noplaybackrate','noremoteplayback']) {
      if (!list.supports(name)) return name;
    }
    if (list.supports('noopener') || el.controls) return 'independent';
  }
  return 'ok';
})()
"##,
        )
        .expect("expose a live controlsList on audio and video elements");
    assert_eq!(result, "ok");
}

#[test]
fn media_query_list_listener_uses_callback_realm_and_exact_window_lifetime() {
    let mut vm = new_parsed_test_vm(
        "https://mql-callback-realm.test/",
        "<!doctype html><html><body></body></html>",
    );

    vm.eval(
        r#"
(() => {
  const iframe = document.createElement("iframe");
  iframe.srcdoc = "<!doctype html><html><body></body></html>";
  document.body.appendChild(iframe);
  globalThis.__mqlCallbackRealmFrame = iframe;
})()
"#,
    )
    .expect("cross-Realm MediaQueryList listener setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = globalThis.__mqlCallbackRealmFrame;
  const other = iframe.contentWindow;
  const mql = matchMedia("(min-width: 0px)");
  globalThis.__mqlCallbackRealmTarget = mql;
  globalThis.__mqlCallbackExpectedRealm = other;
  globalThis.__mqlCallbackRealmFacts = [];

  const callback = other.Function(
    "event",
    `"use strict";
     parent.__mqlCallbackRealmFacts.push([
       this === parent.__mqlCallbackRealmTarget,
       globalThis === parent.__mqlCallbackExpectedRealm,
       window.event === event,
       event.currentTarget === parent.__mqlCallbackRealmTarget
     ]);`
  );
  mql.addListener(callback);
  mql.dispatchEvent(new Event("change"));

  let reported = null;
  const missingOperation = new other.Object();
  const onError = event => {
    reported = {
      relevantTypeError:
        event.error instanceof other.TypeError &&
        !(event.error instanceof TypeError),
      targetIsCallbackWindow: event.currentTarget === other
    };
    event.preventDefault();
  };
  other.addEventListener("error", onError);
  mql.addListener(missingOperation);
  mql.dispatchEvent(new Event("change"));
  other.removeEventListener("error", onError);

  iframe.remove();
  mql.dispatchEvent(new Event("change"));

  return JSON.stringify({
    facts: globalThis.__mqlCallbackRealmFacts,
    reported,
    childDetached: iframe.contentWindow === null
  });
})()
"#,
        )
        .expect("cross-Realm MediaQueryList listener invocation should evaluate");

    assert_eq!(
        result,
        r#"{"facts":[[true,true,true,true],[true,true,true,true]],"reported":{"relevantTypeError":true,"targetIsCallbackWindow":true},"childDetached":true}"#
    );
}

#[test]
fn track_kind_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-track-kind-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["track", "kind", "kind", "captions", "metadata", "subtitles", "metadata"]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn media_source_insertion_starts_selection_before_inline_script() {
    let mut vm = new_storage_html_test_vm("https://media-source-insertion.test/");
    let states = vm
        .eval(
            r#"
(() => {
  const video = document.body.appendChild(document.createElement('video'));
  const before = video.networkState;
  const source = document.createElement('source');
  globalThis.recordSourceInsertionState = () => {
    globalThis.sourceInsertionState = video.networkState;
    source.remove();
  };
  const script = document.createElement('script');
  script.textContent = 'recordSourceInsertionState()';
  const fragment = document.createDocumentFragment();
  fragment.append(script, source);
  video.appendChild(fragment);
  return [before, sourceInsertionState, video.networkState].join(',');
})()
"#,
        )
        .expect("inline script should observe the start of media selection");
    assert_eq!(states, "0,3,3");
    assert_eq!(
        vm.eval("document.querySelector('video').networkState")
            .unwrap(),
        "0"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn media_source_selection_ignores_namespaced_src_attributes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://media-source-attribute.test/",
        "<!doctype html><body>",
        &loader,
    );
    vm.eval(
        r#"
globalThis.selectedMediaSources = null;
{
  const elements = [];
  for (const child of [false, true]) {
    for (const hasNativeSrc of [false, true]) {
      const audio = document.createElement('audio');
      audio.preload = 'none';
      const source = child ? audio.appendChild(document.createElement('source')) : audio;
      source.setAttributeNS('urn:test', 'src', 'data:audio/wav,foreign');
      if (hasNativeSrc) source.setAttributeNS(null, 'src', 'data:audio/wav,selected');
      document.body.appendChild(audio);
      elements.push(audio);
    }
  }
  setTimeout(() => {
    selectedMediaSources = elements.map(audio => audio.currentSrc);
  }, 0);
}
"#,
    )
    .expect("schedule media source selection");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "selectedMediaSources !== null",
        "true",
        "the task after media source selection should run",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(selectedMediaSources)").unwrap(),
        r#"["","data:audio/wav,selected","","data:audio/wav,selected"]"#
    );
}

#[test]
fn video_dimensions_parse_html_integer_prefixes_with_the_signed_limit() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const video = document.createElement('video');
            for (const name of ['width', 'height']) {
                video.setAttributeNS('urn:other', 'n:' + name, '72');
                if (video[name] !== 0) return false;
                for (const [raw, expected] of [['', 0], ['0', 0], [' +41px', 41],
                        ['\f002é', 2], ['\u00a012', 0], ['-1', 0], ['+ 7', 0],
                        ['2147483647', 2147483647], ['2147483648', 0], ['99999999999999999999', 0]]) {
                    video.setAttribute(name, raw);
                    if (video[name] !== expected) return false;
                }
                video.removeAttribute(name);
                if (video[name] !== 0) return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn media_preserves_pitch_is_independent_of_rates_attributes_and_other_elements() {
    let mut vm = new_parsed_test_vm(
        "https://media-preserves-pitch-state.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const {get, set} = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'preservesPitch');
  const audio = new Audio();
  const video = document.createElement('video');
  if (!get.call(audio) || !get.call(video)) return 'initial';
  set.call(audio, 0);
  audio.playbackRate = 1.5;
  if (audio.preservesPitch || !video.preservesPitch || audio.hasAttribute('preservespitch')) return 'state';
  audio.setAttribute('preservespitch', 'true');
  if (audio.preservesPitch) return 'attribute';
  audio.preservesPitch = 'false';
  if (!audio.preservesPitch) return 'boolean';
  try { set.call(document.body, true); return 'brand'; }
  catch (e) { return e instanceof TypeError ? 'ok' : 'exception'; }
})()
"##,
        )
        .expect("retain the preservesPitch preference on media elements");
    assert_eq!(result, "ok");
}

#[test]
fn media_loading_and_dimensions_only_reflect_local_attributes() {
    let mut vm = new_storage_html_test_vm(
        "https://media-loading-and-dimensions-only-reflect-local-attributes.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const ns = 'urn:other';
          for (const tag of ['audio', 'video']) {
            const media = document.createElement(tag);
            const fields = [['loading', 'lazy', 'eager', 'lazy']];
            if (tag === 'video') fields.push(['width', '320', 0, 160], ['height', '240', 0, 120]);
            for (const [field, foreign, initial, local] of fields) {
              media.setAttributeNS(ns, field, foreign);
              if (media[field] !== initial) return false;
              media[field] = local;
              if (media[field] !== local || media.getAttributeNS(null, field) !== String(local)) return false;
              media.removeAttributeNS(null, field);
              if (media[field] !== initial || media.getAttributeNS(ns, field) !== foreign) return false;
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

/// Chrome without capture devices: the promise method rejects with a
/// "NotFoundError" DOMException when audio or video is requested and with a
/// TypeError when neither is; the legacy callback methods exist, require
/// both callbacks and hand the same error to the error callback.
#[test]
fn get_user_media_rejects_like_chrome_without_capture_devices() {
    let mut vm = new_storage_test_vm("https://example.com/");
    vm.exec(
        r#"
        (() => {
          const outcome = (promise) => promise.then(
            () => "resolved",
            (error) => `${error instanceof DOMException ? "DOMException" : error.constructor.name}:${error.name}`
          );
          const legacy = (method) => new Promise((resolve) => {
            navigator[method]({ video: true }, () => resolve("success"),
              (error) => resolve(`${error instanceof DOMException}:${error.name}`));
          });
          let missingCallbacks;
          try {
            navigator.getUserMedia({ audio: true });
          } catch (error) {
            missingCallbacks = error.name;
          }
          return Promise.all([
            outcome(navigator.mediaDevices.getUserMedia({ audio: true })),
            outcome(navigator.mediaDevices.getUserMedia({ video: {} })),
            outcome(navigator.mediaDevices.getUserMedia({})),
            outcome(navigator.mediaDevices.getUserMedia()),
            legacy("getUserMedia"),
            legacy("webkitGetUserMedia"),
          ]).then((outcomes) => {
            globalThis.__gumProbe = JSON.stringify({
              outcomes,
              missingCallbacks,
              lengths: [navigator.getUserMedia.length, navigator.webkitGetUserMedia.length],
              own: Object.prototype.hasOwnProperty.call(navigator, "getUserMedia"),
            });
          });
        })()
        "#,
        None,
    )
    .expect("getUserMedia probe should schedule");
    let result = vm
        .eval("String(globalThis.__gumProbe)")
        .expect("getUserMedia probe should evaluate");
    assert_eq!(
        result,
        r#"{"outcomes":["DOMException:NotFoundError","DOMException:NotFoundError","TypeError:TypeError","TypeError:TypeError","true:NotFoundError","true:NotFoundError"],"missingCallbacks":"TypeError","lengths":[3,3],"own":false}"#
    );
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn add_source_buffer_checks_the_mime_type_before_the_source_state() {
    let mut vm = new_parsed_test_vm(
        "https://add-source-buffer-checks-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const source = new MediaSource();
  const marker = {};
  const types = [
    {toString() { throw marker; }},
    '',
    'video/unsupported',
    'video/mp4; codecs="avc1.64000a"'
  ];
  const outcomes = [];
  for (const type of types) {
    try {
      source.addSourceBuffer(type);
      return 'added a buffer';
    } catch (error) {
      if (error === marker) outcomes.push('marker');
      else if (error instanceof TypeError) outcomes.push('type');
      else if (error instanceof DOMException) outcomes.push(error.name);
      else return 'unexpected error';
    }
  }
  return [...outcomes, source.sourceBuffers.length, source.activeSourceBuffers.length].join('|');
})()
"#,
        )
        .expect("distinguish addSourceBuffer MIME errors on a closed source");
    assert_eq!(
        result,
        "marker|type|NotSupportedError|InvalidStateError|0|0"
    );
}

#[test]
fn audio_param_set_value_at_time_is_shared_and_checks_receivers_before_conversion() {
    let mut vm = new_storage_html_test_vm("https://audioparam-prototype.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const ctx = new OfflineAudioContext(1, 16, 8000);
            const first = ctx.createGain().gain;
            const second = ctx.createOscillator().frequency;
            const method = AudioParam.prototype.setValueAtTime;
            if (typeof method !== 'function' || first.setValueAtTime !== method ||
                second.setValueAtTime !== method || Object.hasOwn(first, 'setValueAtTime'))
                return 'prototype';
            let reads = 0;
            const value = {valueOf() { ++reads; return 128; }};
            try {
                method.call(Object.create(AudioParam.prototype), value, 0);
                return 'invalid receiver accepted';
            } catch (e) {
                if (!(e instanceof TypeError) || reads) return 'conversion before brand';
            }
            if (method.call(second, value, 0) !== second || reads !== 1 ||
                first.value !== 1) return 'borrowed method';
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn video_disable_picture_in_picture_is_a_video_only_boolean_attribute() {
    let mut vm = new_parsed_test_vm(
        "https://video-disable-picture-in-picture.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const video=document.createElement('video');
  const key='disablePictureInPicture';
  if(video[key]!==false || key in document.createElement('audio')) return 'placement';
  video.setAttribute('disablepictureinpicture','false');
  if(video[key]!==true) return 'presence';
  video[key]=0;
  if(video.hasAttribute('disablepictureinpicture')) return 'remove';
  video[key]={valueOf(){throw Error('unexpected coercion');}};
  if(video.getAttribute('disablepictureinpicture')!=='') return 'set';
  if(!video.cloneNode()[key]) return 'clone';
  return 'ok';
})()
"##,
        )
        .expect("reflect disablePictureInPicture on video elements");
    assert_eq!(result, "ok");
}

#[test]
fn remote_playback_opt_out_is_a_live_media_boolean_attribute() {
    let mut vm = new_storage_html_test_vm("https://media-playback-opt-out.test/");
    let result = vm.eval(r##"
        (() => {
            const d = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'disableRemotePlayback');
            if (!d || !d.enumerable || !d.configurable) return 'descriptor';
            for (const tag of ['audio','video']) {
              const x = document.createElement(tag);
              if (x.disableRemotePlayback !== false) return tag;
              x.disableRemotePlayback = 'false';
              if (x.getAttribute('disableremoteplayback') !== '' || Object.hasOwn(x,'disableRemotePlayback')) return 'reflection';
              x.removeAttribute('disableremoteplayback');
              if (x.disableRemotePlayback) return 'remove';
              x.setAttribute('disableremoteplayback','false');
              if (!x.disableRemotePlayback) return 'presence';
              x.disableRemotePlayback = 0;
              if (x.hasAttribute('disableremoteplayback')) return 'clear';
            }
            for (const fn of [d.get, d.set]) {
              try {fn.call(document.body, true); return 'receiver';}
              catch (e) {if (!(e instanceof TypeError)) return e.name;}
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_src_presence_controls_fallback_to_child_candidates() {
    let mut vm = new_storage_html_test_vm("https://media.test/path/index.html");
    let initial = vm
        .eval(
            r###"
    (() => {

        function pick(src) {
            const audio = document.createElement("audio");
            audio.preload = "none";
            if (src !== undefined) audio.setAttribute("src", src);
            // Start selection with all candidates present.
            const candidates = document.createDocumentFragment();
            for (const url of ["", "http://[", "clips/fallback.wav"]) {
                const child = document.createElement("source");
                child.setAttribute("src", url);
                candidates.appendChild(child);
            }
            audio.appendChild(candidates);
            document.body.appendChild(audio);
        }
        pick();
        pick("");
        pick("http://[");
        pick("../direct.wav");
        return [...document.querySelectorAll("audio")].every(audio => audio.currentSrc === "");
    })()
    "###,
        )
        .unwrap();
    assert_eq!(initial, "true");
    let sources = vm
        .eval(r#"JSON.stringify([...document.querySelectorAll("audio")].map(audio => audio.currentSrc))"#)
        .unwrap();
    assert_eq!(
        sources,
        r#"["https://media.test/path/clips/fallback.wav","","","https://media.test/direct.wav"]"#
    );
}

#[test]
fn media_source_selection_skips_inapplicable_media_and_unsupported_types() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let initial = vm.eval(r##"
        (() => {
            function addAudio(first, second) {
                const audio = document.createElement('audio');
                audio.preload = 'none';
                for (const [attrs, path] of [[first, 'first.wav'], [second, 'fallback.wav']]) {
                    const candidate = document.createElement('source');
                    for (const [key, value] of Object.entries(attrs)) candidate.setAttribute(key, value);
                    candidate.src = path;
                    audio.appendChild(candidate);
                }
                document.body.appendChild(audio);
            }
            addAudio({media:'not all'}, {type:'audio/wav'});
            addAudio({type:'text/plain'}, {});
            addAudio({type:'application/octet-stream'}, {});
            addAudio({media:'all', type:'audio/wav'}, {});
            return [...document.querySelectorAll('audio')].every(audio => audio.currentSrc === '');
        })()
    "##).unwrap();
    assert_eq!(initial, "true");
    // Resource selection runs at the stable state after the insertion script.
    let sources = vm
        .eval(
            r#"
        JSON.stringify([...document.querySelectorAll('audio')].map(audio =>
            audio.currentSrc.split('/').pop()))
    "#,
        )
        .unwrap();
    assert_eq!(
        sources,
        r#"["fallback.wav","fallback.wav","first.wav","first.wav"]"#
    );
}

#[test]
fn text_track_metadata_distinguishes_removed_attributes_from_private_slots() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const video = document.createElement('video');
            const element = document.createElement('track');
            element.kind = 'captions';
            element.id = 'english';
            element.label = 'English';
            element.srclang = 'en';
            video.appendChild(element);
            const live = element.track;
            const added = video.addTextTrack('descriptions', 'French', 'fr');
            const metadata = t => [t.kind, t.id, t.label, t.language].join('|');
            if (metadata(live) !== 'captions|english|English|en') return false;
            for (const name of ['kind','id','label','srclang']) element.removeAttribute(name);
            if (metadata(live) !== 'subtitles|||') return false;
            element.setAttribute('kind', 'invalid');
            element.label = 'Updated';
            return metadata(live) === 'metadata||Updated|' &&
                metadata(added) === 'descriptions||French|fr';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn media_play_rejects_invalid_receivers_in_the_method_realm() {
    let mut vm = new_parsed_test_vm(
        "https://media-play-receiver.test/",
        "<!doctype html><body><iframe></iframe><video></video>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const video = document.querySelector('video');
  globalThis.playRejections = 0;
  for (const realm of [window, document.querySelector('iframe').contentWindow]) {
    const {play, pause} = realm.HTMLMediaElement.prototype;
    for (const receiver of [null, {}, document.body, Object.create(realm.HTMLVideoElement.prototype),
                            new Proxy(video, {})]) {
      const promise = play.call(receiver);
      if (Object.getPrototypeOf(promise) !== realm.Promise.prototype) return 'wrong Promise realm';
      promise.catch(error => {
        if (error instanceof realm.TypeError) ++playRejections;
      });
    }
    try { pause.call(document.body); return 'pause accepted a non-media element'; }
    catch (error) { if (!(error instanceof realm.TypeError)) throw error; }
  }
  return video.paused && playRejections === 0 ? 'ok' : 'unexpected synchronous effect';
})()
"#,
        )
        .expect("play must return a promise even when the receiver is invalid");
    assert_eq!(result, "ok");
    assert_eq!(vm.eval("playRejections").unwrap(), "10");
}

#[tokio::test]
async fn media_mute_commands_use_native_state_and_queue_volume_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://mute-command.test/", &loader);
    let initial = vm
        .eval(
            r#"
        document.body.innerHTML = '<audio id="player" muted></audio>' +
            '<button commandfor="player" command="toggle-muted"></button>';
        const audio = document.querySelector('audio');
        const button = document.querySelector('button');
        const muted = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'muted').get;
        const changes = [];
        audio.onvolumechange = () => changes.push(muted.call(audio));
        Object.defineProperty(audio, 'muted', {
            get() { throw Error('author getter'); },
            set() { throw Error('author setter'); }
        });
        button.click();
        [muted.call(audio), audio.defaultMuted, changes.length].join()
    "#,
        )
        .unwrap();
    assert_eq!(initial, "false,true,0");
    run_next_page_media_element_event_for_test(&mut vm, &loader, "command volumechange").await;
    assert_eq!(vm.eval("changes.join()").unwrap(), "false");
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .unwrap()
    );
}
