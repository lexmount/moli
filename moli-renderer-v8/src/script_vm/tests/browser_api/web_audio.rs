use super::*;

#[test]
fn audio_param_cancellation_preserves_unscheduled_and_curve_state() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const ctx = new OfflineAudioContext(1, 128, 48000);
            const p = ctx.createGain().gain;
            for (const name of ["cancelScheduledValues", "cancelAndHoldAtTime"]) {
                if (p[name](1) !== p || p.value !== 1) return name;
                try { p[name](-1); return 'negative time'; }
                catch (err) { if (!(err instanceof RangeError)) throw err; }
            }
            const curve = new Float32Array([0, 0.5, 1]);
            p.setValueCurveAtTime(curve, 2, 4).cancelAndHoldAtTime(4);
            try { p.setValueAtTime(0, 3); return 'surviving prefix'; }
            catch (err) { if (err.name !== 'NotSupportedError') throw err; }
            p.setValueAtTime(0, 5);
            p.cancelScheduledValues(0).cancelAndHoldAtTime(0);
            return p.setValueCurveAtTime(curve, 2, 4) === p;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn borrowed_context_listeners_and_panners_share_only_the_owner_graph() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const audio = new OfflineAudioContext(2, 128, 48000);
        const other = new OfflineAudioContext(2, 128, 48000);
        const audioProto = Object.getPrototypeOf(audio);
        const otherProto = Object.getPrototypeOf(other);
        const listener = Reflect.get(audioProto, 'listener', audio);
        if (listener !== audio.listener || other.listener !== Reflect.get(otherProto, 'listener', other) || listener === other.listener) return 'owner';
        const panner = audioProto.createPanner.call(audio);
        if (panner.context !== audio) return 'panner';
        listener.setPosition(2, 3, 4);
        panner.setPosition(9, 8, 7);
        if (audio.listener.positionX.value !== 2 || other.listener.positionX.value !== 0) return 'listener';
        if (panner.positionX.value !== 9) return 'source';
        panner.connect(audio.destination);
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_listener_parameters_are_owned_by_the_context_and_follow_legacy_setters() {
    let mut vm = new_storage_html_test_vm("https://audio-listener.test/");
    let result = vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw new Error(message); };
  document.body.innerHTML = '<iframe></iframe>';
  const other = document.querySelector('iframe').contentWindow;
  const names = ['positionX','positionY','positionZ','forwardX','forwardY','forwardZ','upX','upY','upZ'];
  const defaults = [0,0,0,0,0,-1,0,1,0];
  const borrowed = Object.getOwnPropertyDescriptor(other.BaseAudioContext.prototype, 'listener').get;
  const contexts = [new AudioContext(), new OfflineAudioContext(1,64,44100), new other.AudioContext()];
  for (const context of contexts) {
    const realm = context instanceof AudioContext || context instanceof OfflineAudioContext ? window : other;
    const listener = borrowed.call(context);
    assert(listener === context.listener, 'stable listener identity');
    assert(Object.getPrototypeOf(listener) === realm.AudioListener.prototype, 'listener creation realm');
    assert(!Object.hasOwn(context, 'listener'), 'shared BaseAudioContext getter');
    assert(Reflect.set(context, 'listener', {}) === false, 'readonly context listener');
    for (let i=0;i<names.length;++i) {
      const name=names[i], param=listener[name];
      assert(Object.getPrototypeOf(param) === realm.AudioParam.prototype, 'parameter realm '+name);
      assert(param === listener[name] && param.value === defaults[i] && param.defaultValue === defaults[i], 'parameter default '+name);
      assert(param.minValue === -3.4028234663852886e38 && param.maxValue === 3.4028234663852886e38, 'float bounds '+name);
      assert(!Object.hasOwn(listener,name) && Reflect.set(listener,name,{}) === false, 'readonly parameter '+name);
    }
    assert(listener.setPosition.length === 3 && listener.setOrientation.length === 6, 'method arity');
    assert(listener.setPosition(0.1,640,-600) === undefined, 'position return value');
    assert(listener.positionX.value === Math.fround(0.1) && listener.positionY.value === 640 && listener.positionZ.value === -600, 'position values');
    assert(listener.setOrientation(0,0,1,0,-1,0) === undefined, 'orientation return value');
    assert(listener.forwardZ.value === 1 && listener.upY.value === -1, 'orientation values');
    listener.positionX.setValueAtTime(17,0);
    assert(listener.positionX.value === 17 && listener.positionX.defaultValue === 0, 'shared AudioParam state');
    const nativeParam=listener.positionX, fake={value:55};
    Object.defineProperty(listener,'positionX',{value:fake});
    listener.setPosition(2,3,4);
    assert(nativeParam.value === 2 && fake.value === 55, 'setter uses native parameter');
  }
  assert(contexts[0].listener !== contexts[1].listener, 'per-context listener');
  assert(new AudioContext().listener.positionX.value === 0, 'independent parameter state');
  let illegal;
  try { new AudioListener(); } catch(e) { illegal=e; }
  assert(illegal instanceof TypeError, 'illegal public constructor');
  return 'ok';
})()
"#).expect("AudioListener defaults, ownership and setters should evaluate");
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_listener_validates_receivers_and_all_arguments_before_mutation() {
    let mut vm = new_storage_html_test_vm("https://audio-listener-arguments.test/");
    let result = vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw new Error(message); };
  document.body.innerHTML = '<iframe></iframe>';
  const other = document.querySelector('iframe').contentWindow;
  const listener = new AudioContext().listener;
  const names=['positionX','positionY','positionZ','forwardX','forwardY','forwardZ','upX','upY','upZ'];
  const values=() => JSON.stringify(names.map(name=>listener[name].value));
  for (const [name,args] of [['setPosition',[1,2,3]],['setOrientation',[1,2,3,4,5,6]]]) {
    for (const bad of [undefined,NaN,Infinity,-Infinity,1e100,Symbol(),1n]) {
      const input=args.slice();input[input.length-1]=bad;
      const before=values();let caught;
      try { listener[name](...input); } catch(e) { caught=e; }
      assert(caught instanceof TypeError && values() === before, 'atomic argument conversion '+name);
    }
    let caught;const marker={};const input=args.slice();
    input[input.length-1]={valueOf(){throw marker;}};
    try { listener[name](...input); } catch(e) { caught=e; }
    assert(caught === marker, 'original conversion exception');
    caught=undefined;
    try { listener[name](...args.slice(1)); } catch(e) { caught=e; }
    assert(caught instanceof TypeError, 'required arguments');
  }
  let conversions=0,traps=0;
  const poison={valueOf(){++conversions;return 0;}};
  const proxy=new Proxy(listener,{get(){++traps;throw 0;},getPrototypeOf(){++traps;throw 0;}});
  for (const realm of [window,other]) {
    const operations=[
      [Object.getOwnPropertyDescriptor(realm.BaseAudioContext.prototype,'listener').get,[],[{},Object.create(new AudioContext())]],
      ...names.map(name=>[Object.getOwnPropertyDescriptor(realm.AudioListener.prototype,name).get,[],[{},Object.create(listener),proxy]]),
      [realm.AudioListener.prototype.setPosition,[poison,poison,poison],[{},Object.create(listener),proxy]],
      [realm.AudioListener.prototype.setOrientation,[poison,poison,poison,poison,poison,poison],[{},Object.create(listener),proxy]]
    ];
    for (const [operation,args,receivers] of operations) {
      for (const receiver of receivers) {
        let caught;try { operation.apply(receiver,args); } catch(e) { caught=e; }
        assert(caught && Object.getPrototypeOf(caught) === realm.TypeError.prototype,'callee-realm receiver error');
      }
    }
  }
  assert(conversions === 0 && traps === 0, 'receiver validation must precede author code');
  return 'ok';
})()
"#).expect("AudioListener should reject invalid arguments and forged receivers");
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_filter_factories_preserve_the_context_nyquist_limit() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const audio = new OfflineAudioContext(1, 128, 48000);
        const proto = Object.getPrototypeOf(audio);
        const biquad = proto.createBiquadFilter.call(audio);
        const iir = proto.createIIRFilter.call(audio, [1], [1]);
        if (biquad.context !== audio || iir.context !== audio) return 'owner';
        for (const node of [biquad, iir]) {
            const magnitude = new Float32Array(2);
            node.getFrequencyResponse(new Float32Array([23000, 25000]), magnitude, new Float32Array(2));
            if (!Number.isFinite(magnitude[0]) || !Number.isNaN(magnitude[1])) return 'rate';
        }
        biquad.connect(iir);
        iir.connect(audio.destination);
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_audio_filters_use_target_coefficients_and_context() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const biquad = ctx.createBiquadFilter();
        const iir = ctx.createIIRFilter([0.5, 0.25], [1, -0.25]);
        const proto = Object.getPrototypeOf(biquad);
        Reflect.set(proto, 'type', 'highpass', biquad);
        if (biquad.type !== 'highpass' || Reflect.get(proto, 'frequency', biquad) !== biquad.frequency) return 'biquad';
        function response(node, method) {
            const mag = new Float32Array(3);
            const phase = new Float32Array(3);
            method.call(node, new Float32Array([50, 5000, 25000]), mag, phase);
            if (!Number.isFinite(mag[0]) || !Number.isNaN(mag[2])) throw Error('sample range');
            return [mag, phase].join();
        }
        for (const node of [biquad, iir]) {
            const method = node.getFrequencyResponse;
            const expected = response(node, method);
            Object.setPrototypeOf(node, null);
            if (response(node, method) !== expected) return 'coefficients';
        }
        try {
            BiquadFilterNode.prototype.getFrequencyResponse.call(iir, null, null, null);
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_factories_are_shared_by_realtime_and_offline_contexts() {
    let mut vm = new_storage_test_vm("https://audio-factories.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const realtime = new AudioContext();
  const offline = new OfflineAudioContext(1, 64, 44100);
  return JSON.stringify(["createOscillator", "createAnalyser", "createDynamicsCompressor", "createBiquadFilter"].map(name => {
    const method = BaseAudioContext.prototype[name];
    const liveNode = realtime[name]();
    const offlineNode = offline[name]();
    return [
      method === realtime[name] && method === offline[name],
      Object.hasOwn(BaseAudioContext.prototype, name),
      Object.hasOwn(AudioContext.prototype, name),
      Object.hasOwn(OfflineAudioContext.prototype, name),
      method.length,
      liveNode.constructor.name,
      offlineNode.constructor.name,
      liveNode !== realtime[name]()
    ];
  }));
})()
"#,
        )
        .expect("both audio context kinds should expose shared factories");
    assert_eq!(
        result,
        r#"[[true,true,false,false,0,"OscillatorNode","OscillatorNode",true],[true,true,false,false,0,"AnalyserNode","AnalyserNode",true],[true,true,false,false,0,"DynamicsCompressorNode","DynamicsCompressorNode",true],[true,true,false,false,0,"BiquadFilterNode","BiquadFilterNode",true]]"#
    );
}

