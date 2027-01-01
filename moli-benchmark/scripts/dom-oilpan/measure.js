// The caller installs exactly one case in a new blank page. Call setup and
// checksum verification outside the timed region.
((test, warmups, samples, minimumMs) => {
  if (test.once) {
    warmups = 0;
    samples = 1;
  }
  let checksum;
  function time(repeats) {
    if (test.setup) test.setup();
    const phases = {};
    const start = performance.now();
    let sum = 0;
    for (let i = 0; i < repeats; ++i) {
      sum += test.run();
      if (test.phases) {
        for (const [key, value] of Object.entries(test.phases))
          phases[key] = (phases[key] || 0) + value;
      }
    }
    const elapsed = performance.now() - start;
    test.verify?.();
    checksum ??= sum / repeats;
    if (!Number.isSafeInteger(checksum) || !Number.isSafeInteger(sum) || sum !== checksum * repeats)
      throw Error('Inconsistent result ' + sum + ' vs ' + checksum + ' x ' + repeats);
    return {ms: elapsed / repeats,
      phases: Object.fromEntries(Object.entries(phases).map(([k,v]) => [k,v / repeats]))};
  }
  let repeats = 1;
  const warmupMs = [];
  for (let i = 0; i < warmups; ++i) {
    const {ms} = time(repeats);
    warmupMs.push(ms);
    if (!test.setup || test.repeatAfterSetup)
      repeats = Math.min(32, Math.max(1, Math.ceil(minimumMs / Math.max(0.05, ms))));
  }
  const times = Array.from({length: samples}, () => time(repeats));
  return {times, repeats, checksum, count: test.count, unit: test.unit,
    warmupMs, preparation: test.preparation};
})
