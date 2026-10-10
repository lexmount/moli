use super::*;

#[test]
fn media_stream_frontend_preserves_empty_streams_overloads_receivers_and_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-streams.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    assert_eq!(
        vm.eval(include_str!(
            "../../../tests/fixtures/media-stream-frontend.js"
        ))
        .unwrap(),
        "true"
    );
}

#[test]
fn media_track_configuration_preserves_hints_snapshots_brands_and_realms() {
    for url in [
        "https://media-track-configuration.test/",
        "http://media-track-configuration.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!(
            "../../../tests/fixtures/media-track-configuration.js"
        ))
        .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.complete && __uiEventResults.total===114 && new Set(__uiEventResults.checks.map(row=>row.name)).size===114").unwrap(), "true");
    }
}

#[test]
fn media_track_configuration_registered_proxies_keep_native_slots_and_clone_hints() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://media-track-configuration.test/proxy");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    install_inert_media_tracks(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
      const assert=(ok,message)=>{if(!ok)throw Error(message)};
      const other=document.querySelector('iframe').contentWindow;
      const main=Object.getOwnPropertyDescriptor(MediaStreamTrack.prototype,'contentHint');
      const borrowed=Object.getOwnPropertyDescriptor(other.MediaStreamTrack.prototype,'contentHint');
      borrowed.set.call(nativeaudio,'speech-recognition');
      assert(main.get.call(audio)==='speech-recognition' && borrowed.get.call(nativeaudio)==='speech-recognition','native Proxy uses original private state');
      Object.defineProperty(audio,'contentHint',{get(){throw Error('author contentHint getter')}});
      const clone=other.MediaStreamTrack.prototype.clone.call(nativeaudio);
      assert(clone instanceof MediaStreamTrack && clone.contentHint==='speech-recognition','clone copies private hint and keeps owner realm');
      main.set.call(clone,'music');
      assert(main.get.call(audio)==='speech-recognition','independent clone state');
      for(const method of ['getCapabilities','getConstraints','getSettings']){
        const first=other.MediaStreamTrack.prototype[method].call(nativeaudio);
        assert(Object.getPrototypeOf(first)===other.Object.prototype && Reflect.ownKeys(first).length===0,'initial dictionaries have no invented settings');
        first.width=999;
        assert(Reflect.ownKeys(MediaStreamTrack.prototype[method].call(audio)).length===0,'snapshot writes do not mutate track');
      }
      let conversions=0,error;
      try{borrowed.set.call(new Proxy(nativeaudio,{}),{toString(){conversions++;return 'music'}})}catch(caught){error=caught}
      assert(error instanceof other.TypeError && conversions===0,'author wrapper around native Proxy is rejected before conversion');
      MediaStreamTrack.prototype.stop.call(nativeaudio);
      assert(main.get.call(nativeaudio)==='speech-recognition' && clone.readyState==='live','ending the original retains independent clone hint');
      clone.stop();return true;
    })()"#).unwrap(),"true");
}