#[tokio::test]
async fn web_audio_realtime_render_starts_at_the_first_unrendered_frame() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://audio-first-frame.test/",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.audio = new AudioContext({ sampleRate: 768000, renderSizeHint: 1 });
        const source = audio.createConstantSource();
        source.connect(audio.destination);
        source.start();
        "#,
        None,
    )
    .unwrap();
    run_next_page_media_element_event_for_test(&mut vm, &loader, "start").await;
    // The render task is queued but has not produced a single frame yet.
    assert_eq!(vm.eval("audio.currentTime").unwrap(), "0");
}

#[tokio::test]
async fn web_audio_realtime_context_orders_transitions_and_freezes_its_clock() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://realtime-audio-context.test/",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.audio = new AudioContext({ renderSizeHint: 127 });
        globalThis.log = [audio.state, audio.currentTime];
        audio.onstatechange = () => log.push('event ' + audio.state);
        audio.resume().then(() => log.push('resume ' + audio.state));
        audio.suspend().then(() => log.push('suspend ' + audio.state));
        audio.suspend().then(() => log.push('repeat ' + audio.state));
    "#,
        None,
    )
    .unwrap();
    run_next_page_media_element_event_for_test(&mut vm, &loader, "start").await;
    // Delay the statechange event for several quanta. A suspend is already
    // queued, so the initial running state cannot advance the audio clock.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(vm.eval("audio.currentTime").unwrap(), "0");
    for phase in [
        "running event",
        "resume",
        "suspend",
        "suspended event",
        "repeat",
    ] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"["suspended",0,"event running","resume running","suspend suspended","event suspended","repeat suspended"]"#,
    );
    vm.exec("globalThis.pausedTime = audio.currentTime;", None)
        .unwrap();
    assert_eq!(vm.eval("pausedTime").unwrap(), "0");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(vm.eval("audio.currentTime === pausedTime").unwrap(), "true");
    vm.exec("audio.resume();", None).unwrap();
    run_next_page_media_element_event_for_test(&mut vm, &loader, "resume clock").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "resumed event").await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(
        vm.eval(
            r#"
        globalThis.runningTime = audio.currentTime;
        const quanta = runningTime * audio.sampleRate / audio.renderQuantumSize;
        runningTime > pausedTime && Math.abs(quanta - Math.round(quanta)) < 1e-8;
    "#
        )
        .unwrap(),
        "true"
    );
    vm.exec(
        r#"
        globalThis.result = [];
        audio.close().then(() => result.push(audio.state));
        audio.resume().catch(error => result.push(error.name));
    "#,
        None,
    )
    .unwrap();
    run_next_page_media_element_event_for_test(&mut vm, &loader, "close clock").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "closed event").await;
    vm.exec("globalThis.closedTime = audio.currentTime;", None)
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(
        vm.eval(
            "JSON.stringify([result, closedTime >= runningTime, audio.currentTime === closedTime])"
        )
        .unwrap(),
        r#"[["InvalidStateError","closed"],true,true]"#,
    );
}

