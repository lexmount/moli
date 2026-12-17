use super::*;

#[test]
fn wave_shapers_use_native_curves_and_webidl_bindings() {
    let mut vm = new_storage_page_task_executor_test_vm("https://wave-shapers.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__waveShaperDone = value, error => globalThis.__waveShaperDone = String(error));", include_str!("wave_shaper_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__waveShaperDone").unwrap(), "true");
}

#[test]
fn wave_shaper_renders_curve_processing_and_dc_output() {
    let mut vm = new_storage_page_task_executor_test_vm("https://wave-shaper-backend.test/");
    vm.eval(&format!("({}).then(value => globalThis.__waveShaperBackendDone = value, error => globalThis.__waveShaperBackendDone = String(error));", include_str!("wave_shaper_backend_guards.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__waveShaperBackendDone").unwrap(), "true");
}

#[test]
fn wave_shaper_samples_the_assigned_curve_across_a_quantum_boundary() {
    let mut vm = new_storage_test_vm("https://wave-shaper-edges.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 256, 8192);
            const src = ctx.createBufferSource();
            src.buffer = ctx.createBuffer(1, 256, ctx.sampleRate);
            const input = [-2, -1, -0.5, 0, 0.5, 1, 2];
            src.buffer.getChannelData(0).set(input, 125);
            const curve = new Float32Array([-1, 0, 0.5]);
            const shaper = ctx.createWaveShaper();
            shaper.curve = curve;
            curve.fill(0);
            src.connect(shaper).connect(ctx.destination);
            src.start();
            const data = (await ctx.startRendering()).getChannelData(0);
            const expected = [0, -1, -1, -0.5, 0, 0.25, 0.5, 0.5, 0];
            const actual = data.slice(124, 133);
            if (!expected.every((sample, i) => Math.abs(actual[i] - sample) < 1e-6))
                return 'waveform: ' + actual;
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
