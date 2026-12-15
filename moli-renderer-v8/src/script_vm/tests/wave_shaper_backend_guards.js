(async () => {
  const rows = [];
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const rejected = async context => {
    const rendering = context.startRendering();
    assert(rendering instanceof Promise, 'startRendering returns a Promise');
    let failure; try { await rendering; } catch (error) { failure = error; }
    assert(failure instanceof DOMException && failure.name === 'NotSupportedError', 'unsupported processing or DC generation cannot pretend to render');
    assert(context.state === 'suspended', 'failure does not commit rendering state');
  };
  for (const curve of [[1, 1], [-1, 1, 1], [-1, 2], [NaN, NaN]]) {
    for (const automaticPull of [false, true]) await check('WaveShaper/DC/' + String(curve) + '/' + automaticPull, async () => {
      const context = new OfflineAudioContext(1, 16, 44100), node = context.createWaveShaper(), analyser = context.createAnalyser();
      node.curve = new Float32Array(curve); node.connect(analyser);
      if (!automaticPull) analyser.connect(context.destination);
      node.__moliAudioNodeNeedsGenerationBackend = false;
      const middle = Math.floor(curve.length / 2);
      const expected = curve.length % 2 ? curve[middle] : (curve[middle - 1] + curve[middle]) / 2;
      const buffer = await context.startRendering();
      assert(buffer.length === 16 && buffer.getChannelData(0).every(value =>
        automaticPull ? value === 0 : Object.is(value, expected)), 'only output-connected DC reaches the destination');
    });
  }
  await check('WaveShaper/zero-centered inactive node', async () => {
    const context = new OfflineAudioContext(1, 16, 44100), node = new WaveShaperNode(context, {curve: [-1, 0, 1]});
    node.connect(context.destination);
    assert((await context.startRendering()).getChannelData(0).every(value => value === 0), 'provable silence needs no DSP');
  });
  await check('WaveShaper/active processing and retry', async () => {
    const context = new OfflineAudioContext(1, 16, 44100), source = context.createOscillator(), node = new WaveShaperNode(context, {curve: [-1, 0, 1]});
    const unsupported = context.createConvolver();
    unsupported.buffer = context.createBuffer(1, 1, context.sampleRate);
    source.connect(node).connect(unsupported).connect(context.destination); source.start();
    await rejected(context);
    node.disconnect();
    node.connect(context.destination);
    assert((await context.startRendering()).getChannelData(0).some(value => value !== 0), 'failed processing leaves the retained WaveShaper graph available for retry');
  });
  for (const oversample of ['none', '2x', '4x']) await check('WaveShaper/curve/' + oversample, async () => {
    const context = new OfflineAudioContext(1, 512, 8192);
    const node = new WaveShaperNode(context, {curve: [0.25, 0.25], oversample});
    node.connect(context.destination);
    const samples = (await context.startRendering()).getChannelData(0);
    assert(samples.every(sample => Math.abs(sample - 0.25) < 1e-6), 'oversampling preserves a constant curve response');
  });
  await check('WaveShaper/disconnected DC generator', async () => {
    const context = new OfflineAudioContext(1, 16, 44100), node = new WaveShaperNode(context, {curve: [1, 1]});
    node.connect(context.destination); node.disconnect();
    assert((await context.startRendering()).getChannelData(0).every(value => value === 0), 'unreachable generator does not block silence');
  });
  globalThis.__nodeReplacementResults = {rows, passed:rows.filter(row => row.pass).length, total:rows.length, failures:rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
