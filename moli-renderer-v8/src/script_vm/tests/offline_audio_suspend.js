(async () => {
  const rate = 8192;
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const rejection = promise => promise.then(() => 'resolved', error => error.name);
  const context = new OfflineAudioContext({sampleRate: rate, length: 388, renderSizeHint: 129});
  const gain = new GainNode(context);
  const first = new ConstantSourceNode(context);
  first.connect(gain).connect(context.destination);
  first.start();
  const states = [];
  context.onstatechange = () => states.push(context.state);
  assert(await rejection(context.resume()) === 'InvalidStateError', 'resume before rendering');
  assert(await rejection(context.suspend(-1)) === 'InvalidStateError', 'negative suspension time');
  assert(await rejection(context.suspend(Infinity)) === 'TypeError', 'non-finite suspension time');
  const later = context.suspend(258 / rate);
  const earlier = context.suspend(1 / rate);
  assert(await rejection(context.suspend(128 / rate)) === 'InvalidStateError', 'duplicate quantum');
  const completion = context.startRendering();
  assert(context.state === 'running', 'render has started');
  await context.resume();
  await earlier;
  assert(context.state === 'suspended' && context.currentTime === 129 / rate, 'first quantum boundary');
  assert(await rejection(context.startRendering()) === 'InvalidStateError', 'duplicate render');
  gain.gain.value = 0.5;
  const second = new ConstantSourceNode(context, {offset: 0.25});
  second.connect(context.destination);
  second.start(0);
  await context.resume();
  await later;
  assert(context.currentTime === 258 / rate, 'second quantum boundary');
  assert(await rejection(context.suspend(129 / rate)) === 'InvalidStateError', 'past quantum');
  first.disconnect();
  await context.resume();
  const buffer = await completion;
  assert(buffer.getChannelData(0).every((sample, frame) =>
    sample === (frame < 129 ? 1 : frame < 258 ? 0.75 : 0.25)), 'graph edits affect only subsequent PCM');
  assert(context.currentTime === 516 / rate && context.state === 'closed', 'clock includes the final partial quantum');
  assert(states.join() === 'running,suspended,running,suspended,running,closed', 'state transitions');

  async function render(withPause) {
    const context = new OfflineAudioContext(1, 1024, rate);
    const samples = new AudioBuffer({length: 333, sampleRate: rate});
    samples.getChannelData(0).set(Array.from({length: 333}, (_, i) => (i % 17) / 17));
    const source = new AudioBufferSourceNode(context, {buffer: samples});
    const oscillator = new OscillatorNode(context, {frequency: 355});
    const delay = new DelayNode(context, {delayTime: 256 / rate});
    const feedback = new GainNode(context, {gain: 0.25});
    const compressor = context.createDynamicsCompressor();
    const filter = new BiquadFilterNode(context, {frequency: 1800, Q: 3});
    const analyser = context.createAnalyser();
    source.connect(delay).connect(compressor);
    delay.connect(feedback).connect(delay);
    oscillator.connect(compressor).connect(filter).connect(analyser).connect(context.destination);
    filter.frequency.linearRampToValueAtTime(900, 512 / rate);
    source.start();
    oscillator.start(0.5 / rate);
    const suspended = withPause ? context.suspend(128 / rate) : null;
    const rendering = context.startRendering();
    if (suspended) {
      await suspended;
      await context.resume();
    }
    const output = (await rendering).getChannelData(0);
    const history = new Float32Array(analyser.fftSize);
    analyser.getFloatTimeDomainData(history);
    return {output, history};
  }
  const uninterrupted = await render(false);
  const resumed = await render(true);
  for (const key of ['output', 'history']) {
    assert(resumed[key].every((sample, frame) => sample === uninterrupted[key][frame]), `continuous ${key}`);
  }

  async function renderFilterTail(reset) {
    const tail = new OfflineAudioContext(2, 1024, rate);
    const pulse = new AudioBuffer({length: 128, numberOfChannels: 2, sampleRate: rate});
    pulse.getChannelData(1)[127] = 1;
    const stereo = new AudioBufferSourceNode(tail, {buffer: pulse});
    const filter = new BiquadFilterNode(tail, {frequency: 350});
    stereo.connect(filter).connect(tail.destination);
    stereo.start();
    const beforeTail = tail.suspend(128 / rate);
    const tailResult = tail.startRendering();
    await beforeTail;
    stereo.disconnect();
    if (reset) filter.type = 'highpass';
    filter.type = 'lowpass';
    await tail.resume();
    return tailResult;
  }
  const tailBuffer = await renderFilterTail(false);
  assert(tailBuffer.getChannelData(0).every(sample => sample === 0), 'stereo filter tail does not leak into the other channel');
  assert(Math.abs(tailBuffer.getChannelData(1)[128]) > 0.01, 'filter history survives disconnection at a pause');
  const resetTail = await renderFilterTail(true);
  assert(resetTail.getChannelData(1).subarray(128).every(sample => sample === 0), 'an actual filter type change resets the history');

  const failing = new OfflineAudioContext(1, 512, rate);
  const source = new ConstantSourceNode(failing);
  source.connect(failing.destination);
  source.start();
  const suspended = failing.suspend(128 / rate);
  const laterResult = rejection(failing.suspend(384 / rate));
  const renderResult = rejection(failing.startRendering());
  await suspended;
  await failing.audioWorklet.addModule('data:text/javascript,registerProcessor("offline-pcm",class extends AudioWorkletProcessor {});');
  const worklet = new AudioWorkletNode(failing, 'offline-pcm');
  source.connect(worklet).connect(failing.destination);
  assert(await rejection(failing.resume()) === 'NotSupportedError', 'resume reports an unsupported graph');
  assert(await renderResult === 'NotSupportedError' && await laterResult === 'NotSupportedError', 'pending promises settle after failure');
  assert(failing.state === 'closed', 'failed continuation closes the context');
})()
