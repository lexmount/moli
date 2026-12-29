// Keep font shaping out of the getter loops. Validate values within each
// engine, since the numeric result depends on its fonts and text renderer.
(() => {
  const texts = Array.from({length: 128}, (_, i) => 'Moli' + 'i'.repeat(i % 32));
  const width = m => m.width;
  const ascent = m => m.actualBoundingBoxAscent;
  const descent = m => m.actualBoundingBoxDescent;

  function context(foreign) {
    if (typeof document === 'undefined') return new OffscreenCanvas(1, 1).getContext('2d');
    const doc = foreign
      ? document.body.appendChild(document.createElement('iframe')).contentDocument
      : document;
    return doc.createElement('canvas').getContext('2d');
  }

  function workload(property, {borrow = false, foreign = false, create = false} = {}) {
    const count = create ? 32768 : 524288;
    let ctx, metrics, read, expected;
    return {
      count, unit: create ? 'measurements' : 'reads',
      setup() {
        if (metrics) return;
        ctx = context(foreign);
        const start = performance.now();
        metrics = texts.map(text => ctx.measureText(text));
        const built = performance.now();
        const getter = Object.getOwnPropertyDescriptor(TextMetrics.prototype, 'width').get;
        read = borrow ? m => getter.call(m) : property;
        const values = metrics.map(m => {
          const value = property(m);
          if (!Number.isFinite(value) || read(m) !== value || !(m.width > 0)) {
            throw Error('Invalid TextMetrics value');
          }
          return value;
        });
        expected = values.reduce((sum, v) => sum + v, 0) * (count / metrics.length);
        this.preparation = {createMs: built - start, verifyMs: performance.now() - built, values};
      },
      run() {
        let sum = 0;
        if (create) {
          for (let i = 0; i < count; ++i) sum += ctx.measureText(texts[i & 127]).width;
        } else {
          for (let i = 0; i < count; ++i) sum += read(metrics[i & 127]);
        }
        if (!Number.isFinite(sum) || Math.abs(sum - expected) > 1e-8 * Math.max(1, Math.abs(expected)))
          throw Error('Unstable TextMetrics checksum');
        return count;
      },
    };
  }

  const cases = {
    textMetricsWidth: workload(width),
    textMetricsSaved: workload(width, {borrow: true}),
    textMetricsFrame: workload(width, {borrow: true, foreign: true}),
    textMetricsAscent: workload(ascent),
    textMetricsDescent: workload(descent),
    textMetricsMeasure: workload(width, {create: true}),
    textMetricsCold: {
      once: true, count: 1, unit: 'snapshots',
      run() {
        const start = performance.now();
        const ctx = context(false);
        const ready = performance.now();
        const m = ctx.measureText(texts[0]);
        const created = performance.now();
        const value = m.width;
        const read = performance.now();
        if (!(value > 0) || m.width !== value) throw Error('Invalid first width');
        this.phases = {context: ready - start, measure: created - ready, read: read - created};
        return 1;
      },
    },
  };
  for (const [name, test] of Object.entries(cases)) {
    if (name !== 'textMetricsFrame')
      cases[name.replace('textMetrics', 'textMetricsWorker')] = {...test, worker: true};
  }
  return cases;
})()
