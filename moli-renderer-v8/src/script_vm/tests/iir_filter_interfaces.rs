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
fn offline_iir_processing_preserves_filter_history() {
    let mut vm = new_storage_page_task_executor_test_vm("https://iir-render.test/");
    vm.eval(&format!("({}).then(value => globalThis.__iirBackendDone = value, error => globalThis.__iirBackendDone = String(error));", include_str!("iir_filter_backend_guards.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__iirBackendDone").unwrap(), "true");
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

#[tokio::test(flavor = "current_thread")]
async fn iir_filter_offline_processing_and_automatic_pull() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://iir-processing.test/", &loader);
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("iir_filter_rendering.js")).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "typeof __nodeReplacementResults === 'object'",
        "true",
        "IIR renders should finish",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
}

#[test]
fn iir_denominator_normalization_does_not_alias_caller_arrays() {
    let mut vm = new_storage_test_vm("https://webaudio.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 16, 8192);
            const source = ctx.createBufferSource();
            source.buffer = ctx.createBuffer(1, 8, ctx.sampleRate);
            source.buffer.getChannelData(0)[0] = 1;
            const numerator = [1], denominator = [2, -1];
            const filter = ctx.createIIRFilter(numerator, denominator);
            source.connect(filter).connect(ctx.destination);
            numerator[0] = 0;
            denominator[1] = 0;
            source.start();
            const result = await ctx.startRendering();
            return result.getChannelData(0).slice(0, 4).join('|');
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "0.5|0.25|0.125|0.0625");
}
