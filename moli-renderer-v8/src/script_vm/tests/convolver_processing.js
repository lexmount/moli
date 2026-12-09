(async () => {
  const rows = [];
  const check = async (label, run) => {
    try { await run(); rows.push({label, pass: true}); }
    catch (error) { rows.push({label, pass: false, error: String(error)}); }
  };
  const rate = 8192;
  const audioBuffer = (channels, sampleRate = rate) => {
    const buffer = new AudioBuffer({numberOfChannels: channels.length, length: channels[0].length, sampleRate});
    channels.forEach((samples, channel) => buffer.getChannelData(channel).set(samples));
    return buffer;
  };
  const assertSamples = (buffer, channel, expected, tolerance = 0) => {
    const actual = buffer.getChannelData(channel);
    for (let frame = 0; frame < actual.length; ++frame) {
      const sample = expected[frame] ?? 0;
      if (!(Math.abs(actual[frame] - sample) <= tolerance)) {
        throw Error(`channel ${channel}, frame ${frame}, expected ${sample}, got ${actual[frame]}`);
      }
    }
  };

  const matrix = [
    {inputs: [[1]], impulse: [[1, 2]], expected: [[1, 2], []]},
    {inputs: [[1], [2]], impulse: [[1, 2]], expected: [[1, 2], [2, 4]]},
    {inputs: [[1]], impulse: [[1, 2], [3, 4]], expected: [[1, 2], [3, 4]]},
    {inputs: [[1], [2]], impulse: [[1, 2], [3, 4]], expected: [[1, 2], [6, 8]]},
    {inputs: [[1]], impulse: [[1, 2], [3, 4], [5, 6], [7, 8]], expected: [[6, 8], [10, 12]]},
    {inputs: [[1], [2]], impulse: [[1, 2], [3, 4], [5, 6], [7, 8]], expected: [[11, 14], [17, 20]]},
  ];
  for (const {inputs, impulse, expected} of matrix) {
    await check(`${inputs.length} input and ${impulse.length} response channels`, async () => {
      const context = new OfflineAudioContext(2, 128, rate);
      context.destination.channelInterpretation = 'discrete';
      const response = audioBuffer(impulse);
      const source = new AudioBufferSourceNode(context, {buffer: audioBuffer(inputs)});
      const convolver = new ConvolverNode(context, {buffer: response, disableNormalization: true});
      response.getChannelData(0).fill(-10);
      source.connect(convolver).connect(context.destination);
      source.start();
      const output = await context.startRendering();
      expected.forEach((samples, channel) => assertSamples(output, channel, samples));
    });
  }

  await check('normalization is captured when the buffer is assigned', async () => {
    const context = new OfflineAudioContext(2, 128, 22050);
    const impulse = audioBuffer([[1], [1], [1], [1]], context.sampleRate);
    const source = new AudioBufferSourceNode(context, {buffer: audioBuffer([[1]], context.sampleRate)});
    const convolver = new ConvolverNode(context, {buffer: impulse});
    convolver.normalize = false;
    source.connect(convolver).connect(context.destination);
    source.start();
    const output = await context.startRendering();
    for (let channel = 0; channel < 2; ++channel) assertSamples(output, channel, [0.0025], 1e-9);
  });

  await check('dense convolution continues after a split quantum and input disconnection', async () => {
    const options = {numberOfChannels: 2, length: 516, sampleRate: rate, renderSizeHint: 129};
    const context = new OfflineAudioContext(options);
    const input = Array.from({length: 90}, (_, i) => (i % 7 - 3) / 8);
    const impulse = Array.from({length: 257}, (_, i) => (i % 11 - 5) / 16);
    const source = new AudioBufferSourceNode(context, {buffer: audioBuffer([input.map(() => 0), input])});
    const convolver = new ConvolverNode(context, {buffer: audioBuffer([impulse]), disableNormalization: true});
    source.connect(convolver).connect(context.destination);
    source.start();
    const pause = context.suspend(129 / rate);
    const rendering = context.startRendering();
    await pause;
    source.disconnect();
    await context.resume();
    const expected = new Float64Array(input.length + impulse.length - 1);
    for (let i = 0; i < input.length; ++i) {
      for (let j = 0; j < impulse.length; ++j) expected[i + j] += input[i] * impulse[j];
    }
    const output = await rendering;
    assertSamples(output, 0, []);
    assertSamples(output, 1, expected, 1e-6);
    if (output.getChannelData(1).subarray(expected.length).some(sample => sample !== 0)) {
      throw Error('convolution output outside its sample range must be silent');
    }
  });

  for (const replace of [false, true]) {
    await check(replace ? 'reassigning the same buffer resets convolution history' : 'clearing the buffer ends the tail', async () => {
      const context = new OfflineAudioContext(1, 384, rate);
      const impulse = audioBuffer([new Float32Array(160).fill(1)]);
      const source = new ConstantSourceNode(context, {offset: 1});
      const convolver = context.createConvolver();
      convolver.normalize = false;
      convolver.buffer = impulse;
      source.connect(convolver).connect(context.destination);
      source.start();
      const pause = context.suspend(128 / rate);
      const rendering = context.startRendering();
      await pause;
      if (replace) {
        impulse.getChannelData(0).fill(0.5);
        convolver.buffer = impulse;
      } else {
        convolver.buffer = null;
      }
      await context.resume();
      const expected = Array.from({length: 384}, (_, frame) =>
        frame < 128 ? frame + 1 : replace ? Math.min(frame - 127, 160) * 0.5 : 0);
      assertSamples(await rendering, 0, expected, 1e-5);
    });
  }
  globalThis.__nodeReplacementResults = {failures: rows.filter(row => !row.pass)};
  return rows.every(row => row.pass);
})()
