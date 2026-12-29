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
