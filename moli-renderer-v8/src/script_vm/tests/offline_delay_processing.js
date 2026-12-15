(async () => {
  const rows = [];
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  for (const factory of ['createDelay']) {
    for (const automaticPull of [false, true]) {
      await check(factory + '/fractional and automated delay/' + automaticPull, async () => {
        const rate = 8192, frames = 256, frequency = 128;
        const context = new OfflineAudioContext(1, frames, rate);
        const source = new OscillatorNode(context, {frequency}), delay = context.createDelay(), analyser = context.createAnalyser();
        analyser.fftSize = frames;
        delay.delayTime.value = 16.5 / rate;
        delay.delayTime.setValueAtTime(2 / rate, 128 / rate);
        source.connect(delay).connect(analyser);
        if (!automaticPull) analyser.connect(context.destination);
        source.start();
        const rendered = (await context.startRendering()).getChannelData(0);
        const observed = new Float32Array(frames);
        analyser.getFloatTimeDomainData(observed);
        const input = frame => frame >= 0 ? Math.sin(2 * Math.PI * frequency * frame / rate) : 0;
        for (let frame = 0; frame < frames; ++frame) {
          const expected = frame < 128 ? (input(frame - 16) + input(frame - 17)) / 2 : input(frame - 2);
          assert(Math.abs(observed[frame] - expected) < 1e-6, 'delayed frame ' + frame);
          assert(Math.abs(rendered[frame] - (automaticPull ? 0 : expected)) < 1e-6, 'destination frame ' + frame);
        }
        assert(delay.delayTime.value === 2 / rate, 'last scheduled delay time');
      });
    }
    await check(factory + '/inactive input is silence', async () => {
      const context = new OfflineAudioContext(1, 32, 8000), node = context[factory](), source = context.createOscillator();
      source.start(1); source.connect(node); node.connect(context.destination);
      const buffer = await context.startRendering();
      assert(buffer.getChannelData(0).every(value => value === 0), 'provable silence does not need DSP');
    });
    await check(factory + '/disconnected processor does not affect another graph', async () => {
      const context = new OfflineAudioContext(1, 32, 8000), node = context[factory](), source = context.createOscillator();
      source.connect(node); source.connect(context.destination); source.start();
      const buffer = await context.startRendering();
      assert(buffer.getChannelData(0).some(value => value !== 0), 'preserve the existing oscillator path outside the new node');
    });
  }
  globalThis.__nodeReplacementResults = {rows, passed: rows.filter(row => row.pass).length, total: rows.length, failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
