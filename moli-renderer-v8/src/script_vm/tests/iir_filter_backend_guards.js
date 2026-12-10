(async () => {
  const rows = [];
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const rate = 8192, length = 256;
  const graph = () => {
    const context = new OfflineAudioContext(1, length, rate);
    const source = context.createOscillator();
    source.frequency.value = 128;
    source.start();
    source.stop(124 / rate);
    return {context, source};
  };

  const reference = graph();
  reference.source.connect(reference.context.destination);
  const input = (await reference.context.startRendering()).getChannelData(0);

  for (const automaticPull of [false, true]) await check('IIR/normalized recurrence/' + automaticPull, async () => {
    const {context, source} = graph(), analyser = context.createAnalyser();
    const tiny = Number.MIN_VALUE;
    const node = automaticPull ? context.createIIRFilter([2, 1], [2, -1]) :
      new IIRFilterNode(context, {feedforward: [2 * tiny, tiny], feedback: [2 * tiny, -tiny]});
    source.connect(node).connect(analyser);
    if (!automaticPull) analyser.connect(context.destination);
    const rendered = (await context.startRendering()).getChannelData(0);
    const history = new Float32Array(analyser.fftSize);
    analyser.getFloatTimeDomainData(history);
    let lastInput = 0, lastOutput = 0;
    for (let frame = 0; frame < length; frame++) {
      lastOutput = input[frame] + 0.5 * lastInput + 0.5 * lastOutput;
      lastInput = input[frame];
      const expected = Math.fround(lastOutput);
      assert(Math.abs(rendered[frame] - (automaticPull ? 0 : expected)) < 1e-6, 'destination frame ' + frame);
      assert(Math.abs(history[history.length - length + frame] - expected) < 1e-6, 'analyser frame ' + frame);
    }
    assert(history[history.length - length + 129] !== 0, 'feedback tail survives the quantum after the source stops');
  });

  await check('IIR/twentieth feedforward coefficient', async () => {
    const {context, source} = graph();
    const feedforward = new Float64Array(20);
    feedforward[19] = 2;
    source.connect(context.createIIRFilter(feedforward, [2])).connect(context.destination);
    const result = (await context.startRendering()).getChannelData(0);
    assert(result.every((sample, frame) => sample === (frame < 19 ? 0 : input[frame - 19])),
      'the twentieth tap processes history across quantum boundaries');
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