#[test]
fn borrowed_level_processing_factories_keep_connections_in_one_graph() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
        const audio = new OfflineAudioContext(1, 128, 44100);
        const proto = Object.getPrototypeOf(audio);
        const gain = proto.createGain.call(audio);
        const compressor = proto.createDynamicsCompressor.call(audio);
        const analyser = proto.createAnalyser.call(audio);
        if ([gain, compressor, analyser].some(node => node.context !== audio)) return 'owner';
        audio.createConstantSource().connect(gain);
        gain.connect(compressor);
        compressor.connect(analyser);
        analyser.connect(audio.destination);
        const foreign = new OfflineAudioContext(1, 128, 44100);
        try { analyser.connect(foreign.destination); return 'foreign'; }
        catch (e) { if (e.name !== 'InvalidAccessError') throw e; }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_realtime_latency_hint_converts_before_render_size() {
    let mut vm = new_storage_test_vm("https://audio-latency.test/");
    let result = vm.eval(r#"
        (() => {
            const order = [];
            new AudioContext({
                get latencyHint() {
                    order.push('latency');
                    return {[Symbol.toPrimitive](kind) { order.push(kind); return 'balanced'; }};
                },
                get renderSizeHint() { order.push('size'); return 256; },
                get sampleRate() { order.push('rate'); return 48000; },
            });
            if (order.join() !== 'latency,string,size,rate') return 'conversion order';
            for (const latencyHint of [undefined, 'interactive', 'playback', 0, 0.01]) {
                const context = new AudioContext({latencyHint});
                if (context.baseLatency !== 128 / context.sampleRate) return 'output latency';
            }
            for (const latencyHint of ['other', '0.01', NaN, Infinity, new Number(1)]) {
                try {
                    new AudioContext({latencyHint, get renderSizeHint() { throw Error('late read'); }});
                    return 'accepted ' + latencyHint;
                } catch (error) {
                    if (!(error instanceof TypeError)) throw error;
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_realtime_render_size_uses_the_context_rate_and_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://audio-render-size.test/");
    let result = vm.eval(r#"
        (() => {
            const order = [];
            const audio = new AudioContext({
                get renderSizeHint() { order.push('hint'); return 18000.9; },
                get sampleRate() { order.push('rate'); return 3000; },
            });
            if (order.join() !== 'hint,rate' || audio.renderQuantumSize !== 18000) return 'conversion';
            Object.defineProperties(audio, {
                renderQuantumSize: { value: 1 },
                sampleRate: { value: 1 },
            });
            if (audio.baseLatency !== 6) return 'native quantum duration';
            for (const hint of [undefined, 'default', 'hardware', {toString: () => 'default'}]) {
                const context = new AudioContext({renderSizeHint: hint});
                if (context.renderQuantumSize !== 128) return 'default quantum';
            }
            for (const [hint, name] of [
                [0, 'NotSupportedError'], [18001, 'NotSupportedError'], [-1, 'NotSupportedError'],
                ['128', 'TypeError'], [new Number(128), 'TypeError'],
            ]) {
                try {
                    new AudioContext({sampleRate: 3000, renderSizeHint: hint});
                    return 'accepted ' + hint;
                } catch (error) {
                    if (error.name !== name) throw error;
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_analyser_constructor_validates_the_complete_options() {
    let mut vm = new_storage_html_test_vm("https://audio-analyser-constructor.test/");
    let result = vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const thrown = fn => { try { fn(); } catch (error) { return error; } };
  const context = new OfflineAudioContext(1, 64, 44100);
  const realm = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const Constructor = realm.AnalyserNode;
  class Analyser extends Constructor {}
  assert(Constructor.length === 1, 'constructor arity');

  const smoothing = 0.123456789012345;
  for (const [minDecibels, maxDecibels] of [[-10, 20], [-200, -150]]) {
    const node = new Analyser(context, {
      channelCount: 1, channelCountMode: 'explicit', channelInterpretation: 'discrete',
      fftSize: 64.75, minDecibels, maxDecibels, smoothingTimeConstant: smoothing,
    });
    assert(node instanceof Analyser && node.context === context, 'constructor realm and prototype');
    assert(node.channelCount === 1 && node.channelCountMode === 'explicit' &&
      node.channelInterpretation === 'discrete', 'inherited channel options');
    assert(node.minDecibels === minDecibels && node.maxDecibels === maxDecibels,
      'decibel pair is valid relative to its final values');
    assert(node.fftSize === 64 && node.frequencyBinCount === 32 &&
      node.smoothingTimeConstant === smoothing, 'unsigned long and double options');
  }

  const order = [];
  const options = new Proxy({}, {get(target, key) { order.push(key); return key === 'fftSize' ? 33 : undefined; }});
  assert(thrown(() => new Constructor(context, options))?.name === 'IndexSizeError', 'invalid FFT size');
  assert(order.join(',') === 'channelCount,channelCountMode,channelInterpretation,fftSize,maxDecibels,minDecibels,smoothingTimeConstant',
    'complete dictionary conversion before validation');
  const sentinel = {};
  assert(thrown(() => new Constructor(context, {fftSize: 33, get smoothingTimeConstant() { throw sentinel; }})) === sentinel,
    'later conversion error propagates');
  assert(thrown(() => new Constructor(context, {minDecibels: -30}))?.name === 'IndexSizeError', 'equal decibel bounds');

  const defaults = new Constructor(context, null);
  const factory = context.createAnalyser();
  const doubleOptions = ['minDecibels', 'maxDecibels', 'smoothingTimeConstant'];
  for (const key of ['fftSize', 'frequencyBinCount', ...doubleOptions]) {
    assert(defaults[key] === factory[key], 'factory and constructor defaults for ' + key);
  }
  for (const key of doubleOptions) {
    for (const value of [NaN, Infinity, -Infinity]) {
      assert(thrown(() => new Constructor(context, {[key]: value})) instanceof realm.TypeError,
        'nonfinite double option ' + key);
      assert(thrown(() => { defaults[key] = value; }) instanceof realm.TypeError && defaults[key] === factory[key],
        'nonfinite double setter preserves the value for ' + key);
    }
  }
  return 'ok';
})()
"#).expect("AnalyserNode should initialize through its public constructor");
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_analyser_data_methods_are_shared_on_the_prototype() {
    let mut vm = new_storage_test_vm("https://audio-analyser-methods.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const context = new OfflineAudioContext(1, 64, 44100);
  const a = context.createAnalyser();
  const b = context.createAnalyser();
  return JSON.stringify([
    "getFloatFrequencyData", "getFloatTimeDomainData",
    "getByteFrequencyData", "getByteTimeDomainData"
  ].map(name => {
    const descriptor = Object.getOwnPropertyDescriptor(AnalyserNode.prototype, name);
    return [
      typeof AnalyserNode.prototype[name],
      a[name] === b[name] && a[name] === AnalyserNode.prototype[name],
      Object.hasOwn(a, name),
      descriptor && descriptor.enumerable,
      descriptor && descriptor.writable && descriptor.configurable,
      descriptor && descriptor.value.length,
      descriptor && descriptor.value.name === name
    ];
  }));
})()
"#,
        )
        .expect("analyser method descriptors should evaluate");
    assert_eq!(
        result,
        r#"[["function",true,false,true,true,1,true],["function",true,false,true,true,1,true],["function",true,false,true,true,1,true],["function",true,false,true,true,1,true]]"#
    );
}

#[test]
fn borrowed_convolver_and_shaper_factories_preserve_the_graph() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const audio = new OfflineAudioContext(1, 64, 44100);
        const proto = Object.getPrototypeOf(audio);
        const convolver = proto.createConvolver.call(audio);
        const shaper = proto.createWaveShaper.call(audio);
        if (convolver.context !== audio || shaper.context !== audio) return 'graph';
        const impulse = audio.createBuffer(1, 16, 44100);
        convolver.buffer = impulse;
        shaper.curve = new Float32Array([-1, 0, 1]);
        if (convolver.buffer !== impulse || shaper.curve[2] !== 1) return 'data';
        if (proto.createConvolver.call(audio).buffer !== null || proto.createWaveShaper.call(audio).curve !== null) return 'fresh';
        convolver.connect(shaper);
        shaper.connect(audio.destination);
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_wave_shaper_shares_curve_state_but_not_array_copies() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const shaper = ctx.createWaveShaper();
        const proto = Object.getPrototypeOf(shaper);
        const input = new Float32Array([-1, 0, 1]);
        try { Reflect.set(proto, 'curve', new Float32Array(1), shaper); return 'short'; }
        catch (e) { if (e.name !== 'InvalidStateError') throw e; }
        Reflect.set(proto, 'curve', input, shaper);
        input[0] = 0;
        const copy = Reflect.get(proto, 'curve', shaper);
        copy[1] = 1;
        if (shaper.curve.join() !== '-1,0,1') return 'copy';
        shaper.oversample = '2x';
        if (Reflect.get(proto, 'oversample', shaper) !== '2x') return 'read';
        Reflect.set(proto, 'oversample', '4x', shaper);
        if (shaper.oversample !== '4x') return 'write';
        try { Reflect.set(proto, 'curve', new Float32Array(2), shaper); return 'second curve'; }
        catch (e) { if (e.name !== 'InvalidStateError') throw e; }
        Reflect.set(proto, 'curve', null, shaper);
        if (shaper.curve !== null) return 'clear';
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_factories_reject_forged_contexts_and_keep_nodes_independent() {
    let mut vm = new_storage_test_vm("https://audio-factory-receivers.test/");
    let result = vm.eval(r#"
(() => {
  const errors = [];
  for (const context of [new AudioContext(), new OfflineAudioContext(1, 64, 44100)]) {
    for (const name of ['createOscillator', 'createAnalyser', 'createDynamicsCompressor', 'createBiquadFilter']) {
      for (const receiver of [{}, BaseAudioContext.prototype, Object.create(context), new Proxy(context, {})]) {
        try { context[name].call(receiver); errors.push(name + ': accepted forged context'); }
        catch (error) { if (error.name !== 'TypeError') errors.push(name + ': ' + error.name); }
      }
    }
    const a = context.createOscillator(), b = context.createOscillator();
    a.type = 'triangle';
    if (a.frequency.setValueAtTime(880, 0) !== a.frequency) errors.push('AudioParam return value');
    if (a.frequency.value !== 880 || b.frequency.value !== 440 || b.type !== 'sine') errors.push('shared oscillator state');
    const analyser = context.createAnalyser();
    if (a.connect(analyser) !== analyser || analyser.connect(context.destination) !== context.destination) errors.push('connect return value');
    if (a.start(0) !== undefined || a.disconnect() !== undefined) errors.push('source return value');
  }
  if (AudioContext !== webkitAudioContext || typeof new webkitAudioContext().createOscillator !== 'function') errors.push('webkit alias');
  if (typeof AudioContext.prototype.startRendering !== 'undefined') errors.push('offline-only method leaked');
  return JSON.stringify(errors);
})()
"#).expect("audio factories should enforce receivers and keep per-node state");
    assert_eq!(result, "[]");
}

#[test]
fn borrowed_analyser_uses_target_fft_size_and_sample_bounds() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const analyser = ctx.createAnalyser();
        const proto = Object.getPrototypeOf(analyser);
        Reflect.set(proto, 'fftSize', 32, analyser);
        Reflect.set(proto, 'minDecibels', -80, analyser);
        analyser.maxDecibels = -20;
        if (analyser.fftSize !== 32 || Reflect.get(proto, 'frequencyBinCount', analyser) !== 16 ||
            analyser.minDecibels !== -80 || Reflect.get(proto, 'maxDecibels', analyser) !== -20) return 'configuration';
        for (const [method, Type, length] of [
            ['getByteFrequencyData', Uint8Array, 16], ['getFloatFrequencyData', Float32Array, 16],
            ['getByteTimeDomainData', Uint8Array, 32], ['getFloatTimeDomainData', Float32Array, 32]
        ]) {
            const output = new Type(length + 1).fill(17);
            proto[method].call(analyser, output);
            if (output[length - 1] === 17 || output[length] !== 17) return method;
        }
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn web_audio_analyser_fft_size_validates_and_drives_readonly_bin_count() {
    let mut vm = new_storage_test_vm("https://audio-fft-size.test/");
    let result = vm.eval(r#"
(() => {
  const errors = [];
  for (const context of [new AudioContext(), new OfflineAudioContext(1, 64, 44100)]) {
    const analyser = context.createAnalyser(), other = context.createAnalyser();
    for (let size = 32; size <= 32768; size *= 2) {
      analyser.fftSize = size;
      if (analyser.fftSize !== size || analyser.frequencyBinCount !== size / 2) errors.push('size ' + size);
    }
    for (const size of [-1, 0, 16, 31, 33, 1000, 65536, NaN, Infinity, -Infinity, undefined, null]) {
      try { analyser.fftSize = size; errors.push('accepted ' + String(size)); }
      catch (error) { if (error.name !== 'IndexSizeError') errors.push('wrong exception ' + error.name); }
      if (analyser.fftSize !== 32768) errors.push('invalid assignment changed size');
    }
    for (const size of [Symbol(), 64n]) {
      try { analyser.fftSize = size; errors.push('accepted non-number'); }
      catch (error) { if (error.name !== 'TypeError') errors.push(error.name); }
    }
    analyser.fftSize = '64';
    if (analyser.frequencyBinCount !== 32) errors.push('string conversion');
    analyser.fftSize = 32.9;
    if (analyser.fftSize !== 32) errors.push('unsigned long conversion');
    if (Reflect.set(analyser, 'frequencyBinCount', 3) !== false || analyser.frequencyBinCount !== 16) errors.push('bin count is writable');
    const sentinel = new Error('conversion');
    try { analyser.fftSize = { valueOf() { throw sentinel; } }; errors.push('ignored conversion exception'); }
    catch (error) { if (error !== sentinel) errors.push('replaced conversion exception'); }
    if (other.fftSize !== 2048 || other.frequencyBinCount !== 1024) errors.push('shared analyser state');
  }
  return JSON.stringify(errors);
})()
"#).expect("analyser sizes should follow WebIDL conversion and validation");
    assert_eq!(result, "[]");
}

#[test]
fn web_audio_analyser_writes_only_available_samples_in_the_destination_view() {
    let mut vm = new_storage_test_vm("https://audio-analyser-buffer.test/");
    let result = vm.eval(r#"
(() => {
  const errors = [];
  for (const context of [new AudioContext(), new OfflineAudioContext(1, 64, 44100)]) {
    const analyser = context.createAnalyser();
    for (const size of [32, 2048, 32768]) {
      analyser.fftSize = size;
      for (const [method, ArrayType, count, expected] of [
        ['getFloatFrequencyData', Float32Array, size / 2, -Infinity],
        ['getFloatTimeDomainData', Float32Array, size, 0],
        ['getByteFrequencyData', Uint8Array, size / 2, 0],
        ['getByteTimeDomainData', Uint8Array, size, 128]
      ]) {
        for (const length of [0, 1, count - 1, count, count + 3]) {
          const storage = new ArrayType(length + 4).fill(57);
          const view = storage.subarray(2, 2 + length);
          Object.defineProperty(view, 'length', { get() { throw new Error('JS length must not be read'); } });
          if (analyser[method](view) !== undefined) errors.push(method + ': return');
          for (let i = 0; i < storage.length; i++) {
            const written = i >= 2 && i < 2 + Math.min(count, length);
            if (!written && storage[i] !== 57) errors.push(method + ': out-of-range write ' + i);
            if (written && storage[i] !== expected) errors.push(method + ': sample ' + i);
          }
        }
      }
    }
  }
  return JSON.stringify(errors);
})()
"#).expect("analyser reads should respect native view length, offset and sample count");
    assert_eq!(result, "[]");
}

#[test]
fn web_audio_analyser_checks_receiver_and_typed_array_without_duck_typing() {
    let mut vm = new_storage_test_vm("https://audio-analyser-arguments.test/");
    let result = vm.eval(r#"
(() => {
  const errors = [];
  const analyser = new AudioContext().createAnalyser();
  const SharedBuffer = new WebAssembly.Memory({shared:true, initial:1, maximum:1}).buffer.constructor;
  for (const [method, ArrayType, WrongArrayType] of [
    ['getFloatFrequencyData', Float32Array, Uint8Array],
    ['getFloatTimeDomainData', Float32Array, Uint8Array],
    ['getByteFrequencyData', Uint8Array, Float32Array],
    ['getByteTimeDomainData', Uint8Array, Float32Array]
  ]) {
    const expectTypeError = (run, label) => {
      try { run(); errors.push(method + ': accepted ' + label); }
      catch (error) { if (error.name !== 'TypeError') errors.push(method + ': ' + error.name); }
    };
    const fake = { get length() { throw new Error('must not read arbitrary length'); } };
    for (const value of [undefined, null, 1, [], fake, new WrongArrayType(4), new Float64Array(4), new Uint8ClampedArray(4), new DataView(new ArrayBuffer(16)), new Proxy(new ArrayType(4), {})]) {
      expectTypeError(() => analyser[method](value), 'wrong array');
    }
    expectTypeError(() => analyser[method](), 'missing argument');
    expectTypeError(() => analyser[method](new ArrayType(new SharedBuffer(16))), 'shared buffer');
    expectTypeError(() => analyser[method](new ArrayType(new ArrayBuffer(16, { maxByteLength: 32 }))), 'resizable buffer');
    const output = new ArrayType(4).fill(57);
    for (const receiver of [{}, AnalyserNode.prototype, Object.create(analyser), new Proxy(analyser, {})]) {
      expectTypeError(() => analyser[method].call(receiver, output), 'forged receiver');
    }
    if (!output.every(value => value === 57)) errors.push(method + ': invalid invocation wrote data');
  }
  const size = Object.getOwnPropertyDescriptor(AnalyserNode.prototype, 'fftSize');
  const bins = Object.getOwnPropertyDescriptor(AnalyserNode.prototype, 'frequencyBinCount');
  for (const run of [() => size.get.call({}), () => size.set.call({}, 32), () => bins.get.call({})]) {
    try { run(); errors.push('accepted forged accessor receiver'); }
    catch (error) { if (error.name !== 'TypeError') errors.push(error.name); }
  }
  return JSON.stringify(errors);
})()
"#).expect("analyser data methods should reject incompatible receivers and buffers");
    assert_eq!(result, "[]");
}

#[test]
fn web_audio_biquad_and_existing_params_expose_native_readonly_metadata() {
    let mut vm = new_storage_test_vm("https://audio-parameter-metadata.test/");
    let result = vm.eval(r#"
(() => {
  const errors = [];
  for (const rate of [8000, 44100, 48000]) {
    const ctx = new OfflineAudioContext(1, 64, rate);
    ctx.sampleRate = 123; // Native bounds must not depend on an overridable property.
    const filter = ctx.createBiquadFilter(), other = ctx.createBiquadFilter();
    if (!(filter instanceof BiquadFilterNode) || Object.prototype.toString.call(filter) !== '[object BiquadFilterNode]') errors.push('brand');
    if (filter.type !== 'lowpass' || filter.frequency !== filter.frequency || filter.frequency === other.frequency) errors.push('node state');
    if (Reflect.set(filter, 'frequency', {}) !== false) errors.push('writable frequency');
    const osc = ctx.createOscillator(), comp = ctx.createDynamicsCompressor();
    for (const node of [filter, osc, comp, ctx.createAnalyser(), ctx.destination]) {
      if (node.context !== ctx || Reflect.set(node, 'context', {}) !== false) errors.push('context');
    }
    const rows = [
      [filter.frequency, 350, 0, rate / 2],
      [filter.Q, 1, -3.4028234663852886e38, 3.4028234663852886e38],
      [filter.detune, 0, -153600, 153600],
      [osc.frequency, 440, -rate / 2, rate / 2],
      [osc.detune, 0, -153600, 153600],
      [comp.threshold, -24, -100, 0], [comp.knee, 30, 0, 40],
      [comp.ratio, 12, 1, 20], [comp.attack, Math.fround(.003), 0, 1],
      [comp.release, .25, 0, 1]
    ];
    for (const [p, value, min, max] of rows) {
      if (!(p instanceof AudioParam) || p.value !== value || p.defaultValue !== value || p.minValue !== min || p.maxValue !== max) errors.push('metadata ' + value);
      p.value = 123;
      if (p.defaultValue !== value) errors.push('default changed');
      for (const key of ['defaultValue', 'minValue', 'maxValue']) {
        const descriptor = Object.getOwnPropertyDescriptor(AudioParam.prototype, key);
        if (!descriptor || !descriptor.enumerable || descriptor.set || Reflect.set(p, key, 999) !== false) errors.push('readonly ' + key);
        for (const receiver of [{}, AudioParam.prototype, Object.create(p), new Proxy(p, {})]) {
          try { descriptor.get.call(receiver); errors.push('accepted forged param'); }
          catch (e) { if (e.name !== 'TypeError') errors.push(e.name); }
        }
      }
    }
    if (filter.gain.defaultValue !== 0 || filter.gain.minValue !== Math.fround(-3.4028234663852886e38) || !(filter.gain.maxValue > 1541 && filter.gain.maxValue < 1542)) errors.push('gain range');
    const shared = new Float32Array([0, rate / 2, -1, 0]);
    const phases = new Float32Array(3);
    filter.getFrequencyResponse(shared.subarray(0, 3), shared.subarray(1), phases);
    if (shared[1] !== 1 || shared[2] !== 0 || !Number.isNaN(shared[3]) ||
        phases[0] !== 0 || !Number.isNaN(phases[2])) errors.push('overlapping response views');
    try {
      filter.getFrequencyResponse(new Float32Array(1), new Float32Array(1), new Float32Array(0));
      errors.push('accepted unequal array lengths');
    } catch (e) { if (e.name !== 'InvalidAccessError') errors.push('response ' + e.name); }
    const configured = new BiquadFilterNode(ctx, {type: 'highpass', frequency: rate / 4, detune: 1200});
    configured.type = 'unknown';
    const magnitude = new Float32Array(1);
    configured.getFrequencyResponse(new Float32Array([rate / 4]), magnitude, new Float32Array(1));
    if (configured.type !== 'highpass' || configured.frequency.defaultValue !== 350 ||
        configured.frequency.value !== rate / 4 || magnitude[0] !== 0) errors.push('configured response');
    configured.type = 'highshelf';
    configured.frequency.value = 2 ** -149;
    configured.detune.value = -153600;
    configured.gain.value = Math.fround(-3.4028234663852886e38);
    configured.getFrequencyResponse(new Float32Array([0]), magnitude, new Float32Array(1));
    if (magnitude[0] !== 1) errors.push('shelf response at DC');
  }
  return JSON.stringify(errors);
})()
"#).expect("BiquadFilter and AudioParam metadata should be native and context-specific");
    assert_eq!(result, "[]");
}

#[test]
fn offline_audio_silence_depends_on_reachable_started_sources() {
    let mut vm = new_storage_test_vm("https://audio-graph-silence.test/");
    vm.exec(r#"
globalThis.__audioSilenceResults = [];
for (const mode of ['empty', 'unconnected', 'not-started', 'future', 'disconnected-source', 'disconnected-sink', 'cycle', 'cycle-with-signal', 'connected', 'duplicate', 'selected-disconnect']) {
  const ctx = new OfflineAudioContext(1, 1024, 44100);
  const osc = ctx.createOscillator(), comp = ctx.createDynamicsCompressor();
  if (mode !== 'empty' && mode !== 'unconnected') {
    osc.connect(comp);
    comp.connect(ctx.destination);
  }
  if (mode !== 'empty' && mode !== 'not-started') osc.start(mode === 'future' ? 1 : 0);
  if (mode === 'disconnected-source') osc.disconnect();
  if (mode === 'disconnected-sink') comp.disconnect(ctx.destination);
  if (mode === 'cycle') { osc.disconnect(); const a = ctx.createAnalyser(); comp.connect(a); a.connect(comp); }
  if (mode === 'cycle-with-signal') { const a = ctx.createAnalyser(); comp.connect(a); a.connect(comp); osc.connect(ctx.destination); }
  if (mode === 'duplicate') { osc.connect(comp); osc.connect(comp); }
  if (mode === 'selected-disconnect') { const a = ctx.createAnalyser(); osc.connect(a); osc.disconnect(a); }
  ctx.startRendering().then(buffer => {
    __audioSilenceResults.push([mode, buffer.getChannelData(0).some(x => x !== 0), comp.reduction < 0]);
  });
}
"#, None).expect("offline graph scenarios should render without hanging on a cycle");
    let result = vm.eval("JSON.stringify(__audioSilenceResults)").unwrap();
    assert_eq!(
        result,
        r#"[["empty",false,false],["unconnected",false,false],["not-started",false,false],["future",false,false],["disconnected-source",false,false],["disconnected-sink",false,false],["cycle",false,false],["cycle-with-signal",true,false],["connected",true,true],["duplicate",true,true],["selected-disconnect",true,true]]"#
    );
}

#[test]
fn offline_audio_fills_only_scheduled_destination_frames() {
    let mut vm = new_storage_test_vm("https://audio-scheduled-frames.test/");
    vm.exec(
        r#"
globalThis.audioSchedules = [];
const rate = 8192;
const frequency = 521;
const cases = [
  ['delayed', [[8]]],
  ['stopped', [[0, 40]]],
  ['fractional', [[2.25, 16.25]]],
  ['multiple', [[10, 18], [0, 6], [4, 12], [32, 80]]],
  ['no-frame', [[1.25, 1.5], [20, 20], [12, 8], [64]]],
  ['analyser-only', [[0]]],
];
for (const [name, sources] of cases) {
  const context = new OfflineAudioContext(2, 64, rate);
  const analyserOnly = name === 'analyser-only';
  const sink = analyserOnly ? context.createAnalyser() : context.destination;
  const matchesSignal = (sample, frame) => {
    let active = 0, expected = 0;
    for (const [start, stop = Infinity] of sources) {
      if (frame >= start && frame < stop) {
        active++;
        expected += Math.sin(2 * Math.PI * frequency * (frame - start) / rate);
      }
    }
    // At 8192 Hz the sine table has 2048 samples. Its interpolation error
    // accumulates across sources, while frames outside the schedule stay zero.
    return active ? Math.abs(sample - expected) < active * 2e-6 : sample === 0;
  };
  for (const [start, stop] of sources) {
    const oscillator = context.createOscillator();
    oscillator.channelCount = 4;
    oscillator.channelCountMode = 'explicit';
    oscillator.frequency.value = frequency;
    oscillator.connect(sink);
    oscillator.start(start / rate);
    if (stop !== undefined) oscillator.stop(stop / rate);
  }
  context.startRendering().then(buffer => {
    let correct = [0, 1].every(channel => {
      const samples = buffer.getChannelData(channel);
      return samples.length === 64 && samples.every((sample, frame) =>
        analyserOnly ? sample === 0 : matchesSignal(sample, frame));
    });
    if (analyserOnly) {
      sink.fftSize = 64;
      const waveform = new Float32Array(64);
      sink.getFloatTimeDomainData(waveform);
      correct &&= waveform.every((sample, frame) => matchesSignal(sample, frame + 64));
    }
    audioSchedules.push([name, correct]);
  });
}

"#,
        None,
    )
    .expect("offline audio schedules should render");
    assert_eq!(
        vm.eval("JSON.stringify(audioSchedules)").unwrap(),
        r#"[["delayed",true],["stopped",true],["fractional",true],["multiple",true],["no-frame",true],["analyser-only",true]]"#
    );
}

#[test]
fn offline_gain_scales_rendered_channels_at_the_audio_param_rate() {
    let mut vm = new_storage_test_vm("https://offline-gain.test/");
    vm.exec(
        r#"
globalThis.offlineGainResult = "pending";
(async () => {
    const sampleRate = 8192;
    const render = async rate => {
        const context = new OfflineAudioContext(2, 384, sampleRate);
        const oscillator = new OscillatorNode(context, {type: 'square', frequency: 128});
        let gain;
        if (rate) {
            gain = new GainNode(context, {gain: 0.5});
            gain.gain.automationRate = rate;
            gain.gain.setValueAtTime(-1, 144 / sampleRate);
            gain.gain.setValueAtTime(1, 208 / sampleRate);
            oscillator.connect(gain).connect(context.destination);
        } else {
            oscillator.connect(context.destination);
        }
        oscillator.start();
        const rendered = await context.startRendering();
        if (gain && gain.gain.value !== 1) throw Error('rendered gain was not published');
        return rendered;
    };
    const reference = await render();
    let match = reference.getChannelData(0).some(sample => Math.abs(sample) > 0.1);
    for (const rate of ['a-rate', 'k-rate']) {
        const rendered = await render(rate);
        for (let channel = 0; channel < 2; channel++) {
            const unscaled = reference.getChannelData(channel);
            match &&= rendered.getChannelData(channel).every((sample, frame) => {
                const time = rate === 'k-rate' ? Math.floor(frame / 128) * 128 : frame;
                const gain = time < 144 ? 0.5 : time < 208 ? -1 : 1;
                return Math.abs(sample - unscaled[frame] * gain) < 1e-6;
            });
        }
    }
    return match;
})().then(value => { globalThis.offlineGainResult = value; }, error => {
    globalThis.offlineGainResult = String(error);
});
"#,
        None,
    )
    .expect("offline gain should render at both automation rates");
    assert_eq!(vm.eval("offlineGainResult").unwrap(), "true");
}

#[test]
fn offline_audio_param_publication_preserves_limits_and_newer_writes() {
    let mut vm = new_storage_test_vm("https://audio-publication.test/");
    vm.exec(
        r#"
        globalThis.published = [];
        for (const [i, value] of [9000, -9000, 9000].entries()) {
            const context = new OfflineAudioContext(1, 384, 8192);
            const oscillator = context.createOscillator();
            const p = oscillator.frequency;
            p.value = -value;
            const initial = p.value;
            p.setValueAtTime(value, 128 / 8192);
            oscillator.connect(context.destination);
            oscillator.start();
            const promise = context.startRendering();
            if (i === 2) p.value = 123;
            promise.then(() => { published[i] = [initial, p.value]; });
        }
    "#,
        None,
    )
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(published)").unwrap(),
        "[[-4096,4096],[4096,-4096],[-4096,123]]"
    );
}

#[test]
fn offline_audio_params_sample_future_events_at_their_automation_rate() {
    let mut vm = new_storage_test_vm("https://offline-audio-automation.test/");
    vm.exec(
        r#"
globalThis.audioAutomation = [];
const rate = 8192;
const {get, set} = Object.getOwnPropertyDescriptor(AudioParam.prototype, 'value');
for (const [automationRate, start, writeAfterStart] of [['a-rate', 17, false], ['k-rate', 32, false], ['a-rate', 17, true]]) {
  const context = new OfflineAudioContext({length: 63, sampleRate: rate, renderSizeHint: 16});
  const oscillator = context.createOscillator();
  const param = oscillator.frequency;
  param.automationRate = automationRate;
  param.value = 0;
  param.setValueAtTime(256, 17 / rate);
  param.setValueAtTime(512, 17 / rate);
  param.setValueAtTime(1024, 55 / rate);
  const initialValue = param.value;
  Object.defineProperty(param, 'value', { get() { throw Error('author getter'); } });
  oscillator.connect(context.destination);
  oscillator.start();
  const rendering = context.startRendering();
  const beforeCompletion = get.call(param);
  if (writeAfterStart) set.call(param, 0);
  rendering.then(buffer => {
    const change = automationRate === 'a-rate' ? 55 : Infinity;
    const expected = frame => {
      const first = Math.max(0, Math.min(frame, change) - start);
      const second = Math.max(0, frame - change);
      return Math.sin((first + 2 * second) * Math.PI / 8);
    };
    audioAutomation.push([initialValue, beforeCompletion, get.call(param),
      buffer.getChannelData(0).every((sample, frame) => Math.abs(sample - expected(frame)) < 1e-6)]);
  });
}
"#,
        None,
    )
    .expect("offline automation should use native snapshots");
    assert_eq!(
        vm.eval("JSON.stringify(audioAutomation)").unwrap(),
        "[[0,0,512,true],[0,0,512,true],[0,0,0,true]]"
    );
}

#[test]
fn offline_biquad_applies_automated_cutoff_to_every_channel() {
    let mut vm = new_storage_test_vm("https://offline-biquad.test/");
    vm.exec(
        r#"
globalThis.offlineBiquadResult = "pending";
(async () => {
    const rate = 8192;
    const context = new OfflineAudioContext(2, 1024, rate);
    const source = new OscillatorNode(context, {frequency: 1024});
    const filter = new BiquadFilterNode(context, {frequency: 100});
    filter.frequency.setValueAtTime(2500, 512 / rate);
    source.connect(filter).connect(context.destination);
    source.start();
    const rendered = await context.startRendering();
    const left = rendered.getChannelData(0), right = rendered.getChannelData(1);
    const rms = (start, end) => Math.sqrt(
        left.subarray(start, end).reduce((sum, sample) => sum + sample ** 2, 0) / (end - start)
    );
    return left.every((sample, frame) => sample === right[frame]) &&
        rms(256, 512) < 0.02 && rms(768, 1024) > 0.5 &&
        filter.frequency.value === 2500;
})().then(value => { globalThis.offlineBiquadResult = value; }, error => {
    globalThis.offlineBiquadResult = String(error);
});
"#,
        None,
    )
    .expect("offline Biquad filtering should finish");
    assert_eq!(vm.eval("offlineBiquadResult").unwrap(), "true");
}

#[test]
fn offline_stereo_panner_distributes_mono_input_with_equal_power() {
    let mut vm = new_storage_test_vm("https://offline-stereo-pan.test/");
    vm.exec(
        r#"
globalThis.offlinePanResult = "pending";
(async () => {
    const sampleRate = 8192;
    const render = async withPanner => {
        const context = new OfflineAudioContext(withPanner ? 2 : 1, 384, sampleRate);
        const source = new OscillatorNode(context, {type: 'square', frequency: 128});
        if (withPanner) {
            const panner = new StereoPannerNode(context, {pan: -1});
            panner.pan.setValueAtTime(0, 144 / sampleRate);
            panner.pan.setValueAtTime(1, 208 / sampleRate);
            source.connect(panner).connect(context.destination);
            source.start();
            const rendered = await context.startRendering();
            if (panner.pan.value !== 1) throw Error('rendered pan was not published');
            return rendered;
        }
        source.connect(context.destination);
        source.start();
        return await context.startRendering();
    };
    const reference = (await render(false)).getChannelData(0);
    const stereo = await render(true);
    const left = stereo.getChannelData(0), right = stereo.getChannelData(1);
    return reference.some(sample => Math.abs(sample) > 0.1) &&
        reference.every((sample, frame) => {
            const leftGain = frame < 144 ? 1 : frame < 208 ? Math.SQRT1_2 : 0;
            const rightGain = frame < 144 ? 0 : frame < 208 ? Math.SQRT1_2 : 1;
            return Math.abs(left[frame] - sample * leftGain) < 1e-6 &&
                Math.abs(right[frame] - sample * rightGain) < 1e-6;
        });
})().then(value => { globalThis.offlinePanResult = value; }, error => {
    globalThis.offlinePanResult = String(error);
});
"#,
        None,
    )
    .expect("offline stereo panning should finish");
    assert_eq!(vm.eval("offlinePanResult").unwrap(), "true");
}

#[test]
fn offline_constant_source_samples_offset_at_the_configured_automation_rate() {
    let mut vm = new_storage_test_vm("https://offline-constant-source.test/");
    vm.exec(
        r#"
globalThis.constantSourceResults = [];
for (const automationRate of ['a-rate', 'k-rate']) {
  const rate = 8192;
  const context = new OfflineAudioContext({length: 10, sampleRate: rate, renderSizeHint: 4});
  const source = context.createConstantSource();
  source.offset.automationRate = automationRate;
  source.offset.setValueAtTime(2, 0).linearRampToValueAtTime(10, 8 / rate);
  source.connect(context.destination);
  source.start(1.5 / rate);
  source.stop(7.5 / rate);
  context.startRendering().then(buffer => {
    constantSourceResults.push([Array.from(buffer.getChannelData(0)), source.offset.value]);
  });
}
"#,
        None,
    )
    .expect("constant source should render scheduled offset automation");
    assert_eq!(
        vm.eval("JSON.stringify(constantSourceResults)").unwrap(),
        "[[[0,0,4,5,6,7,8,9,0,0],10],[[0,0,2,2,6,6,6,6,0,0],10]]"
    );
}

#[test]
fn offline_audio_analyser_reads_waveform_spectrum_and_byte_views() {
    let mut vm = new_storage_test_vm("https://offline-audio-spectrum.test/");
    vm.exec(
        r#"
const context = new OfflineAudioContext(1, 513, 8192);
const oscillator = context.createOscillator(), analyser = context.createAnalyser();
oscillator.frequency.value = 256;
analyser.fftSize = 256;
analyser.smoothingTimeConstant = 0;
oscillator.connect(analyser).connect(context.destination);
oscillator.start();
context.startRendering().then(buffer => {
  const waveform = new Float32Array(260).fill(42);
  analyser.getFloatTimeDomainData(waveform.subarray(2));
  const pcm = buffer.getChannelData(0);
  // The graph processes 640 frames, including a full last quantum.
  const sampleAt = frame => Math.sin(2 * Math.PI * frame / 32);
  const timeMatches = pcm.slice(384).every((sample, i) => waveform[i + 2] === sample) &&
    waveform.subarray(2, 258).every((sample, i) => Math.abs(sample - sampleAt(384 + i)) < 1e-6);
  const bytes = new Uint8Array(256);
  analyser.getByteTimeDomainData(bytes);
  const timeBytesMatch = bytes.every((value, i) =>
    value === Math.min(255, Math.max(0, Math.floor(128 * (1 + waveform[2 + i])))));
  const bins = new Float32Array(analyser.frequencyBinCount);
  analyser.getFloatFrequencyData(bins);
  const peak = bins.reduce((peak, db, i) => db > bins[peak] ? i : peak, 0);
  const byteBins = new Uint8Array(bins.length);
  analyser.getByteFrequencyData(byteBins);
  const frequencyBytesMatch = byteBins.every((value, i) =>
    value === Math.min(255, Math.max(0, Math.floor(255 * (bins[i] + 100) / 70))));
  analyser.fftSize = 1024;
  const longer = new Float32Array(1024);
  analyser.getFloatTimeDomainData(longer);
  const historyMatches = longer.slice(0, 384).every(sample => sample === 0) &&
    longer.slice(384).every((sample, i) => Math.abs(sample - sampleAt(i)) < 1e-6);
  const largerBins = new Float32Array(analyser.frequencyBinCount);
  analyser.getFloatFrequencyData(largerBins);
  const newPeak = largerBins.reduce((peak, db, i) => db > largerBins[peak] ? i : peak, 0);
  globalThis.audioAnalysis = [timeMatches, timeBytesMatch, frequencyBytesMatch, historyMatches,
    waveform[1], waveform[258], peak, newPeak];
});
"#,
        None,
    )
    .expect("offline analyser should read rendered PCM");
    assert_eq!(
        vm.eval("JSON.stringify(audioAnalysis)").unwrap(),
        "[true,true,true,true,42,42,8,32]"
    );
}

#[test]
fn offline_audio_finishes_the_last_quantum_and_trims_destination_pcm() {
    let mut vm = new_storage_test_vm("https://offline-audio-tail.test/");
    vm.exec(
        r#"
(async () => {
  const rate = 8192;
  async function render(length, startsInTail) {
    const ctx = new OfflineAudioContext(1, length, rate);
    const oscillator = ctx.createOscillator(), analyser = ctx.createAnalyser();
    const compressor = ctx.createDynamicsCompressor();
    analyser.fftSize = 64;
    oscillator.channelCount = 4;
    oscillator.channelCountMode = 'explicit';
    compressor.threshold.setValueAtTime(-12, 31 / rate);
    compressor.threshold.setValueAtTime(-36, 160 / rate);
    oscillator.connect(analyser).connect(compressor).connect(ctx.destination);
    if (startsInTail) {
      oscillator.start(64 / rate);
    } else {
      oscillator.start();
      oscillator.stop(64 / rate);
    }
    const before = compressor.threshold.value;
    const buffer = await ctx.startRendering();
    const tail = new Float32Array(64);
    analyser.getFloatTimeDomainData(tail);
    return {
      pcm: buffer.getChannelData(0),
      tailSilent: tail.every(sample => sample === 0),
      reduction: compressor.reduction,
      before,
      threshold: compressor.threshold.value
    };
  }
  const short = await render(64, false), full = await render(128, false);
  const tail = await render(64, true), secondQuantum = await render(129, false);
  globalThis.offlineTail = [
    short.pcm.length === 64 && short.pcm.some(sample => sample !== 0),
    short.pcm.every((sample, i) => sample === full.pcm[i]),
    short.tailSilent && full.tailSilent,
    short.reduction === full.reduction && short.reduction < 0,
    tail.pcm.every(sample => sample === 0) && !tail.tailSilent,
    short.before === -24 && short.threshold === -24 && secondQuantum.threshold === -12
  ];
})();
"#,
        None,
    )
    .expect("offline rendering should advance complete quanta");
    assert_eq!(
        vm.eval("JSON.stringify(offlineTail)").unwrap(),
        "[true,true,true,true,true,true]"
    );
}

#[test]
fn web_audio_compressor_constructor_initializes_options_and_parameter_realms() {
    let mut vm = new_storage_html_test_vm("https://audio-compressor-constructor.test/");
    let result = vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const thrown = fn => { try { fn(); } catch (error) { return error; } };
  const context = new OfflineAudioContext(1, 64, 44100);
  const realm = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const Constructor = realm.DynamicsCompressorNode;
  class Compressor extends Constructor {}
  const node = new Compressor(context, {
    channelCount: 1, channelCountMode: 'explicit', channelInterpretation: 'discrete',
    attack: -1, knee: 100, ratio: 0, release: 10, threshold: -120,
  });
  assert(Constructor.length === 1 && node instanceof Compressor, 'constructor metadata and prototype');
  assert(node.context === context && node.reduction === 0, 'context and initial reduction');
  assert(node.channelCount === 1 && node.channelCountMode === 'explicit' &&
    node.channelInterpretation === 'discrete', 'inherited channel options');
  const defaults = context.createDynamicsCompressor();
  for (const [name, clampedValue] of Object.entries({attack: 0, knee: 40, ratio: 1, release: 1, threshold: -100})) {
    const param = node[name];
    assert(param instanceof realm.AudioParam && param === node[name], 'parameter identity and realm');
    assert(param.defaultValue === defaults[name].value && param.value === clampedValue, 'default and clamped initial value');
    assert(param.automationRate === 'k-rate' && thrown(() => { param.automationRate = 'a-rate'; })?.name === 'InvalidStateError',
      'fixed k-rate parameter');
  }
  const order = [];
  const options = new Proxy({}, {get(target, key) { order.push(key); return key === 'channelCount' ? 3 : undefined; }});
  assert(thrown(() => new Constructor(context, options))?.name === 'NotSupportedError', 'channel count limit');
  assert(order.join(',') === 'channelCount,channelCountMode,channelInterpretation,attack,knee,ratio,release,threshold',
    'inherited and own dictionary members convert before channel validation');
  const sentinel = {};
  assert(thrown(() => new Constructor(context, {channelCount: 3, get threshold() { throw sentinel; }})) === sentinel,
    'conversion exception propagates');
  assert(thrown(() => new Constructor(context, {ratio: Infinity})) instanceof realm.TypeError, 'restricted float conversion');
  return 'ok';
})()
"#).expect("DynamicsCompressorNode should initialize through its public constructor");
    assert_eq!(result, "ok");
}

#[test]
fn offline_audio_compressor_negotiates_input_separately_from_its_stereo_output() {
    let mut vm = new_storage_test_vm("https://offline-audio-compressor-channels.test/");
    vm.exec(
        r#"
(async () => {
  async function render(explicit) {
    const ctx = new OfflineAudioContext(2, 256, 8192);
    const oscillator = ctx.createOscillator(), compressor = ctx.createDynamicsCompressor();
    ctx.destination.channelInterpretation = 'discrete';
    compressor.channelInterpretation = 'discrete';
    if (explicit) compressor.channelCountMode = 'explicit';
    oscillator.connect(compressor).connect(ctx.destination);
    oscillator.start();
    const buffer = await ctx.startRendering();
    const left = buffer.getChannelData(0), right = buffer.getChannelData(1);
    return [
      left.some(sample => sample !== 0),
      right.every((sample, i) => sample === (explicit ? 0 : left[i])),
    ];
  }
  globalThis.compressorChannels = [await render(false), await render(true)];
})();
"#,
        None,
    )
    .expect("offline compressor should output stereo");
    assert_eq!(
        vm.eval("JSON.stringify(compressorChannels)").unwrap(),
        "[[true,true],[true,true]]"
    );
}

#[test]
fn offline_audio_params_render_linear_ramps_at_each_automation_rate() {
    let mut vm = new_storage_test_vm("https://offline-audio-ramp.test/");
    vm.exec(
        r#"
(async () => {
  const rate = 8192, length = 270, end = 150.25;
  const assert = (condition, message) => { if (!condition) throw new Error(message); };
  async function render(automationRate, schedule) {
    const context = new OfflineAudioContext(1, length, rate);
    const oscillator = context.createOscillator();
    oscillator.frequency.automationRate = automationRate;
    schedule(oscillator.frequency);
    oscillator.connect(context.destination);
    oscillator.start();
    return (await context.startRendering()).getChannelData(0);
  }
  for (const automationRate of ['a-rate', 'k-rate']) {
    const ramp = await render(automationRate, frequency => {
      frequency.setValueAtTime(128, 0);
      assert(frequency.linearRampToValueAtTime(512, end / rate) === frequency, 'chainable return');
      frequency.setValueAtTime(256, 200 / rate);
    });
    const steps = await render(automationRate, frequency => {
      for (let frame = 0; frame < length; frame++) {
        const value = frame >= 200 ? 256 : 128 + (512 - 128) * Math.min(frame / end, 1);
        frequency.setValueAtTime(value, frame / rate);
      }
    });
    assert(ramp.every((value, frame) => Math.abs(value - steps[frame]) < 1e-6), automationRate);
  }
  const context = new OfflineAudioContext(1, length, rate);
  const frequency = context.createOscillator().frequency;
  let error;
  try { frequency.linearRampToValueAtTime(2, -1); } catch (caught) { error = caught; }
  assert(error instanceof RangeError, 'negative end time');
  return 'passed';
})().then(value => globalThis.linearRampResult = value,
           error => globalThis.linearRampResult = String(error));
"#,
        None,
    )
    .expect("schedule offline linear ramps");
    assert_eq!(vm.eval("linearRampResult").unwrap(), "passed");
}

#[test]
fn offline_analyser_starts_silent_and_retains_the_rendered_input_snapshot() {
    let mut vm = new_storage_test_vm("https://audio-analyser-silence.test/");
    vm.exec(r#"
const ctx = new OfflineAudioContext(1, 5000, 44100);
const osc = ctx.createOscillator(), comp = ctx.createDynamicsCompressor();
const analyser = ctx.createAnalyser(), silent = ctx.createAnalyser();
const isSilent = node => { const data = new Float32Array(16); node.getFloatFrequencyData(data); return data.every(x => x === -Infinity); };
globalThis.__analyserSilence = [isSilent(analyser)];
osc.connect(comp); comp.connect(analyser); comp.connect(ctx.destination); osc.start();
__analyserSilence.push(isSilent(analyser));
ctx.oncomplete = () => {
  comp.disconnect(); osc.disconnect();
  __analyserSilence.push(isSilent(analyser), isSilent(silent));
};
ctx.startRendering();
"#, None).expect("analyser silence and retained rendering state should evaluate");
    assert_eq!(
        vm.eval("JSON.stringify(__analyserSilence)").unwrap(),
        "[true,true,false,true]"
    );
}

#[test]
fn web_audio_connections_validate_context_and_source_receivers() {
    let mut vm = new_storage_test_vm("https://audio-connection-receivers.test/");
    let result = vm.eval(r#"
(() => {
  const ctx = new AudioContext(), other = new AudioContext(), osc = ctx.createOscillator();
  const errors = [];
  const check = (fn, expected) => { try { fn(); errors.push('accepted ' + expected); } catch (e) { if (e.name !== expected) errors.push(e.name); } };
  check(() => osc.connect(other.destination), 'InvalidAccessError');
  check(() => osc.connect({}), 'TypeError');
  check(() => osc.connect(ctx.destination, 1), 'IndexSizeError');
  check(() => osc.connect(new Proxy(ctx.destination, {})), 'TypeError');
  for (const receiver of [{}, Object.create(osc), new Proxy(osc, {})]) {
    check(() => osc.connect.call(receiver, ctx.destination), 'TypeError');
    check(() => osc.disconnect.call(receiver), 'TypeError');
    check(() => osc.start.call(receiver), 'TypeError');
  }
  check(() => osc.start(-1), 'RangeError');
  check(() => osc.start(Infinity), 'TypeError');
  osc.start();
  check(() => osc.start(), 'InvalidStateError');
  return JSON.stringify(errors);
})()
"#).expect("audio graph operations should validate receivers and context ownership");
    assert_eq!(result, "[]");
}

#[test]
fn offline_panner_applies_azimuth_distance_and_listener_automation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-panner.test/");
    vm.eval(
        r#"
globalThis.offlinePannerResult = 'pending';
(async () => {
    const rate = 8192, quantum = 128;
    const context = new OfflineAudioContext(2, 3 * quantum, rate);
    const source = new WaveShaperNode(context, {curve: Float32Array.of(0.25, 0.25)});
    const panner = new PannerNode(context, {positionX: -2});
    if (!(context.createPanner() instanceof PannerNode) || panner.distanceModel !== 'inverse') {
        throw new Error('expected native Panner initialization');
    }
    panner.positionX.setValueAtTime(2, quantum / rate);
    context.listener.positionX.setValueAtTime(2, 2 * quantum / rate);
    source.connect(panner).connect(context.destination);
    const rendered = await context.startRendering();
    const expected = [[0.125, 0], [0, 0.125], [0.25 * Math.SQRT1_2, 0.25 * Math.SQRT1_2]];
    for (let channel = 0; channel < 2; ++channel) {
        rendered.getChannelData(channel).forEach((value, frame) => {
            const sample = expected[Math.floor(frame / quantum)][channel];
            if (!(Math.abs(value - sample) < 1e-6)) {
                throw new Error(`channel ${channel} frame ${frame}, expected ${sample}, got ${value}`);
            }
        });
    }
    return panner.positionX.value === 2 && context.listener.positionX.value === 2;
})().then(value => { globalThis.offlinePannerResult = value; }, error => {
    globalThis.offlinePannerResult = String(error);
});
"#,
    )
    .expect("offline spatial panning should start");
    assert_eq!(
        vm.eval_after_selected_page_tasks("offlinePannerResult")
            .unwrap(),
        "true"
    );
}

#[test]
fn offline_audio_param_cancels_or_holds_a_running_linear_ramp() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-audio-cancel.test/");
    vm.eval(
        r#"
globalThis.offlineCancelResult = "pending";
(async () => {
    const rate = 8192;
    const render = async (method) => {
        const context = new OfflineAudioContext(1, 512, rate);
        const oscillator = new OscillatorNode(context, {type: 'square', frequency: 128});
        const gain = new GainNode(context, {gain: 0.5});
        oscillator.connect(gain).connect(context.destination);
        const parameter = gain.gain;
        parameter.setValueAtTime(0.5, 0).linearRampToValueAtTime(1.5, 256 / rate);
        parameter.setValueAtTime(4, 384 / rate);
        if (method === 'reference') {
            parameter.cancelScheduledValues(0).setValueAtTime(1, 0);
        } else {
            if (parameter[method](128 / rate) !== parameter) throw Error('parameter return');
        }
        oscillator.start();
        const rendered = await context.startRendering();
        return rendered.getChannelData(0);
    };
    const [reference, held, cancelled] = await Promise.all([
        render('reference'), render('cancelAndHoldAtTime'), render('cancelScheduledValues')
    ]);
    const near = (a, b) => Math.abs(a - b) < 1e-5;
    return reference.some(sample => Math.abs(sample) > 0.2) &&
        reference.every((sample, frame) => near(cancelled[frame], sample * 0.5) &&
            near(held[frame], sample * (0.5 + Math.min(frame, 128) / 256)));
})().then(value => { globalThis.offlineCancelResult = value; }, error => {
    globalThis.offlineCancelResult = String(error);
});
"#,
    )
    .expect("offline cancellation should start");
    assert_eq!(
        vm.eval_after_selected_page_tasks("offlineCancelResult")
            .unwrap(),
        "true"
    );
}

#[test]
fn web_audio_channel_limits_agree_across_nodes_ports_and_buffers() {
    let mut vm = new_storage_html_test_vm("https://audio-channel-limits.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const context = new OfflineAudioContext(1, 128, 48000);
            const gain = context.createGain();
            gain.channelCount = 32;
            if (context.createBuffer(32, 1, 48000).numberOfChannels !== 32) return 'buffer';
            if (context.createChannelSplitter(32).numberOfOutputs !== 32) return 'splitter';
            if (context.createChannelMerger(32).numberOfInputs !== 32) return 'merger';
            for (const [run, expected] of [
                [() => context.createBuffer(33, 1, 48000), 'NotSupportedError'],
                [() => context.createChannelSplitter(33), 'IndexSizeError'],
                [() => context.createChannelMerger(33), 'IndexSizeError'],
                [() => { gain.channelCount = 33; }, 'NotSupportedError']
            ]) {
                try { run(); return 'accepted oversized channel count'; }
                catch (e) { if (e.name !== expected) return e.name; }
            }
            return gain.channelCount === 32 ? 'ok' : 'mutated after rejection';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn offline_biquad_keeps_a_channel_local_tail_after_the_source_ends() {
    let mut vm = new_storage_test_vm("https://biquad-tail.test/");
    vm.exec(
        r#"
(async () => {
    const rate = 8192;
    async function render(channels, offset) {
        const context = new OfflineAudioContext(channels, 256, rate);
        const source = context.createBufferSource();
        source.buffer = context.createBuffer(channels, offset + 1, rate);
        source.buffer.getChannelData(channels - 1)[offset] = 1;
        // Keep the channel topology fixed when the source disconnects.
        const filter = new BiquadFilterNode(context, {
            type: 'lowpass', frequency: 350,
            channelCountMode: 'explicit', channelCount: channels
        });
        source.connect(filter).connect(context.destination);
        source.start();
        return context.startRendering();
    }
    const reference = (await render(1, 0)).getChannelData(0);
    const stereo = await render(2, 127);
    const left = stereo.getChannelData(0), right = stereo.getChannelData(1);
    if (!left.every(sample => sample === 0)) return 'leaked channel';
    if (!right.subarray(0,127).every(sample => sample === 0)) return 'early output';
    if (Math.abs(right[128]) <= 0.01) return 'missing tail';
    for (let frame = 127; frame < 256; frame++) {
        if (!(Math.abs(right[frame] - reference[frame - 127]) < 1e-6)) return 'frame ' + frame;
    }
    return 'ok';
})().then(value => globalThis.biquadTail = value,
           error => globalThis.biquadTail = String(error));
"#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("biquadTail").unwrap(), "ok");
}

#[test]
fn audio_context_rate_option_sets_independent_native_frequency_bounds() {
    let mut vm = new_storage_html_test_vm("https://audio-context-rate-option.test/");
    let result = vm.eval(r##"
        (() => {
            let reads = 0;
            const ctx = new AudioContext({ get sampleRate() { reads++; return '24000'; } });
            try {
              if (reads !== 1 || ctx.sampleRate !== 24000) return 'option';
              Object.defineProperty(ctx, 'sampleRate', {value: 8000});
              if (ctx.createOscillator().frequency.maxValue !== 12000) return 'oscillator';
              if (ctx.createBiquadFilter().frequency.maxValue !== 12000) return 'biquad';
              const offline = new OfflineAudioContext(1, 16, 32000);
              if (offline.createOscillator().frequency.maxValue !== 16000) return 'independence';
              for (const [sampleRate, name] of [[NaN, 'TypeError'], [Infinity, 'TypeError'], [1, 'NotSupportedError']]) {
                try { new AudioContext({sampleRate}).close(); return 'accepted'; }
                catch (e) { if (e.name !== name) return e.name; }
              }
              return 'ok';
            } finally {
              ctx.close();
            }
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn biquad_response_uses_the_rendered_filter_controls() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const ctx = new OfflineAudioContext(1, 128, 48000);
            const filter = ctx.createBiquadFilter();
            const frequencies = new Float32Array([750, 1500, 3000]);
            const magnitude = new Float32Array(3);
            const phase = new Float32Array(3);
            function response() {
                filter.getFrequencyResponse(frequencies, magnitude, phase);
                return [...magnitude, ...phase];
            }
            filter.type = 'peaking';
            filter.frequency.value = 750;
            filter.detune.value = 1200;
            filter.Q.value = 3;
            filter.gain.value = 6;
            const up = response();
            if (Math.abs(up[1] - 10 ** (6 / 20)) > 1e-5) return 'gain';
            filter.detune.value = 0;
            filter.frequency.value = 1500;
            if (response().some((x, i) => Math.abs(x - up[i]) > 1e-5)) return 'detune';
            filter.Q.value = 0.5;
            if (!(response()[0] > up[0])) return 'Q';
            filter.type = 'notch';
            return response()[1] < 1e-5;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[tokio::test]
async fn audio_context_close_rejects_invalid_receivers() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://audio-context-close-rejects-invalid-receivers.test/",
        &loader,
    );
    vm.exec(
        r#"
globalThis.closedResult = "pending";
(async () => {
    const context = new AudioContext();
    const close = AudioContext.prototype.close;
    const invalid = close.call(Object.create(context));
    if (!(invalid instanceof Promise) ||
        !await invalid.then(() => false, error => error instanceof TypeError)) {
        return "receiver";
    }
    if (context.state === "closed") return "closed by forged receiver";
    await close.call(context);
    if (context.state !== "closed") return "still open";
    return "ok";
})().then(result => closedResult = result);
"#,
        None,
    )
    .unwrap();
    for phase in ["start", "running event", "close", "closed event"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }
    assert_eq!(vm.eval("closedResult").unwrap(), "ok");
}
