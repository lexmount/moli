use super::*;

#[test]
fn audio_nodes_share_native_inheritance_channels_and_receiver_validation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-node-interfaces.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__audioNodeDone = value, error => globalThis.__audioNodeDone = String(error));", include_str!("audio_node_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__audioNodeDone").unwrap(), "true");
}

#[test]
fn borrowed_audio_node_options_apply_each_channel_member_once() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-options.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        for (const Ctor of [GainNode, PannerNode]) {
            const reads = [];
            const node = new Ctor(ctx, {
                get channelCount() { reads.push('count'); return 1; },
                get channelCountMode() { reads.push('mode'); return 'explicit'; },
                get channelInterpretation() { reads.push('interpretation'); return 'discrete'; }
            });
            if (reads.join() !== 'count,mode,interpretation') return Ctor.name + ' ' + reads;
            if (node.channelCount !== 1 || node.channelCountMode !== 'explicit' ||
                node.channelInterpretation !== 'discrete') return Ctor.name + ' state';
            try {
                new Ctor(ctx, {channelCount: 0});
                return Ctor.name + ' accepted zero';
            } catch (e) {
                if (e.name !== 'NotSupportedError') return Ctor.name + ' ' + e.name;
            }
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_audio_nodes_use_target_channels_and_graph_edges() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const from = ctx.createGain();
        const to = ctx.createGain();
        const fromProto = Object.getPrototypeOf(from);
        const sink = ctx.destination;
        const sinkProto = Object.getPrototypeOf(sink);
        if (Reflect.get(fromProto, 'context', from) !== ctx || Reflect.get(fromProto, 'numberOfInputs', from) !== 1 || Reflect.get(fromProto, 'numberOfOutputs', from) !== 1 ||
            Reflect.get(sinkProto, 'maxChannelCount', sink) !== ctx.destination.maxChannelCount) return 'metadata';
        Reflect.set(fromProto, 'channelCount', 1, from);
        Reflect.set(fromProto, 'channelCountMode', 'explicit', from);
        Reflect.set(fromProto, 'channelInterpretation', 'discrete', from);
        if (from.channelCount !== 1 || from.channelCountMode !== 'explicit' ||
            from.channelInterpretation !== 'discrete') return 'channels';
        if (fromProto.connect.call(from, to) !== to) return 'return';
        from.disconnect(to);
        try { fromProto.disconnect.call(from, to); return 'duplicate'; }
        catch (error) { if (error.name !== 'InvalidAccessError') throw error; }
        from.connect(to);
        fromProto.disconnect.call(from, to);
        try { fromProto.connect.call(from, to, 1); return 'port'; }
        catch (error) { if (error.name !== 'IndexSizeError') throw error; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn offline_destination_channels_come_from_native_context_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-node-channels.test/");
    assert_eq!(vm.eval(r#"(() => {
      const context = new OfflineAudioContext(3,128,48000), node = context.destination;
      context.channelCount = 9;
      Object.defineProperty(context,'destination',{value:{}});
      if (node.context !== context || node.channelCount !== 3 || node.maxChannelCount !== 3) throw Error('native context channels');
      let error;try {node.channelCount = 2;} catch(e){error=e;}
      if (error?.name !== 'NotSupportedError' || node.channelCount !== 3) throw Error('offline count cannot change');
      try {node.channelCountMode = 'max';} catch(e){error=e;}
      if (error?.name !== 'InvalidStateError' || node.channelCountMode !== 'explicit') throw Error('offline mode cannot change');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn offline_gain_fan_out_reconnects_without_duplicate_edges() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-gain-reconnect.test/");
    vm.eval(
        r##"
        globalThis.result = "pending";
        (async () => {
            const ctx = new OfflineAudioContext(1, 256, 8000);
            const source = ctx.createBufferSource();
            source.buffer = ctx.createBuffer(1, 256, 8000);
            source.buffer.getChannelData(0).fill(0.5);
            const a = ctx.createGain(), b = ctx.createGain();
            a.gain.value=0.25;
            b.gain.value=-0.5;
            source.connect(a); source.connect(a); source.connect(b);
            a.connect(ctx.destination); b.connect(ctx.destination);
            source.disconnect(a); source.connect(a);
            source.start();
            const out=(await ctx.startRendering()).getChannelData(0);
            return out.every(x=>x===-0.125) ? 'ok' : out[0];
        })().then(value => result = value, error => result = String(error));
    "##,
    )
    .unwrap();
    assert_eq!(vm.eval_after_selected_page_tasks("result").unwrap(), "ok");
}

#[test]
fn offline_mono_destination_sums_individual_stereo_downmixes() {
    let mut vm = new_storage_test_vm("https://webaudio.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const ctx = new OfflineAudioContext(1, 257, 8192);
            for (const [left, right] of [[1, -0.5], [0, 0.25]]) {
              const source = ctx.createBufferSource();
              source.buffer = ctx.createBuffer(2, ctx.length, ctx.sampleRate);
              source.buffer.getChannelData(0).fill(left);
              source.buffer.getChannelData(1).fill(right);
              source.connect(ctx.destination);
              source.start();
            }
            const result = await ctx.startRendering();
            const samples = result.getChannelData(0);
            return [samples[0], samples[128], samples[256]].join('|');
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "0.375|0.375|0.375");
}
