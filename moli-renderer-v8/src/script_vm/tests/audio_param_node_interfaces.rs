use super::*;

#[test]
fn audio_param_nodes_use_native_interfaces_options_and_receiver_checks() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-param-nodes.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__paramNodesDone = value, error => globalThis.__paramNodesDone = String(error));", include_str!("audio_param_node_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__paramNodesDone").unwrap(), "true");
}

#[test]
fn stereo_gain_holds_a_partial_ramp_until_the_next_scheduled_value() {
    let mut vm = new_storage_page_task_executor_test_vm("https://stereo-gain-hold.test/");
    vm.eval(
        r##"
        globalThis.result = "pending";
        (async () => {
            const ctx = new OfflineAudioContext(2, 384, 8000);
            const b = ctx.createBuffer(2, 384, ctx.sampleRate);
            b.getChannelData(0).fill(0.5);
            b.getChannelData(1).fill(-0.25);
            const source = ctx.createBufferSource();
            source.buffer = b;
            const gain = ctx.createGain();
            gain.gain.setValueAtTime(1, 0);
            gain.gain.linearRampToValueAtTime(0, 256 / ctx.sampleRate);
            gain.gain.cancelAndHoldAtTime(160 / ctx.sampleRate);
            gain.gain.setValueAtTime(-1, 270 / ctx.sampleRate);
            source.connect(gain).connect(ctx.destination);
            source.start();
            const out = await ctx.startRendering();
            for (const ch of [0, 1]) {
                const input = ch ? -0.25 : 0.5;
                const data = out.getChannelData(ch);
                for (let i = 0; i < data.length; i++) {
                    const level = i < 160 ? 1 - i / 256 : i < 270 ? 0.375 : -1;
                    if (!(Math.abs(data[i] - input * level) < 1e-5)) {
                        return [ch, i, data[i], input * level].join();
                    }
                }
            }
            return 'ok';
        })().then(value => result = value, error => result = String(error));
    "##,
    )
    .unwrap();
    assert_eq!(vm.eval_after_selected_page_tasks("result").unwrap(), "ok");
}

#[test]
fn audio_param_nodes_render_gain_and_pan_and_preserve_state_on_unsupported_processing() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-param-node-backend.test/");
    vm.eval(&format!("({}).then(value => globalThis.__paramNodesDone = value, error => globalThis.__paramNodesDone = String(error));", include_str!("audio_param_node_backend_guards.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__paramNodesDone").unwrap(), "true");
}
