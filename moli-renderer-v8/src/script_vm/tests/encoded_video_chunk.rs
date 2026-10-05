use super::*;

#[test]
fn encoded_video_chunk_preserves_native_identity_and_callee_error_realms() {
    for url in [
        "https://shell-interfaces.test/",
        "http://shell-interfaces.test/",
        "http://localhost/",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
            .unwrap();
        assert_eq!(
            vm.eval(include_str!("encoded_video_chunk_shell.js"))
                .unwrap(),
            "ok",
            "{url}"
        );
    }
}

#[test]
fn audio_data_transfer_commits_only_after_graph_serialization() {
    let mut vm = new_storage_html_test_vm("https://audio-data-transfer-list.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const make = () => new AudioData({format:'u8', sampleRate:8000, numberOfFrames:4,
                numberOfChannels:1, timestamp:17, data:new Uint8Array([0,64,128,255])});
            const a=make(), b=make();
            try { structuredClone([a, () => {}], {transfer:[a, b]}); return 'cloned function'; }
            catch(e) { if(e.name !== 'DataCloneError') return e.name; }
            if(!a.format || !b.format) return 'premature close';
            const copy = structuredClone([a, a], {transfer:[a, b]});
            if(a.format!==null || b.format!==null || copy[0]!==copy[1]) return 'transfer alias';
            const out = new Uint8Array(4);
            copy[0].copyTo(out,{planeIndex:0});
            if (out.join() !== '0,64,128,255') return 'samples';
            copy[0].close();
            try { copy[1].allocationSize({planeIndex:0}); return 'open alias'; }
            catch(e) { if(e.name !== 'InvalidStateError') return e.name; }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn encoded_video_chunk_preserves_bytes_transfer_conversion_and_serialization() {
    let mut vm = new_storage_page_task_executor_test_vm("https://encoded-video-chunk.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("encoded_video_chunk.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn encoded_video_chunk_members_accept_detached_prototypes_and_reject_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://encoded-video-chunk.test/");
    vm.eval("globalThis.nativeChunk = new EncodedVideoChunk({type:'delta', timestamp:-5, data:new Uint8Array([4,5])})").unwrap();
    assert_eq!(
        vm.eval(
            r#"
            const proto = EncodedVideoChunk.prototype;
            Object.setPrototypeOf(nativeChunk, null);
            ['type', 'timestamp', 'duration', 'byteLength']
                .map(name => String(Reflect.get(proto, name, nativeChunk))).join('|')
        "#
        )
        .unwrap(),
        "delta|-5|null|2"
    );
    assert_eq!(
        vm.eval(
            "const dest = new Uint8Array(2); proto.copyTo.call(nativeChunk, dest); Array.from(dest).join(',')"
        )
        .unwrap(),
        "4,5"
    );
    assert_eq!(vm.eval("try { proto.copyTo.call(new Proxy(nativeChunk, {}), dest); 'accepted' } catch(error) { error.name }").unwrap(), "TypeError");
}

#[test]
fn encoded_audio_chunk_snapshots_and_clones_native_bytes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://encoded-audio-chunk.test/");
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const input = Uint8Array.of(4, 5, 6);
  const chunk = new EncodedAudioChunk(
    {type: "delta", timestamp: -7, duration: 11, data: input}
  );
  input.fill(99);
  const clone = structuredClone(chunk);
  const result = new Uint8Array(5);
  clone.copyTo(result.subarray(1, 4));
  return JSON.stringify([
    clone instanceof EncodedAudioChunk,
    clone.type,
    clone.timestamp,
    clone.duration,
    clone.byteLength,
    Array.from(result)
  ]);
})()
"#,
        )
        .unwrap(),
        r#"[true,"delta",-7,11,3,[0,4,5,6,0]]"#
    );
}

#[test]
fn audio_data_copies_bounded_frame_windows_into_separate_float_planes() {
    let mut vm = new_storage_html_test_vm("https://audio-data-plane-window.test/");
    let result = vm.eval(r##"
        (() => {
            const samples = new Int16Array([0, 10, -32768, -8192, -16384, -4096, 32767, 13]);
            const audio = new AudioData({
                format: 's16', numberOfChannels: 2, sampleRate: 8000, numberOfFrames: 4,
                timestamp: -17, data: samples
            });
            const options = {planeIndex: 0, format: 'f32-planar', frameOffset: 1, frameCount: 2};
            if (audio.allocationSize(options) !== 8) return 'allocation';
            const data = new Float32Array(4).fill(7);
            audio.copyTo(new DataView(data.buffer, 4, 8), options);
            if (data.join() !== '7,-1,-0.5,7') return 'planar ' + data;
            const bytes = new Uint8Array(7).fill(53);
            try {
                audio.copyTo(bytes, options);
                return 'accepted short view';
            } catch (error) {
                if (!(error instanceof RangeError) || !bytes.every(n => n === 53)) return String(error);
            }
            const other = audio.clone();
            audio.close();
            other.copyTo(data.subarray(1, 3), {...options, planeIndex: 1});
            if (data[1] !== -0.25 || data[2] !== -0.125) return 'other plane: ' + data;
            other.close();
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn audio_data_native_clone_and_transfer_keep_samples() {
    let mut vm = new_storage_test_vm("https://audio-data-resource.test/");
    let observed = vm
        .eval(
            r#"
(() => {
    const source = new AudioData({
        data: new Uint8Array([19, 51]), format: 'u8', sampleRate: 8000,
        numberOfFrames: 2, numberOfChannels: 1, timestamp: -40
    });
    const copied = structuredClone(source);
    if (source.format !== 'u8') return 'cloning closed the source';
    const transferred = structuredClone(source, {transfer: [source]});
    const bytes = new Uint8Array(2);
    transferred.copyTo(bytes, {planeIndex: 0});
    return [source.format, copied.timestamp, transferred.timestamp, ...bytes].join('|');
})()
"#,
        )
        .expect("native AudioData should serialize and transfer");
    assert_eq!(observed, "|-40|-40|19|51");
}

#[test]
fn encoded_audio_chunk_transfers_a_subview_atomically_and_clones_shared_identity() {
    let mut vm = new_storage_html_test_vm("https://encoded-audio-subviews.test/");
    let result = vm.eval(r##"
        (() => {
            const bytes = new Uint8Array([0, 7, 8, 9, 0]);
            const make = transfer => new EncodedAudioChunk({
                type: 'delta', timestamp: -42, duration: 123,
                data: new DataView(bytes.buffer, 1, 3), transfer
            });
            try {
                make([bytes.buffer, bytes.buffer]);
                return 'duplicate transfer';
            } catch (error) {
                if (error.name !== 'DataCloneError' || bytes.byteLength !== 5) return 'transfer rollback';
            }
            const chunk = make([bytes.buffer]);
            if (bytes.byteLength || chunk.byteLength !== 3) return 'ownership';
            const [a, b] = structuredClone([chunk, chunk]);
            if (a === chunk || a !== b || a.type !== 'delta' ||
                a.timestamp !== -42 || a.duration !== 123) return 'clone';
            const output = new Uint8Array(5).fill(12);
            a.copyTo(new DataView(output.buffer, 1, 3));
            if (output.join() !== '12,7,8,9,12') return 'view range';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn encoded_video_chunk_rejects_indexed_db_storage_and_roundtrips_message_ports() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://encoded-video-chunk-storage.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("encoded_video_chunk_storage.js"))
        .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__uiEventResults.complete")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}
