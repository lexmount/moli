use super::*;

#[test]
fn iir_filters_use_native_coefficients_webidl_and_analytic_frequency_responses() {
    let mut vm = new_storage_page_task_executor_test_vm("https://iir-filters.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__iirDone = value, error => globalThis.__iirDone = String(error));", include_str!("iir_filter_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__iirDone").unwrap(), "true");
}

#[test]
fn iir_filters_render_offline_pcm_and_keep_tail_history() {
    let mut vm = new_storage_page_task_executor_test_vm("https://iir-rendering.test/");
    vm.eval(&format!("({}).then(value => globalThis.__iirRenderDone = value, error => globalThis.__iirRenderDone = String(error));", include_str!("iir_filter_rendering.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__iirRenderDone").unwrap(), "true");
}

#[test]
fn iir_keeps_each_channel_history_across_distinct_render_quanta() {
    let mut vm = new_storage_test_vm("https://iir-stereo-memory.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(2, 270, 8192);
            const src = ctx.createBufferSource();
            src.buffer = ctx.createBuffer(2, 270, ctx.sampleRate);
            src.buffer.getChannelData(0)[127] = 1;
            src.buffer.getChannelData(1)[255] = -0.5;
            const filter = ctx.createIIRFilter([0, 0.5], [1, -0.5]);
            src.connect(filter).connect(ctx.destination);
            src.start();
            const result = await ctx.startRendering();
            for (const channel of [0, 1]) {
                const data = result.getChannelData(channel);
                const start = channel ? 256 : 128;
                const gain = channel ? -0.25 : 0.5;
                for (let i = 0; i < data.length; i++) {
                    const expected = i < start ? 0 : gain * (0.5 ** (i - start));
                    if (Math.abs(data[i] - expected) > 1e-7) return [channel, i, data[i], expected];
                }
            }
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
