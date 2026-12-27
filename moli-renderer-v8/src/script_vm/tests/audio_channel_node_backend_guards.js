(async () => {
  const rows = [];
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const bufferSource = (context, values) => {
    const source = context.createBufferSource();
    source.buffer = context.createBuffer(values.length, context.length, context.sampleRate);
    values.forEach((value, channel) => source.buffer.getChannelData(channel).fill(value));
    return source;
  };
  await check('destination forwards its mix and retains the rendered output', async () => {
    const context = new OfflineAudioContext(2, 256, 8000);
    const source = bufferSource(context, [0.25, -0.25]);
    const bias = new ConstantSourceNode(context, {offset: 0.125});
    source.connect(context.destination);
    bias.connect(context.destination);
    const splitter = context.createChannelSplitter(2);
    context.destination.connect(splitter);
    const analysers = [0, 1].map(channel => {
      const analyser = new AnalyserNode(context, {fftSize: 32});
      splitter.connect(analyser, channel);
      return analyser;
    });
    source.start();
    bias.start();
    const rendered = await context.startRendering();
    for (const [channel, expected] of [0.375, -0.125].entries()) {
      const data = new Float32Array(32);
      analysers[channel].getFloatTimeDomainData(data);
      assert(data.every(sample => sample === expected), 'captured channel ' + channel);
      assert(rendered.getChannelData(channel).every(sample => sample === expected), 'rendered channel ' + channel);
    }
  });
  await check('realtime destination captures the configured mono mix', async () => {
    const context = new AudioContext();
    try {
      await context.suspend();
      const left = new ConstantSourceNode(context, {offset: 0.5});
      const stereo = context.createChannelMerger(2);
      left.connect(stereo, 0, 0);
      context.destination.channelCount = 1;
      stereo.connect(context.destination);
      const splitter = context.createChannelSplitter(2);
      const tap = context.createScriptProcessor(256, 1, 0);
      context.destination.connect(splitter).connect(tap, 0);
      const captured = new Promise(resolve => {
        tap.onaudioprocess = event => resolve(event.inputBuffer.getChannelData(0).slice());
      });
      left.start();
      await context.resume();
      const samples = await captured;
      assert(samples.length === 256 && samples.every(value => value === 0.25), 'stereo downmix before splitting');
    } finally { await context.close(); }
  });
  for (const factory of ['createChannelMerger', 'createChannelSplitter']) {
    for (const automaticPull of [false, true]) {
      await check(factory + '/active input/' + automaticPull, async () => {
        const context = new OfflineAudioContext(1, 32, 8000);
        const source = bufferSource(context, [1, 3]);
        const splitter = factory === 'createChannelSplitter';
        const node = context[factory](splitter ? 3 : 1), analyser = context.createAnalyser();
        source.connect(node);
        node.connect(analyser, splitter ? 1 : 0);
        if (!automaticPull) analyser.connect(context.destination);
        source.start();
        const rendered = await context.startRendering();
        const expected = automaticPull ? 0 : splitter ? 3 : 2;
        assert(rendered.getChannelData(0).every(sample => sample === expected), 'selected port renders the expected PCM');
        const bins = new Float32Array(analyser.frequencyBinCount); analyser.getFloatFrequencyData(bins);
        assert(bins.some(Number.isFinite), 'analyser receives signal on the selected port');
      });
    }
    await check(factory + '/future source is silence', async () => {
      const context = new OfflineAudioContext(1, 32, 8000), source = context.createOscillator(), node = context[factory](3);
      source.start(1); source.connect(node); node.connect(context.destination);
      const buffer = await context.startRendering();
      assert(buffer.getChannelData(0).every(value => value === 0), 'provable silence does not require processing');
    });
    await check(factory + '/unreachable node preserves existing graph', async () => {
      const context = new OfflineAudioContext(1, 32, 8000), source = context.createOscillator(), node = context[factory](3);
      source.connect(node); source.connect(context.destination); source.start();
      const buffer = await context.startRendering();
      assert(buffer.getChannelData(0).some(value => value !== 0), 'disconnected router does not block another graph');
    });
  }
  await check('merger/sum deduplicated connections on the selected input', async () => {
    const context = new OfflineAudioContext(4, 32, 8000);
    const source = bufferSource(context, [2, 6]), mono = bufferSource(context, [1]);
    const merger = context.createChannelMerger(4);
    source.connect(merger, 0, 1);
    source.connect(merger, 0, 3);
    source.connect(merger, 0, 3);
    mono.connect(merger, 0, 3);
    source.disconnect(merger, 0, 1);
    merger.connect(context.destination);
    source.start();
    mono.start();
    const rendered = await context.startRendering();
    for (let channel = 0; channel < 4; ++channel) {
      assert(rendered.getChannelData(channel).every(sample => sample === (channel === 3 ? 5 : 0)), 'merger channel ' + channel);
    }
  });
  await check('splitter/selective output disconnect', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const source = bufferSource(context, [1, 2]), splitter = context.createChannelSplitter(3);
    source.connect(splitter);
    for (let port = 0; port < 3; ++port) splitter.connect(context.destination, port);
    splitter.disconnect(0);
    source.start();
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(value => value === 2), 'remaining ports carry the second channel and silence');
  });
  await check('splitter/automatic pull survives another port removal', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const source = bufferSource(context, [1, 2]), splitter = context.createChannelSplitter(3), analyser = context.createAnalyser();
    source.connect(splitter);
    splitter.connect(analyser, 0);
    splitter.connect(analyser, 1);
    splitter.disconnect(analyser, 0);
    source.start();
    await context.startRendering();
    const bins = new Float32Array(analyser.frequencyBinCount);
    analyser.getFloatFrequencyData(bins);
    assert(bins.some(Number.isFinite), 'remaining port feeds the automatically pulled analyser');
  });
  await check('merger/channel count follows scheduled input activity', async () => {
    const quantum = 128;
    const context = new OfflineAudioContext(2, 3 * quantum, 8192);
    const constant = new ConstantSourceNode(context, {offset: 1});
    const scheduled = new ConstantSourceNode(context, {offset: 0});
    const merger = context.createChannelMerger(2), analyser = context.createAnalyser();
    analyser.channelInterpretation = 'discrete';
    constant.connect(analyser);
    scheduled.connect(merger, 0, 1);
    merger.connect(analyser).connect(context.destination);
    constant.start();
    scheduled.start(quantum / context.sampleRate);
    scheduled.stop(2 * quantum / context.sampleRate);
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(sample => sample === 1), 'constant stays in the first channel');
    assert(rendered.getChannelData(1).every((sample, frame) => sample === (frame < quantum || frame >= 2 * quantum ? 1 : 0)), 'the zero-valued source still makes the merger active');
  });
  await check('active channel routing through a worklet', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    await context.audioWorklet.addModule('data:text/javascript,registerProcessor("offline-pcm",class extends AudioWorkletProcessor { process(inputs, outputs) { outputs[0][0].set(inputs[0][0]); return true; } });');
    const worklet = new AudioWorkletNode(context, 'offline-pcm');
    const source = bufferSource(context, [1]), merger = context.createChannelMerger(1);
    const analyser = context.createAnalyser();
    source.connect(merger).connect(worklet).connect(analyser).connect(context.destination);
    source.start();
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(sample => sample === 1), 'the worklet forwards the selected channel');
    const bins = new Float32Array(analyser.frequencyBinCount);
    analyser.getFloatFrequencyData(bins);
    assert(bins.some(Number.isFinite), 'the analyser receives the forwarded worklet samples');
  });
  globalThis.__nodeReplacementResults = {rows, passed: rows.filter(row => row.pass).length, total: rows.length, failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
