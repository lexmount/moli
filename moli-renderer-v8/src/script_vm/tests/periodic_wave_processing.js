(async () => {
  const rows = [];
  const check = async (label, run) => {
    try { await run(); rows.push({label, pass: true}); }
    catch (error) { rows.push({label, pass: false, error: String(error)}); }
  };
  const rate = 8192;
  const assertSamples = (samples, expected, tolerance) => {
    for (let frame = 0; frame < samples.length; ++frame) {
      const sample = expected(frame);
      if (!(Math.abs(samples[frame] - sample) <= tolerance)) {
        throw Error(`frame ${frame}, expected ${sample}, got ${samples[frame]}`);
      }
    }
  };
  const angle = (frame, hz, sampleRate = rate) => 2 * Math.PI * frame * hz / sampleRate;

  await check('copied coefficients and fixed normalization when high harmonics are removed', async () => {
    const context = new OfflineAudioContext(1, 512, rate);
    const real = new Float32Array(10);
    real[0] = 100;
    real[1] = 2;
    real[9] = 3;
    const wave = context.createPeriodicWave(real, new Float32Array(real.length));
    real.fill(0);
    const source = context.createOscillator();
    source.setPeriodicWave(wave);
    source.frequency.value = 16;
    source.frequency.setValueAtTime(1300, 256 / rate);
    source.connect(context.destination);
    source.start();
    const samples = (await context.startRendering()).getChannelData(0);
    assertSamples(samples, frame => {
      if (frame < 256) {
        const phase = angle(frame, 16);
        return (2 * Math.cos(phase) + 3 * Math.cos(9 * phase)) / 5;
      }
      return 0.4 * Math.cos(angle(256, 16) + angle(frame - 256, 1300));
    }, 2e-6);
  });

  await check('spectrum with the 8192nd coefficient', async () => {
    const context = new OfflineAudioContext(1, 256, 48000);
    const real = new Float32Array(8192);
    real[8191] = 1;
    const wave = new PeriodicWave(context, {real, disableNormalization: true});
    const source = new OscillatorNode(context, {frequency: 1, periodicWave: wave});
    source.connect(context.destination);
    source.start();
    const samples = (await context.startRendering()).getChannelData(0);
    assertSamples(samples, frame => Math.cos(angle(frame, 8191, context.sampleRate)), 2e-4);
  });

  await check('normalization handles zero and full-scale coefficients', async () => {
    const context = new OfflineAudioContext(2, 128, rate);
    const maximum = Math.fround(3.402823466e38);
    const merger = new ChannelMergerNode(context, {numberOfInputs: 2});
    const zero = new PeriodicWave(context, {imag: [50, 0]});
    const large = new PeriodicWave(context, {real: [0, maximum, maximum]});
    [zero, large].forEach((periodicWave, channel) => {
      const source = new OscillatorNode(context, {frequency: 16, periodicWave});
      source.connect(merger, 0, channel);
      source.start();
    });
    merger.connect(context.destination);
    const output = await context.startRendering();
    assertSamples(output.getChannelData(0), () => 0, 0);
    assertSamples(output.getChannelData(1), frame =>
      (Math.cos(angle(frame, 16)) + Math.cos(angle(frame, 32))) / 2, 1e-6);
  });

  await check('phase survives disconnection and switching wavetable size at a suspension', async () => {
    const context = new OfflineAudioContext(1, 384, rate);
    const frequency = 31;
    const source = new OscillatorNode(context, {frequency, periodicWave: new PeriodicWave(context)});
    source.connect(context.destination);
    source.start();
    const disconnect = context.suspend(128 / rate);
    const reconnect = context.suspend(256 / rate);
    const result = context.startRendering();
    await disconnect;
    source.disconnect();
    await context.resume();
    await reconnect;
    const real = new Float32Array(8192);
    real[1] = 0.5;
    real[8191] = 2;
    source.setPeriodicWave(new PeriodicWave(context, {real, disableNormalization: true}));
    source.connect(context.destination);
    await context.resume();
    assertSamples((await result).getChannelData(0), frame => {
      if (frame < 128) return Math.sin(angle(frame, frequency));
      if (frame < 256) return 0;
      return 0.5 * Math.cos(angle(frame, frequency));
    }, 1e-6);
  });

  await check('automatic analyser pull renders a custom oscillator', async () => {
    const context = new OfflineAudioContext(1, 128, rate);
    const periodicWave = new PeriodicWave(context, {real: [0, 1]});
    const source = new OscillatorNode(context, {frequency: 128, periodicWave});
    const analyser = context.createAnalyser();
    analyser.fftSize = 128;
    source.connect(analyser);
    source.start();
    assertSamples((await context.startRendering()).getChannelData(0), () => 0, 0);
    const samples = new Float32Array(analyser.fftSize);
    analyser.getFloatTimeDomainData(samples);
    assertSamples(samples, frame => Math.cos(angle(frame, 128)), 1e-6);
  });

  await check('inactive or unreachable custom oscillators preserve silence', async () => {
    for (const mode of ['unstarted', 'future', 'stopped', 'unreachable']) {
      const context = new OfflineAudioContext(1, 16, rate);
      const source = new OscillatorNode(context, {periodicWave: new PeriodicWave(context)});
      source.connect(context.destination);
      if (mode === 'future') source.start(1);
      if (mode === 'stopped') { source.start(); source.stop(0); }
      if (mode === 'unreachable') { source.start(); source.disconnect(); }
      assertSamples((await context.startRendering()).getChannelData(0), () => 0, 0);
    }
  });
  globalThis.__nodeReplacementResults = {failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
