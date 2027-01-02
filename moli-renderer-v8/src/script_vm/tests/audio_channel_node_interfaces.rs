use super::*;

#[test]
fn audio_graph_derived_arguments_preserve_ports_and_late_conversion_errors() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-port-conversion.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, message) => { if (!ok) throw Error(message); };
      for (const realm of [window, document.querySelector('iframe').contentWindow]) {
        const context = new realm.OfflineAudioContext(2, 16, 48000);
        const source = context.createChannelSplitter(2);
        const target = context.createChannelMerger(2);
        source.connect(target, 0, 0);
        source.connect(target, 1, 1);
        const sentinel = {}, order = [];
        let error;
        try {
          source.disconnect(target,
            {valueOf() { order.push('output'); return 99; }},
            {valueOf() { order.push('input'); throw sentinel; }});
        } catch (caught) { error = caught; }
        assert(error === sentinel && order.join() === 'output,input', 'late conversion precedes port checks');
        source.disconnect(target, undefined, undefined);
        try { source.disconnect(target, 0, 0); } catch (caught) { error = caught; }
        assert(error instanceof realm.DOMException && error.name === 'InvalidAccessError', 'explicit undefined selects port zero');
        source.disconnect(target, 1, 1);
        error = undefined;
        try { source.disconnect(target); } catch (caught) { error = caught; }
        assert(error instanceof realm.DOMException && error.name === 'InvalidAccessError', 'conversion failure preserved the other route');
        source.connect(target, 0, 1);
        source.connect(target, 1, 0);
        source.disconnect(target);
        for (const [output, input] of [[0, 1], [1, 0]]) {
          error = undefined;
          try { source.disconnect(target, output, input); } catch (caught) { error = caught; }
          assert(error instanceof realm.DOMException && error.name === 'InvalidAccessError', 'omitted ports remove all routes');
        }
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn borrowed_channel_factories_share_ports_with_the_context_graph() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
        const audio = new OfflineAudioContext(2, 128, 44100);
        const proto = Object.getPrototypeOf(audio);
        const split = proto.createChannelSplitter.call(audio, 3);
        const merge = proto.createChannelMerger.call(audio, 3);
        if (split.context !== audio || merge.context !== audio) return 'graph';
        if (split.numberOfOutputs !== 3 || merge.numberOfInputs !== 3) return 'ports';
        audio.createGain().connect(split);
        split.connect(merge, 2, 1);
        merge.connect(audio.destination);
        try { split.connect(merge, 3, 0); return 'invalid output'; }
        catch (e) { if (e.name !== 'IndexSizeError') throw e; }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn audio_channel_nodes_use_native_interfaces_and_port_constraints() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-channel-nodes.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__channelNodesDone = value, error => globalThis.__channelNodesDone = String(error));", include_str!("audio_channel_node_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__channelNodesDone").unwrap(), "true");
}

#[test]
fn audio_channel_nodes_preserve_port_connections_and_reject_unsupported_processing() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-channel-node-backend.test/");
    vm.eval(&format!("({}).then(value => globalThis.__channelNodesDone = value, error => globalThis.__channelNodesDone = String(error));", include_str!("audio_channel_node_backend_guards.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__channelNodesDone").unwrap(), "true");
}

#[test]
fn stereo_panner_folds_two_distinct_input_channels_at_automated_endpoints() {
    let mut vm = new_storage_test_vm("https://stereo-pan-folding.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(2, 280, 8192);
            const src = ctx.createBufferSource();
            src.buffer = ctx.createBuffer(2, ctx.length, ctx.sampleRate);
            src.buffer.getChannelData(0).fill(0.25);
            src.buffer.getChannelData(1).fill(-0.5);
            const panner = ctx.createStereoPanner();
            panner.pan.setValueAtTime(-1, 0);
            panner.pan.setValueAtTime(0, 97 / ctx.sampleRate);
            panner.pan.setValueAtTime(1, 226 / ctx.sampleRate);
            src.connect(panner).connect(ctx.destination);
            src.start();
            const result = await ctx.startRendering();
            const left = result.getChannelData(0), right = result.getChannelData(1);
            for (let i = 0; i < ctx.length; i++) {
                const [l, r] = i < 97 ? [-0.25, 0] : i < 226 ? [0.25, -0.5] : [0, -0.25];
                if (Math.abs(l - left[i]) > 1e-6 || Math.abs(r - right[i]) > 1e-6)
                    return [i, left[i], right[i]];
            }
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}

#[test]
fn mono_pan_automation_keeps_equal_power_across_a_quantum() {
    let mut vm = new_storage_test_vm("https://webaudio.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(2, 259, 8192);
            const src = ctx.createBufferSource();
            src.buffer = ctx.createBuffer(1, ctx.length, ctx.sampleRate);
            src.buffer.getChannelData(0).fill(1);
            const pan = ctx.createStereoPanner();
            pan.pan.setValueAtTime(-1, 0);
            pan.pan.setValueAtTime(0, 127 / ctx.sampleRate);
            pan.pan.setValueAtTime(1, 129 / ctx.sampleRate);
            src.connect(pan).connect(ctx.destination);
            src.start();
            const result = await ctx.startRendering();
            const left = result.getChannelData(0), right = result.getChannelData(1);
            for (let i = 0; i < ctx.length; ++i) {
              const l = i < 127 ? 1 : i < 129 ? Math.SQRT1_2 : 0;
              const r = i < 127 ? 0 : i < 129 ? Math.SQRT1_2 : 1;
              if (Math.abs(left[i] - l) > 1e-6 || Math.abs(right[i] - r) > 1e-6)
                return [i, left[i], right[i]].join('|');
            }
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
