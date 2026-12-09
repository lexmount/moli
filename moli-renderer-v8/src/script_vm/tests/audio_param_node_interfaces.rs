use super::*;

#[test]
fn registered_spatial_audio_writes_are_atomic_on_the_target() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const panner = ctx.createPanner();
        const listener = ctx.listener;
        globalThis.spatial = new Proxy(panner, {});
        globalThis.ears = new Proxy(listener, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["spatial", "ears"]);
    let result = vm.eval(r###"(() => {
        for (const [view, original] of [[spatial, panner], [ears, listener]]) {
            if (view.positionX !== original.positionX) return 'parameter';
            view.setPosition(1, 2, 3);
            try { view.setPosition(8, 9, NaN); return 'invalid'; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
            if ([original.positionX.value, original.positionY.value, original.positionZ.value].join() !== '1,2,3')
                return 'position';
        }
        spatial.distanceModel = 'linear';
        spatial.setOrientation(0, 1, 0);
        ears.setOrientation(1, 0, 0, 0, 1, 0);
        if (panner.distanceModel !== 'linear' || panner.orientationY.value !== 1 ||
            listener.forwardX.value !== 1) return 'orientation';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn spatial_position_setters_do_not_partly_apply_a_rejected_tuple() {
    let mut vm = new_storage_html_test_vm("https://atomic-spatial-audio.test/");
    let result = vm.eval(r##"
        (() => {
            const ctx=new OfflineAudioContext(1,128,48000);
            for (const node of [ctx.createPanner(),ctx.listener]) {
                const xyz=()=>[node.positionX.value,node.positionY.value,node.positionZ.value].join();
                node.positionY.setValueCurveAtTime([1,2],0,1);
                let error='';
                try {node.setPosition(3,4,5);} catch(e) {error=e.name;}
                if(error!=='NotSupportedError' || xyz()!=='0,0,0') return error+' '+xyz();
                node.positionY.cancelScheduledValues(0);
                // A later position must be accepted after the curve is removed.
                node.setPosition(3,4,5);
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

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
fn registered_parameter_factories_keep_the_graph_across_delay_conversion() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.audio = new OfflineAudioContext(2, 256, 44100);
        void (globalThis.view = new Proxy(audio, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm.eval(r###"(() => {
        let panner;
        const delay = view.createDelay({valueOf() { panner = view.createStereoPanner(); return 2; }});
        if (delay.context !== audio || panner.context !== audio) return 'graph';
        if (delay.delayTime !== delay.delayTime || panner.pan !== panner.pan) return 'parameters';
        delay.delayTime.value = 1.5;
        panner.pan.value = -0.25;
        if (delay.delayTime.value !== 1.5 || panner.pan.value !== -0.25) return 'values';
        delay.connect(panner);
        panner.connect(audio.destination);
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn registered_single_parameter_nodes_return_the_original_audio_param() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const gainNode = ctx.createGain();
        const delayNode = ctx.createDelay();
        const pannerNode = ctx.createStereoPanner();
        globalThis.gainView = new Proxy(gainNode, {});
        globalThis.delayView = new Proxy(delayNode, {});
        globalThis.panView = new Proxy(pannerNode, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["gainView", "delayView", "panView"]);
    let result = vm.eval(r###"(() => {
        for (const [view, node, key] of [
            [gainView, gainNode, 'gain'], [delayView, delayNode, 'delayTime'], [panView, pannerNode, 'pan']
        ]) {
            if (!(view[key] instanceof AudioParam) || view[key] !== node[key]) return key;
            view[key].value = 0.25;
            if (node[key].value !== 0.25) return 'write';
        }
        try {
            Object.getOwnPropertyDescriptor(DelayNode.prototype, 'delayTime').get.call(panView);
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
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
fn registered_convolver_preserves_the_previous_impulse_on_rejection() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const convolver = ctx.createConvolver();
        globalThis.convolverView = new Proxy(convolver, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["convolverView"]);
    let result = vm
        .eval(
            r###"(() => {
        const impulse = ctx.createBuffer(2, 64, 48000);
        convolverView.buffer = impulse;
        if (convolver.buffer !== impulse || convolverView.buffer !== impulse) return 'identity';
        convolver.normalize = false;
        if (convolverView.normalize !== false) return 'read';
        convolverView.normalize = true;
        if (!convolver.normalize) return 'write';
        try { convolverView.buffer = ctx.createBuffer(3, 32, 48000); return 'channels'; }
        catch (e) { if (e.name !== 'NotSupportedError') throw e; }
        if (convolver.buffer !== impulse) return 'lost response';
        convolverView.buffer = null;
        if (convolver.buffer !== null) return 'clear';
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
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
