(async () => {
  const rows = [];
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  for (const automaticPull of [false, true]) await check('IIR/active processing/' + automaticPull, async () => {
    const context = new OfflineAudioContext(1, 16, 8192);
    const node = automaticPull ? context.createIIRFilter([2, 1], [2, -1]) :
      new IIRFilterNode(context, {feedforward: [2, 1], feedback: [2, -1]});
    const analyser = context.createAnalyser();
    const buffer = context.createBuffer(1, 1, context.sampleRate);
    buffer.getChannelData(0)[0] = 1;
    const source = new AudioBufferSourceNode(context, {buffer});
    source.connect(node).connect(analyser); source.start();
    if (!automaticPull) analyser.connect(context.destination);
    const result = await context.startRendering();
    const expected = frame => frame === 0 ? 1 : 2 ** (1 - frame);
    assert(result.getChannelData(0).every((sample, frame) => sample === (automaticPull ? 0 : expected(frame))), 'normalized impulse response at the destination');
    const history = new Float32Array(analyser.fftSize);
    analyser.getFloatTimeDomainData(history);
    assert(history.slice(-128, -112).every((sample, frame) => sample === expected(frame)), 'analyser receives filtered input in both pull modes');
  });
  await check('IIR/maximum order and subnormal input across a pause', async () => {
    const context = new OfflineAudioContext(2, 256, 8192);
    const buffer = context.createBuffer(2, 128, context.sampleRate);
    buffer.getChannelData(1)[127] = 2 ** (-130);
    const source = new AudioBufferSourceNode(context, {buffer});
    const feedforward = new Float64Array(20);
    feedforward[19] = 2 ** 130;
    const filter = context.createIIRFilter(feedforward, [1]);
    source.connect(filter).connect(context.destination);
    source.start();
    const suspended = context.suspend(128 / context.sampleRate);
    const rendering = context.startRendering();
    await suspended;
    source.disconnect();
    await context.resume();
    const result = await rendering;
    assert(result.getChannelData(0).every(sample => sample === 0), 'IIR channel histories stay independent');
    assert(result.getChannelData(1).every((sample, frame) => sample === (frame === 146 ? 1 : 0)), 'the twentieth tap can amplify a subnormal sample from before the pause');
  });
  await check('IIR/feedback history across a pause', async () => {
    const context = new OfflineAudioContext(1, 160, 8192);
    const buffer = context.createBuffer(1, 128, context.sampleRate);
    buffer.getChannelData(0)[127] = 1;
    const source = new AudioBufferSourceNode(context, {buffer});
    const tiny = Number.MIN_VALUE;
    const filter = context.createIIRFilter([tiny], [tiny * 2, -tiny]);
    source.connect(filter).connect(context.destination);
    source.start();
    const suspended = context.suspend(128 / context.sampleRate);
    const rendering = context.startRendering();
    await suspended;
    source.disconnect();
    await context.resume();
    const result = await rendering;
    assert(result.getChannelData(0).every((sample, frame) => sample === (frame >= 127 ? 2 ** (126 - frame) : 0)), 'feedback normalization and tail continue after the source disconnects');
  });
  await check('IIR/disconnected filter does not block silence', async () => {
    const context = new OfflineAudioContext(1, 16, 44100), node = new IIRFilterNode(context, {feedforward: [1], feedback: [1, -.5]});
    assert((await context.startRendering()).getChannelData(0).every(value => value === 0), 'unreachable filter is silent');
  });
  await check('IIR/inactive connected graph is silent', async () => {
    const context = new OfflineAudioContext(1, 16, 44100), source = context.createOscillator(), node = new IIRFilterNode(context, {feedforward: [1], feedback: [1, -.5]});
    source.start(1); source.connect(node).connect(context.destination);
    assert((await context.startRendering()).getChannelData(0).every(value => value === 0), 'future source is provably silent');
  });
  globalThis.__nodeReplacementResults = {rows, passed:rows.filter(row => row.pass).length, total:rows.length, failures:rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
