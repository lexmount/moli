use super::*;

#[test]
fn scheduled_buffer_loops_wrap_at_the_exclusive_end_until_stop() {
    let mut vm = new_storage_page_task_executor_test_vm("https://buffer-loop-scheduling.test/");
    vm.eval(
        r##"
        globalThis.result = "pending";
        (async () => {
            const rate = 8000;
            const ctx = new OfflineAudioContext(1, 160, rate);
            const data = ctx.createBuffer(1, 8, rate);
            const channel = data.getChannelData(0);
            for (let i = 0; i < channel.length; i++) channel[i] = (i + 1) / 8;
            const source = ctx.createBufferSource();
            source.buffer = data;
            source.loop = true;
            source.loopStart = 2 / rate;
            source.loopEnd = 6 / rate;
            source.connect(ctx.destination);
            source.start(5 / rate, 1 / rate);
            source.stop(134 / rate);
            const pcm = (await ctx.startRendering()).getChannelData(0);
            for (let i = 0; i < pcm.length; i++) {
                const index = i === 5 ? 1 : 2 + (i - 6) % 4;
                const expected = i < 5 || i >= 134 ? 0 : (index + 1) / 8;
                if (pcm[i] !== expected) return [i, pcm[i], expected].join();
            }
            return 'ok';
        })().then(value => result = value, error => result = String(error));
    "##,
    )
    .unwrap();
    assert_eq!(vm.eval_after_selected_page_tasks("result").unwrap(), "ok");
}

#[test]
fn borrowed_scheduled_source_factories_use_the_registered_child_context() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-sources.test/");
    vm.eval(
        r###"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.child = document.querySelector('iframe').contentWindow;
        globalThis.audio = new child.OfflineAudioContext(1, 64, 44100);
        void (globalThis.view = new Proxy(audio, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm.eval(r###"(() => {
        for (const [method, type] of [['createBufferSource', 'AudioBufferSourceNode'], ['createConstantSource', 'ConstantSourceNode']]) {
            const node = BaseAudioContext.prototype[method].call(view);
            if (Object.getPrototypeOf(node) !== child[type].prototype) return type;
            if (node.context !== audio) return 'owner';
            node.connect(audio.destination);
            node.disconnect();
        }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn registered_scheduled_sources_share_one_start_and_ended_handler() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const source = ctx.createBufferSource();
        const constant = ctx.createConstantSource();
        globalThis.sourceView = new Proxy(source, {});
        globalThis.constantView = new Proxy(constant, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["sourceView", "constantView"]);
    let result = vm
        .eval(
            r###"(() => {
        const buffer = ctx.createBuffer(1, 32, 48000);
        sourceView.buffer = buffer;
        sourceView.loop = true;
        sourceView.loopStart = 0.125;
        sourceView.loopEnd = 0.25;
        if (source.buffer !== buffer || !source.loop || source.loopStart !== 0.125 ||
            source.loopEnd !== 0.25 || sourceView.playbackRate !== source.playbackRate ||
            constantView.offset !== constant.offset) return 'properties';
        for (const [view, node] of [[sourceView, source], [constantView, constant]]) {
            const ended = () => {};
            view.onended = ended;
            if (node.onended !== ended) return 'handler';
            view.start();
            try { node.start(); return 'double start'; }
            catch (e) { if (e.name !== 'InvalidStateError') throw e; }
            view.stop(1);
        }
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn scheduled_sources_have_native_interfaces_conversion_and_receiver_validation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-source-interfaces.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__audioSourceDone = value, error => globalThis.__audioSourceDone = String(error));", include_str!("audio_source_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__audioSourceDone").unwrap(), "true");
}

#[test]
fn registered_oscillator_updates_the_native_periodic_wave_and_type() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const osc = ctx.createOscillator();
        const wave = ctx.createPeriodicWave(new Float32Array([0, 1]), new Float32Array([0, 0]));
        globalThis.oscView = new Proxy(osc, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["oscView"]);
    let result = vm.eval(r###"(() => {
        oscView.type = 'square';
        if (osc.type !== 'square' || oscView.frequency !== osc.frequency || oscView.detune !== osc.detune)
            return 'properties';
        oscView.setPeriodicWave(wave);
        if (osc.type !== 'custom') return 'wave';
        try { oscView.setPeriodicWave({}); return 'invalid'; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        if (osc.type !== 'custom') return 'changed';
        osc.type = 'sine';
        if (oscView.type !== 'sine') return 'read';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn new_sources_do_not_reuse_the_oscillator_rendering_fingerprint() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-source-backend.test/");
    vm.eval(&format!("({}).then(value => globalThis.__audioSourceDone = value, error => globalThis.__audioSourceDone = String(error));", include_str!("audio_source_backend_guards.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__audioSourceDone").unwrap(), "true");
}

#[test]
fn offline_bufferless_sources_end_only_at_a_scheduled_stop() {
    let mut vm = new_storage_test_vm("https://buffer-source-null-end.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 512, 8192);
            const ended = [];
            for (const name of ['open', 'stopped', 'later', 'sampled']) {
                const source = ctx.createBufferSource();
                if (name === 'sampled') source.buffer = ctx.createBuffer(1, 24, ctx.sampleRate);
                source.onended = () => ended.push(name);
                source.connect(ctx.destination);
                source.start();
                if (name === 'stopped') source.stop(192 / ctx.sampleRate);
                if (name === 'later') source.stop(1);
            }
            const data = (await ctx.startRendering()).getChannelData(0);
            if (data.some(v => v !== 0)) return 'non-silent output';
            if (ended.join() !== 'sampled,stopped') return 'ended: ' + ended;
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