pub(super) fn install_inert_media_tracks(vm: &mut ScriptVm) {
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (name, proxy_name, kind, label) in [
            ("audio", "nativeaudio", "audio", &[0x61, 0xd800][..]),
            ("video", "nativevideo", "video", &[0x76][..]),
        ] {
            let track = crate::context_bootstrap::inert_track_for_test(scope, kind, label);
            assert_eq!(
                global.create_data_property(
                    scope,
                    crate::util::v8str(scope, name).into(),
                    track.into()
                ),
                Some(true)
            );
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, track, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            assert_eq!(
                global.create_data_property(
                    scope,
                    crate::util::v8str(scope, proxy_name).into(),
                    proxy.into()
                ),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn registered_media_streams_keep_membership_snapshots_and_clones_distinct() {
    let mut vm = new_storage_page_task_executor_test_vm("https://tracks.test/");
    vm.eval(
        r###"
        globalThis.stream = new MediaStream();
        globalThis.track = document.createElement('canvas').captureStream(0).getVideoTracks()[0];
        globalThis.streamView = new Proxy(stream, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["streamView"]);
    let result = vm.eval(r###"(() => {
        if (streamView.active || streamView.getTracks().length) return 'initial';
        streamView.addTrack(track);
        streamView.addTrack(track);
        const tracks = stream.getTracks();
        if (!streamView.active || tracks.length !== 1 || streamView.getTrackById(track.id) !== track) return 'lookup';
        if (streamView.getVideoTracks()[0] !== track || streamView.getAudioTracks().length) return 'filter';
        const copy = streamView.clone();
        streamView.removeTrack(track);
        if (stream.active || tracks[0] !== track || streamView.getTrackById(track.id) !== null) return 'removal';
        if (!copy.active || copy.getTracks()[0] === track) return 'clone';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_media_track_sets_snapshots_clones_and_stop_use_private_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://native-media-streams.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    install_inert_media_tracks(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, name) => {if (!ok) throw Error(name)};
      const other = document.querySelector('iframe').contentWindow;
      const state = Object.getOwnPropertyDescriptor(MediaStreamTrack.prototype, 'readyState').get;
      const tracks = [audio, video];
      const stream = new MediaStream([audio, nativeaudio, audio, video]);
      assert(stream.getTracks().length === 2 && stream.active, 'native identity deduplication');
      assert(stream.getAudioTracks()[0] === audio && stream.getVideoTracks()[0] === video, 'native kind filters');
      assert(audio.label === 'a\ud800' && audio.enabled && !audio.muted && audio.readyState === 'live', 'source metadata');
      const id = audio.id;
      for (const [key, value] of [['id', id], ['kind', 'audio'], ['readyState', 'live']]) {
        Object.defineProperty(audio, key, {get() {throw Error('author track getter read: '+key)}});
      }
      assert(stream.getTrackById(id) === audio && stream.getAudioTracks()[0] === audio && stream.active, 'private metadata');
      const snapshot = stream.getTracks(); snapshot.length = 0;
      assert(stream.getTracks().length === 2, 'fresh track set snapshot');
      const copied = new other.MediaStream(stream);
      assert(copied instanceof other.MediaStream && copied.id !== stream.id && copied.getAudioTracks()[0] === audio, 'copy shares original tracks');
      Object.defineProperty(stream, Symbol.iterator, {get() {throw Error('stream overload consulted iterator')}});
      assert(new MediaStream(stream).getTracks()[0] === audio, 'native stream overload');
      let conversions = 0;
      audio.enabled = {valueOf() {conversions++; throw Error('ToBoolean coercion')}};
      assert(conversions === 0 && audio.enabled, 'boolean setter does not coerce objects');
      audio.enabled = false;
      assert(stream.active, 'disabled tracks remain live');
      let ended = 0; audio.onended = () => ended++; audio.addEventListener('ended', () => ended++);
      let mutations = 0; stream.onaddtrack = stream.onremovetrack = () => mutations++;
      stream.removeTrack(nativeaudio);
      assert(stream.getAudioTracks().length === 0 && state.call(audio) === 'live', 'native proxy removal');
      stream.addTrack(nativeaudio); stream.addTrack(audio);
      assert(stream.getTracks().length === 2 && mutations === 0, 'script mutations have no notifications');
      const cloned = other.MediaStream.prototype.clone.call(stream);
      assert(cloned instanceof MediaStream && cloned.id !== stream.id && cloned.getTracks().length === 2, 'clone allocation realm');
      const audioClone = cloned.getAudioTracks()[0];
      assert(audioClone instanceof MediaStreamTrack && audioClone !== audio && audioClone.id !== id && audioClone.label === 'a\ud800' && !audioClone.enabled, 'native track clone metadata');
      assert(copied.getTracks() instanceof other.Array && copied.clone().getTracks()[0] instanceof other.MediaStreamTrack, 'stream allocation realm applies to cloned tracks');
      MediaStreamTrack.prototype.stop.call(nativeaudio);
      assert(ended === 0 && copied.getAudioTracks()[0] === audio, 'stop has no ended event or removal');
      assert(state.call(audio) === 'ended' && audioClone.readyState === 'live', 'stopping one clone leaves the source in use');
      MediaStreamTrack.prototype.stop.call(video);
      assert(!stream.active && !copied.active && cloned.active, 'active follows shared original track states');
      const endedClone = other.MediaStreamTrack.prototype.clone.call(audio);
      assert(endedClone.readyState === 'ended' && endedClone.id !== id, 'ended track clone');
      audio.enabled = true;
      assert(audio.enabled, 'ended track enabled setter');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn native_media_track_sequences_and_events_reject_author_proxies_without_traps() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-track-brands.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    install_inert_media_tracks(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, name) => {if (!ok) throw Error(name)};
      const other = document.querySelector('iframe').contentWindow;
      let traps = 0;
      const proxy = new Proxy(audio, {get() {traps++; throw Error('get')}, getPrototypeOf() {traps++; throw Error('prototype')}});
      const revoked = Proxy.revocable(audio, {}); revoked.revoke();
      const stream = new MediaStream();
      for (const invalid of [{}, Object.create(audio), Object.create(MediaStreamTrack.prototype), proxy, revoked.proxy]) {
        for (const action of [() => new other.MediaStream([invalid]), () => other.MediaStream.prototype.addTrack.call(stream, invalid),
            () => new other.MediaStreamTrackEvent('addtrack', {track: invalid}), () => other.MediaStreamTrack.prototype.clone.call(invalid)]) {
          let error; try {action()} catch(caught) {error=caught}
          assert(error instanceof other.TypeError && !(error instanceof TypeError), 'callee realm brand errors');
        }
      }
      assert(traps === 0 && stream.getTracks().length === 0, 'invalid native inputs are not unwrapped');
      const log = [], marker = {};
      const iterable = {[Symbol.iterator]() {log.push('iterator'); return {next() {log.push('next'); return {value: proxy, done:false}}, get return() {throw Error('IteratorClose')}}}};
      let error; try {new MediaStream(iterable)} catch(caught) {error=caught}
      assert(error instanceof TypeError && log.join() === 'iterator,next' && traps === 0, 'sequence converts each item before next and does not IteratorClose');
      const event = new other.MediaStreamTrackEvent('addtrack', {bubbles:true,cancelable:true,composed:true,track:nativeaudio});
      assert(event.track === nativeaudio && event.track === event.track && event.bubbles && event.cancelable && event.composed && !event.isTrusted, 'native track event');
      const descriptor = Object.getOwnPropertyDescriptor(MediaStreamTrackEvent.prototype, 'track');
      assert(descriptor.get.call(event) === nativeaudio && !descriptor.set, 'track event cross-realm accessor');
      const getterLog = [];
      const init = {get bubbles() {getterLog.push('bubbles'); return false}, get cancelable() {getterLog.push('cancelable'); return false},
        get composed() {getterLog.push('composed'); return false}, get track() {getterLog.push('track'); throw marker}};
      try {new MediaStreamTrackEvent('type', init)} catch(caught) {error=caught}
      assert(error === marker && getterLog.join() === 'bubbles,cancelable,composed,track', 'inherited dictionary conversion and exception identity');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn registered_media_tracks_share_hint_updates_but_not_clone_lifetimes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://tracks.test/");
    vm.eval(
        r###"
        globalThis.track = document.createElement('canvas').captureStream(0).getVideoTracks()[0];
        globalThis.trackView = new Proxy(track, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["trackView"]);
    let result = vm.eval(r###"(() => {
        trackView.contentHint = 'detail';
        trackView.contentHint = 'speech';
        trackView.enabled = false;
        if (track.enabled || track.contentHint !== 'detail') return 'write';
        const copy = trackView.clone();
        if (copy.enabled || copy.contentHint !== 'detail' || copy.id === track.id) return 'clone';
        trackView.enabled = true;
        trackView.stop();
        if (copy.enabled || track.readyState !== 'ended' || copy.readyState !== 'live') return 'stop';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_canvas_media_stream_retains_rgba_frames_and_independent_track_lifetimes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-media-stream.test/");
    vm.eval(r#"
      globalThis.captureResult = null;
      (async () => {
        const check = (value, message) => { if (!value) throw new Error(message); };
        const canvas = document.createElement('canvas');
        canvas.width = 4; canvas.height = 3;
        const context = canvas.getContext('2d');
        const stream = canvas.captureStream(0);
        const track = stream.getVideoTracks()[0];
        check(stream instanceof MediaStream && stream.active && stream.getAudioTracks().length === 0, 'stream track set');
        check(track instanceof CanvasCaptureMediaStreamTrack && track.canvas === canvas, 'native canvas track');
        track.contentHint = 'motion';
        track.contentHint = 'speech';
        const clone = stream.clone().getVideoTracks()[0];
        check(clone instanceof CanvasCaptureMediaStreamTrack && clone.canvas === canvas && clone.id !== track.id, 'canvas clone');
        check(track.contentHint === 'motion' && clone.contentHint === 'motion', 'track hints follow the source kind');
        const settings = track.getSettings();
        check(Object.keys(settings).includes('width') && settings.width === 4 && settings.height === 3 && settings.frameRate === 0, 'canvas settings');
        const capture = new ImageCapture(track);
        const output = document.createElement('canvas').getContext('2d');
        const sample = async promise => {
          const bitmap = await promise;
          check(bitmap instanceof ImageBitmap && bitmap.width === 4 && bitmap.height === 3, 'captured image');
          output.clearRect(0, 0, 1, 1);
          output.drawImage(bitmap, 0, 0);
          bitmap.close();
          return [...output.getImageData(0, 0, 1, 1).data].join(',');
        };
        const draw = rgb => {
          context.fillStyle = rgb;
          context.fillRect(0, 0, 4, 3);
        };
        const first = capture.grabFrame();
        draw('rgb(20, 40, 60)');
        check(await sample(first) === '20,40,60,255', 'first draw settles pending grab');
        draw('rgb(70, 80, 90)');
        check(await sample(capture.grabFrame()) === '20,40,60,255', 'manual capture holds its last frame');
        clone.requestFrame();
        draw('rgb(100, 120, 140)');
        check(await sample(capture.grabFrame()) === '100,120,140,255', 'clone requests a fresh shared frame');
        track.enabled = false;
        check(await capture.grabFrame().then(() => '', e => e.name) === 'InvalidStateError', 'disabled track rejects read');
        track.enabled = true;
        track.stop();
        check(track.readyState === 'ended' && clone.readyState === 'live' && !stream.active, 'stop is per track');
        check(await capture.grabFrame().then(() => '', e => e.name) === 'InvalidStateError', 'ended track rejects read');
        const neverPainted = document.createElement('canvas').captureStream(0).getVideoTracks()[0];
        const waiting = new ImageCapture(neverPainted).grabFrame().then(() => '', e => e.name);
        neverPainted.stop();
        check(await waiting === 'InvalidStateError', 'stop rejects a pending read');
        clone.stop();
        return 'passed';
      })().then(value => captureResult = value, error => captureResult = String(error));
    "#).unwrap();
    assert_eq!(vm.eval("captureResult").unwrap(), "passed");
}

#[test]
fn media_streams_are_window_interfaces_and_only_image_capture_is_secure_context_only() {
    let mut vm = new_storage_page_task_executor_test_vm("http://media-stream-exposure.test/");
    assert_eq!(
        vm.eval(
            r#"
          !isSecureContext && typeof MediaStream === 'function' &&
          typeof MediaStreamTrackEvent === 'function' &&
          typeof CanvasCaptureMediaStreamTrack === 'function' &&
          webkitMediaStream === MediaStream && typeof ImageCapture === 'undefined'
        "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn native_canvas_capture_rejects_frames_from_a_tainted_canvas_draw() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-capture-taint.test/");
    vm.eval(r#"
      globalThis.taintedSource = document.createElement('canvas');
      const taintedContext = taintedSource.getContext('2d');
      taintedContext.fillStyle = 'red';
      taintedContext.fillRect(0, 0, 5, 5);
      globalThis.destination = document.createElement('canvas');
      globalThis.destinationContext = destination.getContext('2d');
      globalThis.destinationTrack = destination.captureStream(0).getVideoTracks()[0];
      globalThis.destinationCapture = new ImageCapture(destinationTrack);
      globalThis.rejectedFrame = null;
      destinationCapture.grabFrame().then(() => rejectedFrame = 'unexpected', e => rejectedFrame = e.name);
    "#).unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let source = global
            .get(scope, crate::util::v8str(scope, "taintedSource").into())
            .unwrap()
            .try_cast::<v8::Object>()
            .unwrap();
        crate::context_bootstrap::taint_canvas_for_capture_test(scope, source);
        Ok(())
    })
    .unwrap();
    vm.eval("destinationContext.drawImage(taintedSource, 0, 0)")
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
          (() => {
            let error;
            try { destination.captureStream(); } catch (caught) { error = caught.name; }
            return [destinationTrack.muted, rejectedFrame, error];
          })().join('|')
        "#
        )
        .unwrap(),
        "true|UnknownError|SecurityError"
    );
    assert_eq!(
        vm.eval("destination.width = 4; destinationTrack.muted")
            .unwrap(),
        "false"
    );
}
