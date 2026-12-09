(async () => {
  const rate = 8192, quantum = 64;
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const context = new OfflineAudioContext({sampleRate: rate, renderSizeHint: quantum});
  assert(context.length === null, 'the default length is unbounded');

  const input = new AudioBuffer({length: quantum, sampleRate: rate});
  input.getChannelData(0)[quantum - 1] = 1;
  const impulse = new AudioBuffer({length: 194, sampleRate: rate});
  impulse.getChannelData(0)[192] = 0.5;
  const source = new AudioBufferSourceNode(context, {buffer: input});
  const delay = new DelayNode(context, {delayTime: 69 / rate});
  const convolver = new ConvolverNode(context, {buffer: impulse, disableNormalization: true});
  source.connect(delay).connect(convolver).connect(context.destination);
  source.start();

  const pause = context.suspend(3 * quantum / rate);
  const promises = Array.from({length: 6}, (_, i) => context.startRendering(i % 2 ? quantum - 1 : null));
  await pause;
  assert(context.state === 'suspended' && context.currentTime === 3 * quantum / rate,
    'suspension at a chunk boundary leaves later chunks queued');
  await context.resume();
  const chunks = await Promise.all(promises);
  chunks.forEach((chunk, index) => {
    assert(chunk.length === quantum, 'each chunk occupies one quantum');
    chunk.getChannelData(0).forEach((value, frame) => {
      assert(Math.abs(value - (index * quantum + frame === 324 ? 0.5 : 0)) <= 1e-6,
        `delay and convolution history at frame ${index * quantum + frame}`);
    });
  });
  assert(context.state === 'running' && context.currentTime === 6 * quantum / rate,
    'an open-ended context retains its timeline after the queue drains');

  const future = context.suspend(8 * quantum / rate).then(() => 'resolved', error => error.name);
  await context.close();
  assert(context.state === 'closed' && await future === 'InvalidStateError', 'close settles pending suspension');
})()
