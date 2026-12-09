(async () => {
  const rows = [];
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  for (const rate of ['a-rate', 'k-rate']) {
    await check('GainNode/automation/' + rate, async () => {
      const context = new OfflineAudioContext(2, 384, 8192);
      const buffer = context.createBuffer(2, context.length, context.sampleRate);
      const levels = [0.5, -0.25];
      levels.forEach((value, channel) => buffer.getChannelData(channel).fill(value));
      const source = new AudioBufferSourceNode(context, {buffer});
      const node = new GainNode(context, {gain: 0.5});
      node.gain.automationRate = rate;
      node.gain.setValueAtTime(-1, 144 / context.sampleRate);
      node.gain.linearRampToValueAtTime(1, 208 / context.sampleRate);
      source.connect(node).connect(context.destination);
      source.start();
      const rendered = await context.startRendering();
      for (let channel = 0; channel < levels.length; ++channel) {
        assert(rendered.getChannelData(channel).every((sample, frame) => {
          const time = rate === 'k-rate' ? Math.floor(frame / 128) * 128 : frame;
          const gain = time < 144 ? 0.5 : time < 208 ? -1 + (time - 144) / 32 : 1;
          return sample === levels[channel] * gain;
        }), 'gain follows the timeline on channel ' + channel);
      }
      assert(node.gain.value === 1, 'completion publishes the rendered gain');
    });
  }
  await check('GainNode/inactive output has one channel', async () => {
    const context = new OfflineAudioContext(2, 384, 8192);
    const scheduled = new ConstantSourceNode(context, {offset: 0.5});
    const constant = new ConstantSourceNode(context, {offset: 0.25});
    const gain = new GainNode(context, {channelCount: 2, channelCountMode: 'explicit'});
    const analyser = context.createAnalyser();
    analyser.channelInterpretation = 'discrete';
    scheduled.connect(gain).connect(analyser).connect(context.destination);
    constant.connect(analyser);
    scheduled.start(128 / context.sampleRate);
    scheduled.stop(256 / context.sampleRate);
    constant.start();
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(1).every((sample, frame) => sample ===
      (frame >= 128 && frame < 256 ? 0.5 : 0.25)), 'gain contributes two channels only while its input plays');
  });
  const center = Math.fround(Math.SQRT1_2);
  for (const {name, levels, options, expected} of [
    {name: 'mono', levels: [0.5], options: {}, expected: [[0.5, 0.5 * center, 0], [0, 0.5 * center, 0.5]]},
    {name: 'stereo', levels: [0.25, 0.5], options: {}, expected: [[0.75, 0.25, 0], [0, 0.5, 0.75]]},
    {
      name: 'stereo downmixed to mono', levels: [0.25, 0.5],
      options: {channelCount: 1, channelCountMode: 'explicit'},
      expected: [[0.375, 0.375 * center, 0], [0, 0.375 * center, 0.375]],
    },
  ]) {
    await check('StereoPannerNode/automation/' + name, async () => {
      const context = new OfflineAudioContext(2, 384, 8192);
      const buffer = context.createBuffer(levels.length, context.length, context.sampleRate);
      levels.forEach((value, channel) => buffer.getChannelData(channel).fill(value));
      const source = new AudioBufferSourceNode(context, {buffer});
      const node = new StereoPannerNode(context, {...options, pan: -1});
      node.pan.setValueAtTime(0, 128 / context.sampleRate);
      node.pan.setValueAtTime(1, 256 / context.sampleRate);
      source.connect(node).connect(context.destination);
      source.start();
      const rendered = await context.startRendering();
      expected.forEach((levels, channel) => {
        assert(rendered.getChannelData(channel).every((sample, frame) =>
          sample === Math.fround(levels[Math.floor(frame / 128)])), 'pan follows the timeline on channel ' + channel);
      });
      assert(node.pan.value === 1, 'completion publishes the rendered pan');
    });
  }
  await check('DelayNode/fractional delay and tail', async () => {
    const context = new OfflineAudioContext(2, 128, 8192);
    const buffer = context.createBuffer(2, 1, context.sampleRate);
    buffer.getChannelData(0)[0] = 0.25;
    buffer.getChannelData(1)[0] = 0.75;
    const source = new AudioBufferSourceNode(context, {buffer});
    const delay = new DelayNode(context, {delayTime: 2.5 / context.sampleRate});
    source.connect(delay).connect(context.destination);
    source.start();
    const rendered = await context.startRendering();
    [0.125, 0.375].forEach((peak, channel) => {
      assert(rendered.getChannelData(channel).every((sample, frame) =>
        sample === (frame === 2 || frame === 3 ? peak : 0)), 'fractional delay on channel ' + channel);
    });
  });
  await check('DelayNode/feedback uses the context render quantum', async () => {
    const context = new OfflineAudioContext({numberOfChannels: 1, length: 768, sampleRate: 8192, renderSizeHint: 256});
    const buffer = context.createBuffer(1, 1, context.sampleRate);
    buffer.getChannelData(0)[0] = 1;
    const source = new AudioBufferSourceNode(context, {buffer});
    const delay = new DelayNode(context, {delayTime: 1 / context.sampleRate});
    const gain = new GainNode(context, {gain: 0.5});
    source.connect(gain).connect(delay).connect(gain).connect(context.destination);
    source.start();
    const rendered = await context.startRendering();
    assert(rendered.getChannelData(0).every((sample, frame) =>
      sample === (frame % 256 === 0 ? 0.5 ** (frame / 256 + 1) : 0)), 'one echo per 256-frame quantum');
  });
  for (const automaticPull of [false, true]) {
    await check('worklet/failed process is silent/' + automaticPull, async () => {
      const context = new OfflineAudioContext(1, 32, 8000);
      await context.audioWorklet.addModule('data:text/javascript,registerProcessor("offline-pcm",class extends AudioWorkletProcessor { process(inputs, outputs) { outputs[0][0].fill(1); throw Error("process failed"); } });');
      const worklet = new AudioWorkletNode(context, 'offline-pcm');
      const source = context.createOscillator();
      const gain = context.createGain();
      const analyser = context.createAnalyser();
      source.connect(gain).connect(worklet).connect(analyser);
      if (!automaticPull) analyser.connect(context.destination);
      const failures = [];
      worklet.onprocessorerror = event => failures.push(event);
      source.start();
      const rendered = await context.startRendering();
      assert(failures.length === 1 && failures[0] instanceof ErrorEvent && failures[0].message.includes('process failed'), 'the failure reaches the worklet');
      assert(rendered.getChannelData(0).every(value => value === 0), 'failed worklet contributes silence');
      const bins = new Float32Array(analyser.frequencyBinCount); analyser.getFloatFrequencyData(bins);
      assert(bins.every(value => value === -Infinity), 'the analyser receives silence after the processor throws');
    });
  }
  for (const factory of ['createDelay', 'createStereoPanner']) {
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
