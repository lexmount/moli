use super::*;

#[test]
fn offline_render_settles_once_and_keeps_the_last_partial_quantum() {
    let mut vm = new_storage_test_vm("https://webaudio.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 129, 8192);
            const source = ctx.createBufferSource();
            source.buffer = ctx.createBuffer(1, ctx.length, ctx.sampleRate);
            source.buffer.getChannelData(0).fill(1);
            source.connect(ctx.destination);
            source.start();
            source.stop(128 / ctx.sampleRate);
            const first = ctx.startRendering();
            let code;
            try { await ctx.startRendering(); } catch (error) { code = error.name; }
            const buffer = await first;
            const samples = buffer.getChannelData(0);
            return [code, ctx.state, buffer.length, samples[127], samples[128]].join('|');
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(
        vm.eval("renderResult").unwrap(),
        "InvalidStateError|closed|129|1|0"
    );
}

#[tokio::test]
async fn borrowed_offline_rendering_uses_the_original_graph_and_clock() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://bindings.test/", &loader);
    let result = vm
        .eval(
            r#"(() => {
        globalThis.audio = new OfflineAudioContext(1, 270, 8192);
        const source = audio.createBufferSource();
        const data = audio.createBuffer(1, 270, 8192);
        data.getChannelData(0).fill(0.25);
        source.buffer = data;
        source.connect(audio.destination);
        source.start();
        const proto = Object.getPrototypeOf(audio);
        if (Reflect.get(proto, 'length', audio) !== 270) return 'length';
        globalThis.done = 'pending';
        proto.startRendering.call(audio).then(buffer => {
            done = [buffer.length, buffer.sampleRate, buffer.getChannelData(0)[269],
                audio.currentTime === 384 / 8192, audio.state].join(':');
        }, error => { done = String(error); });
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.done !== 'pending')",
        "true",
        "borrowed_offline_rendering_uses_the_original_graph_and_clock",
    )
    .await;
    assert_eq!(vm.eval("done").unwrap(), "270:8192:0.25:true:closed");
}

#[test]
fn borrowed_audio_contexts_keep_their_rates_destinations_and_quantum() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const a = new OfflineAudioContext(1, 256, 8192);
        const b = new OfflineAudioContext(2, 128, 48000);
        const aProto = Object.getPrototypeOf(a);
        const bProto = Object.getPrototypeOf(b);
        if (Reflect.get(aProto, 'sampleRate', a) !== 8192 || Reflect.get(bProto, 'sampleRate', b) !== 48000) return 'rates';
        if (Reflect.get(aProto, 'destination', a) !== a.destination || Reflect.get(bProto, 'destination', b) !== b.destination) return 'destination';
        if (Reflect.get(aProto, 'destination', a).context !== a || Reflect.get(bProto, 'destination', b).context !== b) return 'context';
        if (Reflect.get(aProto, 'renderQuantumSize', a) !== 128 || Reflect.get(aProto, 'renderQuantumSize', a) !== a.renderQuantumSize) return 'quantum';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn borrowed_audio_context_close_only_transitions_the_owner() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://bindings.test/", &loader);
    let result = vm.eval(r#"(() => {
        globalThis.audio = new AudioContext();
        globalThis.other = new AudioContext();
        const proto = Object.getPrototypeOf(audio);
        globalThis.result = 'pending';
        proto.close.call(audio).then(() => {
            result = [audio.state, Reflect.get(proto, 'state', audio), other.state !== 'closed'].join(':');
            other.close();
        }, error => { result = error.name; });
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.result !== 'pending')",
        "true",
        "borrowed_audio_context_close_only_transitions_the_owner",
    )
    .await;
    assert_eq!(vm.eval("result").unwrap(), "closed:closed:true");
}

#[test]
fn bounded_offline_audio_constructors_convert_overloads_and_render_size_in_each_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-constructor.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "({}).then(value => globalThis.__offlineConstructorDone = value, error => globalThis.__offlineConstructorDone = String(error));",
        include_str!("offline_audio_context_interfaces.js")
    ))
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__offlineConstructorDone").unwrap(), "true");
}

#[test]
fn retired_child_document_closes_its_offline_audio_contexts() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-audio-retirement.test/");
    vm.eval(
        r#"
globalThis.offlineRetirementResult = 'pending';
(async () => {
    const frame = document.body.appendChild(document.createElement('iframe'));
    const child = frame.contentWindow;
    const idle = new child.OfflineAudioContext(1, 128, 48000);
    const rendering = new child.OfflineAudioContext(1, 128, 48000);
    const parent = new OfflineAudioContext(1, 128, 48000);
    let completionEvents = 0;
    rendering.oncomplete = () => { ++completionEvents; };
    const pending = rendering.startRendering().then(() => null, error => error.name);
    frame.remove();
    let errorName = null;
    try { await idle.startRendering(); } catch (error) { errorName = error.name; }
    const renderErrorName = await pending;
    const parentWasSuspended = parent.state === 'suspended';
    const buffer = await parent.startRendering();
    return JSON.stringify([idle.state, rendering.state, errorName, renderErrorName, completionEvents, parentWasSuspended, buffer.length]);
})().then(value => { globalThis.offlineRetirementResult = value; }, error => {
    globalThis.offlineRetirementResult = String(error);
});
"#,
    )
    .expect("offline context retirement should evaluate");
    assert_eq!(
        vm.eval_after_selected_page_tasks("offlineRetirementResult")
            .unwrap(),
        r#"["closed","closed","InvalidStateError","InvalidStateError",0,true,128]"#,
    );
}

