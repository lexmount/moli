(async () => {
  const rows = [];
  const check = async (name, callback) => {
    try { await callback(); rows.push({name, pass: true}); }
    catch (error) { rows.push({name, pass: false, message: String(error)}); }
  };
  const rate = 8192;
  const length = 512;
  const create = channels => {
    const context = new OfflineAudioContext(channels, length, rate);
    const oscillator = new OscillatorNode(context, {frequency: 512});
    oscillator.start();
    return {context, oscillator};
  };
  await check('stereo response with a later FFT partition', async () => {
    const reference = create(1);
    reference.oscillator.connect(reference.context.destination);
    const expected = (await reference.context.startRendering()).getChannelData(0);

    const graph = create(2);
    const response = graph.context.createBuffer(2, 193, rate);
    response.getChannelData(0)[0] = 1;
    response.getChannelData(0)[112] = 0.25;
    response.getChannelData(1)[49] = -0.5;
    const node = new ConvolverNode(graph.context, {buffer: response, disableNormalization: true});
    response.getChannelData(0).fill(200);
    graph.oscillator.connect(node).connect(graph.context.destination);
    const output = await graph.context.startRendering();
    const left = output.getChannelData(0), right = output.getChannelData(1);
    for (let frame = 0; frame < length; frame++) {
      const expectedLeft = expected[frame] + 0.25 * (expected[frame - 112] ?? 0);
      const expectedRight = -0.5 * (expected[frame - 49] ?? 0);
      if (Math.abs(left[frame] - expectedLeft) > 1e-6 ||
          Math.abs(right[frame] - expectedRight) > 1e-6) throw Error('convolution at ' + frame);
    }
  });
  await check('a missing response produces silence', async () => {
    const {context, oscillator} = create(1);
    oscillator.connect(context.createConvolver()).connect(context.destination);
    const rendered = await context.startRendering();
    if (rendered.getChannelData(0).some(sample => sample !== 0)) throw Error('expected silence');
  });
  globalThis.__nodeReplacementResults = {rows, passed: rows.filter(row => row.pass).length,
    total: rows.length, failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
