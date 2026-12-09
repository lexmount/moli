(async () => {
  const rows = [];
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const rate = 8192;
  const makeContext = (numberOfChannels, length) => new OfflineAudioContext({
    numberOfChannels, length, sampleRate: rate, renderSizeHint: 37,
  });
  const modes = ['none', '2x', '4x'];

  for (const oversample of modes) await check('DC, bypass and inactive paths/' + oversample, async () => {
    const context = makeContext(2, 74);
    const analyser = context.createAnalyser();
    analyser.fftSize = 32;
    const shaper = new WaveShaperNode(context, {curve: [-1, 2], oversample});
    shaper.connect(analyser);
    const disconnected = new WaveShaperNode(context, {curve: [1, 1], oversample});
    disconnected.connect(context.destination);
    disconnected.disconnect();
    const output = await context.startRendering();
    const history = new Float32Array(32);
    analyser.getFloatTimeDomainData(history);
    assert(history.every(sample => sample === 0.5), 'unconnected input shapes to exact DC under automatic pull');
    assert(output.getChannelData(0).every(sample => sample === 0), 'unreachable DC does not affect output');

    const direct = makeContext(2, 74);
    const nan = direct.createWaveShaper();
    nan.curve = Float32Array.of(NaN, NaN);
    nan.oversample = oversample;
    const bypass = new WaveShaperNode(direct, {oversample});
    const source = new ConstantSourceNode(direct, {offset: 3});
    const merger = direct.createChannelMerger(2);
    nan.connect(merger, 0, 0);
    source.connect(bypass).connect(merger, 0, 1);
    merger.connect(direct.destination);
    source.start();
    const buffer = await direct.startRendering();
    assert(buffer.getChannelData(0).every(Number.isNaN), 'typed non-finite curve samples propagate');
    assert(buffer.getChannelData(1).every(sample => sample === 3), 'null curves bypass clipping and resampling');
  });

  const renderImpulse = async (oversample, disconnect) => {
    const context = makeContext(2, 160);
    const source = context.createBufferSource();
    source.buffer = context.createBuffer(2, 160, rate);
    source.buffer.getChannelData(0)[36] = 0.25;
    source.buffer.getChannelData(1)[36] = -0.75;
    const shaper = new WaveShaperNode(context, {curve: [-0.5, 0, 0.75], oversample});
    source.connect(shaper).connect(context.destination);
    source.start();
    const pause = disconnect ? context.suspend(37 / rate) : undefined;
    const rendering = context.startRendering();
    if (pause) {
      await pause;
      source.disconnect(shaper);
      await context.resume();
    }
    return rendering;
  };
  for (const oversample of modes.slice(1)) await check('stereo oversampling history/' + oversample, async () => {
    const uninterrupted = await renderImpulse(oversample, false);
    const resumed = await renderImpulse(oversample, true);
    for (const channel of [0, 1]) {
      const expected = uninterrupted.getChannelData(channel);
      const actual = resumed.getChannelData(channel);
      assert(expected.slice(37).some(sample => Math.abs(sample) > 0.01), 'the filter has an audible tail');
      assert(actual.every((sample, frame) => sample === expected[frame]), 'disconnect and resume preserve each channel tail');
      assert(actual.slice(100).every(sample => sample === 0), 'oversampling has a finite tail');
    }
  });

  await check('clearing a curve while suspended', async () => {
    const context = makeContext(1, 74);
    const source = new ConstantSourceNode(context, {offset: 2});
    const shaper = new WaveShaperNode(context, {curve: [0.25, 0.25], oversample: '4x'});
    source.connect(shaper).connect(context.destination);
    source.start();
    const pause = context.suspend(37 / rate);
    const rendering = context.startRendering();
    await pause;
    shaper.curve = null;
    await context.resume();
    const output = (await rendering).getChannelData(0);
    assert(output.slice(0, 37).every(sample => sample === 0.25), 'constant curve gives constant output');
    assert(output.slice(37).every(sample => sample === 2), 'clearing bypasses processing immediately');
  });

  await check('oversampling attenuates folded harmonics', async () => {
    const measure = async oversample => {
      const context = makeContext(1, 1536);
      const source = context.createBufferSource();
      source.buffer = context.createBuffer(1, 1536, rate);
      const samples = source.buffer.getChannelData(0);
      for (let frame = 0; frame < samples.length; frame++) samples[frame] = Math.sin(2 * Math.PI * 3 / 8 * frame);
      const curve = Array.from({length: 129}, (_, index) => (index / 64 - 1) ** 2);
      source.connect(new WaveShaperNode(context, {curve, oversample})).connect(context.destination);
      source.start();
      const output = (await context.startRendering()).getChannelData(0).slice(256);
      let real = 0, imaginary = 0, mean = 0;
      for (let frame = 0; frame < output.length; frame++) {
        const sample = output[frame];
        real += sample * [1, 0, -1, 0][frame % 4];
        imaginary += sample * [0, 1, 0, -1][frame % 4];
        mean += sample;
      }
      assert(Math.abs(mean / output.length - 0.5) < 0.02, 'preserves the DC component of the shaped signal');
      return Math.hypot(real, imaginary);
    };
    const base = await measure('none');
    assert(base > 100, 'the second harmonic folds at the base rate');
    for (const mode of modes.slice(1)) assert(await measure(mode) < base / 20, mode + ' suppresses the fold');
  });

  globalThis.__nodeReplacementResults = {rows, failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
