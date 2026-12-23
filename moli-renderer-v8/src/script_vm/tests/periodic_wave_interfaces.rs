use super::*;

fn global_object<'s>(scope: &mut v8::PinScope<'s, '_>, name: &str) -> v8::Local<'s, v8::Object> {
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, name).unwrap();
    v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap()
}

fn copied_coefficients<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Vec<f32> {
    let value = crate::util::get_private_value(scope, owner, slot).unwrap();
    let buffer = v8::Local::<v8::ArrayBuffer>::try_from(value).unwrap();
    buffer
        .get_backing_store()
        .as_chunks::<{ size_of::<f32>() }>()
        .0
        .iter()
        .map(|bytes| f32::from_ne_bytes(std::array::from_fn(|i| bytes[i].get())))
        .collect()
}

#[test]
fn registered_oscillator_factories_share_waves_and_sample_rate() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.audio = new OfflineAudioContext(1, 128, 48000);
        void (globalThis.view = new Proxy(audio, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm.eval(r###"(() => {
        const wave = view.createPeriodicWave(new Float32Array([0, 1]), new Float32Array([0, 0]));
        const oscillator = view.createOscillator();
        if (oscillator.context !== audio || oscillator.frequency.maxValue !== 24000) return 'sample rate';
        oscillator.setPeriodicWave(wave);
        const second = audio.createOscillator();
        second.setPeriodicWave(wave);
        if (oscillator.type !== 'custom' || second.type !== 'custom') return 'wave';
        oscillator.connect(audio.destination);
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn periodic_waves_and_oscillators_use_native_interfaces_and_webidl_controls() {
    let mut vm = new_storage_page_task_executor_test_vm("https://periodic-waves.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__periodicDone = value, error => globalThis.__periodicDone = String(error));", include_str!("periodic_wave_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__periodicDone").unwrap(), "true");
}

#[test]
fn offline_periodic_wave_renders_band_limited_pcm_with_native_coefficients() {
    let mut vm = new_storage_page_task_executor_test_vm("https://periodic-wave-render.test/");
    vm.eval(&format!("({}).then(value => globalThis.__periodicRenderDone = value, error => globalThis.__periodicRenderDone = String(error));", include_str!("periodic_wave_processing.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__periodicRenderDone").unwrap(), "true");
}

#[test]
fn periodic_coefficients_snapshot_floats_clear_dc_and_retain_normalization() {
    let mut vm = new_storage_test_vm("https://periodic-coefficients.test/");
    vm.eval(
        r#"
const context = new OfflineAudioContext(1, 16, 48000);
const real = new Float64Array([100, 1.1, -2.2]);
const imag = new Float32Array([99, .5, -.75]);
globalThis.wave = context.createPeriodicWave(real, imag, {disableNormalization: true});
real.fill(10); imag.fill(20);
structuredClone(real.buffer, {transfer: [real.buffer]});
structuredClone(imag.buffer, {transfer: [imag.buffer]});
wave.real = [0, 50]; wave.imag = [0, 60];
wave.__moliPeriodicWaveReal = [0, 70]; wave.__moliPeriodicWaveImag = [0, 80];
wave.__moliPeriodicWaveNormalize = true;
globalThis.defaultWave = new PeriodicWave(context);
globalThis.realOnly = new PeriodicWave(context, {real: [5, 2]});
globalThis.imagOnly = new PeriodicWave(context, {imag: [5, 3]});
globalThis.oscillator = new OscillatorNode(context, {periodicWave: wave});
oscillator.__moliOscillatorPeriodicWave = null;
"#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let wave = global_object(scope, "wave");
        assert_eq!(
            copied_coefficients(scope, wave, "__moliPeriodicWaveReal"),
            vec![0.0, 1.1_f32, -2.2_f32]
        );
        assert_eq!(
            copied_coefficients(scope, wave, "__moliPeriodicWaveImag"),
            vec![0.0, 0.5, -0.75]
        );
        assert!(
            !crate::util::get_private_value(scope, wave, "__moliPeriodicWaveNormalize")
                .unwrap()
                .boolean_value(scope)
        );
        for (name, real, imag) in [
            ("defaultWave", vec![0.0, 0.0], vec![0.0, 1.0]),
            ("realOnly", vec![0.0, 2.0], vec![0.0, 0.0]),
            ("imagOnly", vec![0.0, 0.0], vec![0.0, 3.0]),
        ] {
            let owner = global_object(scope, name);
            assert_eq!(
                copied_coefficients(scope, owner, "__moliPeriodicWaveReal"),
                real
            );
            assert_eq!(
                copied_coefficients(scope, owner, "__moliPeriodicWaveImag"),
                imag
            );
            assert!(
                crate::util::get_private_value(scope, owner, "__moliPeriodicWaveNormalize")
                    .unwrap()
                    .boolean_value(scope)
            );
        }
        let oscillator = global_object(scope, "oscillator");
        assert!(
            crate::util::get_private_value(scope, oscillator, "__moliOscillatorPeriodicWave")
                .unwrap()
                .strict_equals(wave.into())
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn custom_periodic_wave_keeps_start_relative_phase_and_harmonic_signs() {
    let mut vm = new_storage_test_vm("https://periodic-phase-window.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 300, 8192);
            const real = new Float32Array([0, 0.25, 0]);
            const imag = new Float32Array([0, 0, -0.5]);
            const wave = ctx.createPeriodicWave(real, imag, {disableNormalization: true});
            real.fill(0);
            imag.fill(0);
            const src = ctx.createOscillator();
            src.frequency.value = 128;
            src.setPeriodicWave(wave);
            src.connect(ctx.destination);
            src.start(5 / ctx.sampleRate);
            src.stop(290 / ctx.sampleRate);
            const data = (await ctx.startRendering()).getChannelData(0);
            for (let i = 0; i < data.length; i++) {
                const phase = (i - 5) * 2 * Math.PI / 64;
                const expected = i < 5 || i >= 290 ? 0 : 0.25 * Math.cos(phase) - 0.5 * Math.sin(2 * phase);
                if (Math.abs(data[i] - expected) > 1e-5) return [i, data[i], expected];
            }
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    ).unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