#[tokio::test]
async fn base_audio_context_getters_report_the_whole_last_render_quantum() {
    assert_audio_render_fixture(
        "https://audio-context-clock.test/",
        r#"(async () => {
            const proto = BaseAudioContext.prototype;
            const time = Object.getOwnPropertyDescriptor(proto, 'currentTime');
            const state = Object.getOwnPropertyDescriptor(proto, 'state');
            if (!time || !state || time.set || state.set) return 'prototype';
            const ctx = new OfflineAudioContext(1, 270, 8192);
            if (state.get.call(ctx) !== 'suspended' || time.get.call(ctx) !== 0) return 'initial';
            if (Object.hasOwn(ctx, 'currentTime') || Object.hasOwn(ctx, 'state')) return 'own';
            for (const getter of [time.get, state.get]) {
                try {
                    getter.call({});
                    return 'receiver';
                } catch (error) {
                    if (!(error instanceof TypeError)) return 'error';
                }
            }
            const buffer = await ctx.startRendering();
            if (buffer.length !== 270 || ctx.currentTime !== 384 / 8192 || ctx.state !== 'closed')
                return 'final quantum';
            const real = new AudioContext();
            await real.close();
            if (state.get.call(real) !== 'closed' || typeof time.get.call(real) !== 'number')
                return 'realtime close';
            return true;
        })()"#,
    )
    .await;
}

#[test]
fn audio_context_metadata_is_readonly_and_shared_on_the_owner_prototype() {
    let mut vm = new_storage_test_vm("https://audio-context-readonly-metadata.test/");
    let result = vm.eval(r##"
        (() => {
            const a = new OfflineAudioContext(1, 257, 8000);
            const b = new OfflineAudioContext(2, 129, 48000);
            for (const [owner, key, expected, other] of [
                [BaseAudioContext, 'sampleRate', 8000, 48000],
                [BaseAudioContext, 'destination', a.destination, b.destination],
                [OfflineAudioContext, 'length', 257, 129],
            ]) {
                const d = Object.getOwnPropertyDescriptor(owner.prototype, key);
                if (!d || !d.enumerable || !d.configurable || d.set || Object.hasOwn(a, key)) {
                    return key + ' descriptor';
                }
                if (Reflect.set(a, key, null) || a[key] !== expected || d.get.call(b) !== other) {
                    return key + ' value';
                }
                try { d.get.call({}); return key + ' receiver'; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
            }
            return a.destination !== b.destination && a.destination.context === a ? 'ok' : 'destination';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn offline_audio_suspends_at_quantum_boundaries_and_continues_the_same_render() {
    assert_audio_render_fixture(
        "https://offline-suspension.test/",
        include_str!("offline_audio_suspend.js"),
    )
    .await;
}

#[tokio::test]
async fn offline_audio_chunks_preserve_filter_history_and_timeline() {
    assert_audio_render_fixture(
        "https://offline-chunks.test/",
        include_str!("offline_audio_chunks.js"),
    )
    .await;
}

#[tokio::test]
async fn script_processor_receives_input_without_an_output_connection() {
    assert_audio_render_fixture(
        "https://script-processor.test/",
        r#"
        (async () => {
            const rate = 8192;
            const context = new OfflineAudioContext(1, 768, rate);
            const source = new ConstantSourceNode(context, { offset: 0.25 });
            const processor = context.createScriptProcessor(256, 2, 0);
            source.connect(processor);
            source.start();
            const calls = [];
            processor.addEventListener('audioprocess', event => {
                calls.push([
                    event instanceof AudioProcessingEvent,
                    event.isTrusted,
                    event.inputBuffer.numberOfChannels,
                    event.inputBuffer.length,
                    event.inputBuffer.getChannelData(0).every(sample => sample === 0.25),
                    event.inputBuffer.getChannelData(1).every(sample => sample === 0.25),
                    event.outputBuffer.numberOfChannels,
                    event.playbackTime,
                ]);
                source.disconnect(processor);
            });
            const rendered = await context.startRendering();
            const expected = [[true, true, 2, 256, true, true, 0, 512 / rate]];
            if (JSON.stringify(calls) !== JSON.stringify(expected)) {
                throw Error(`Unexpected audioprocess events ${JSON.stringify(calls)}`);
            }
            if (!rendered.getChannelData(0).every(sample => sample === 0)) {
                throw Error('Input-only processing reached the destination');
            }
        })()
        "#,
    )
    .await;
}

#[tokio::test]
async fn offline_audio_document_unload_closes_contexts_and_rejects_pending_work() {
    assert_audio_render_fixture(
        "https://offline-unload.test/",
        include_str!("offline_audio_unload.js"),
    )
    .await;
}

#[tokio::test]
async fn web_audio_decodes_resampled_pcm_and_rejects_on_document_unload() {
    assert_audio_render_fixture(
        "https://decode-audio.test/",
        include_str!("decode_audio_data.js"),
    )
    .await;
}
