(async () => {
  const rows = [];
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const constant = (context, value) => new WaveShaperNode(context, {curve: Float32Array.of(value, value)});
  const signal = (context, values) => {
    if (values.length === 1) return constant(context, values[0]);
    const merger = context.createChannelMerger(values.length);
    values.forEach((value, port) => constant(context, value).connect(merger, 0, port));
    return merger;
  };
  for (const factory of ['createChannelMerger', 'createChannelSplitter']) {
    for (const automaticPull of [false, true]) {
      await check(factory + '/active input/' + automaticPull, async () => {
        const context = new OfflineAudioContext(1, 32, 8000);
        const source = signal(context, [1, 3]);
        const splitter = factory === 'createChannelSplitter';
        const node = context[factory](splitter ? 3 : 1), analyser = context.createAnalyser();
        source.connect(node);
        node.connect(analyser, splitter ? 1 : 0);
        if (!automaticPull) analyser.connect(context.destination);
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
    const source = signal(context, [2, 6]), mono = signal(context, [1]);
    const merger = context.createChannelMerger(4);
    source.connect(merger, 0, 1);
    source.connect(merger, 0, 3);
    source.connect(merger, 0, 3);
    mono.connect(merger, 0, 3);
    source.disconnect(merger, 0, 1);
    merger.connect(context.destination);
    const rendered = await context.startRendering();
    for (let channel = 0; channel < 4; ++channel) {
      assert(rendered.getChannelData(channel).every(sample => sample === (channel === 3 ? 5 : 0)), 'merger channel ' + channel);
    }
  });
  await check('splitter/selective output disconnect', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const source = signal(context, [1, 2]), splitter = context.createChannelSplitter(3);
    source.connect(splitter);
    for (let port = 0; port < 3; ++port) splitter.connect(context.destination, port);
    splitter.disconnect(0);
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(value => value === 2), 'remaining ports carry the second channel and silence');
  });
  await check('splitter/automatic pull survives another port removal', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const source = signal(context, [1, 2]), splitter = context.createChannelSplitter(3), analyser = context.createAnalyser();
    source.connect(splitter);
    splitter.connect(analyser, 0);
    splitter.connect(analyser, 1);
    splitter.disconnect(analyser, 0);
    await context.startRendering();
    const bins = new Float32Array(analyser.frequencyBinCount);
    analyser.getFloatFrequencyData(bins);
    assert(bins.some(Number.isFinite), 'remaining port feeds the automatically pulled analyser');
  });
  await check('splitter/selects native AudioBufferSource channels', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const buffer = context.createBuffer(2, 32, 8000);
    buffer.getChannelData(0).fill(0.25);
    buffer.getChannelData(1).fill(0.75);
    const source = new AudioBufferSourceNode(context, {buffer});
    const splitter = context.createChannelSplitter(2);
    source.connect(splitter);
    splitter.connect(context.destination, 1);
    source.start();
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(sample => sample === 0.75), 'native buffer width reaches the splitter');
  });
  for (const kind of ['oscillator', 'buffer']) await check('merger/channel count follows scheduled ' + kind + ' activity', async () => {
    const quantum = 128;
    const context = new OfflineAudioContext(2, 3 * quantum, 8192);
    const steady = constant(context, 1);
    const scheduled = kind === 'oscillator' ? new OscillatorNode(context, {frequency: 0})
      : new AudioBufferSourceNode(context, {buffer: context.createBuffer(1, quantum, context.sampleRate)});
    const merger = context.createChannelMerger(2), analyser = context.createAnalyser();
    analyser.channelInterpretation = 'discrete';
    steady.connect(analyser);
    scheduled.connect(merger, 0, 1);
    merger.connect(analyser).connect(context.destination);
    scheduled.start(quantum / context.sampleRate);
    scheduled.stop(2 * quantum / context.sampleRate);
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every(sample => sample === 1), 'constant stays in the first channel');
    assert(rendered.getChannelData(1).every((sample, frame) => sample === (frame < quantum || frame >= 2 * quantum ? 1 : 0)), 'the zero-valued source still makes the merger active');
  });
  await check('active channel routing still rejects unsupported downstream nodes', async () => {
    const context = new OfflineAudioContext(1, 32, 8000);
    const source = context.createOscillator(), merger = context.createChannelMerger(1);
    source.start();
    const unsupported = context.createDelay(), analyser = context.createAnalyser();
    source.connect(merger).connect(unsupported).connect(analyser).connect(context.destination);
    let error; try { await context.startRendering(); } catch (value) { error = value; }
    assert(error instanceof DOMException && error.name === 'NotSupportedError', 'unsupported node rejects active input');
    assert(context.state === 'suspended', 'failure preserves the rendering state');
    const bins = new Float32Array(analyser.frequencyBinCount);
    analyser.getFloatFrequencyData(bins);
    assert(bins.every(sample => sample === -Infinity), 'failure preserves analyser snapshots');
  });
  globalThis.__nodeReplacementResults = {rows, passed: rows.filter(row => row.pass).length, total: rows.length, failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
