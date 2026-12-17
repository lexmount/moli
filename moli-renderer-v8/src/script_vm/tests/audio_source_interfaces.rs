use super::*;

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
