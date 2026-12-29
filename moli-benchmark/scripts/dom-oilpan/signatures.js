// Each case runs in its own realm. Rotate through real receivers so the
// measured loops do not include object construction or worker startup.
(() => {
  const count = 262144;
  const points = () => Array.from({length: 128}, (_, i) => new DOMPoint(i, 1));

  function workload(make, measure, unit) {
    let values;
    return {
      count, unit,
      setup() { values ??= make(); },
      run() { return measure(values); },
    };
  }

  function webglCall(kind) {
    return workload(() => new OffscreenCanvas(4, 4).getContext(kind), gl => {
      let live = 0;
      for (let i = 0; i < count; ++i) live += gl.isContextLost() === false;
      if (live !== count) throw Error(kind + '.isContextLost()');
      return live;
    }, 'calls');
  }

  const cases = {
    webglCall: webglCall('webgl'),
    webgl2Call: webglCall('webgl2'),
    unitRead: workload(
      () => Array.from({length: 128}, (_, i) => CSS.px(i)),
      values => {
        let sum = 0;
        for (let i = 0; i < count; ++i) sum += values[i & 127].value;
        if (sum !== count * 63.5) throw Error('CSSUnitValue.value');
        return sum;
      }, 'reads'),
    strategyRead: workload(
      () => Array.from({length: 128}, (_, i) => new CountQueuingStrategy({highWaterMark: i})),
      values => {
        let sum = 0;
        for (let i = 0; i < count; ++i) sum += values[i & 127].highWaterMark;
        if (sum !== count * 63.5) throw Error('CountQueuingStrategy.highWaterMark');
        return sum;
      }, 'reads'),
    pointRead: workload(points, values => {
      let sum = 0;
      for (let i = 0; i < count; ++i) sum += values[i & 127].x;
      if (sum !== count * 63.5) throw Error('DOMPoint.x read');
      return sum;
    }, 'reads'),
    pointWrite: workload(points, values => {
      for (let i = 0; i < count; ++i) values[i & 127].x = i;
      if (!values.every((point, i) => point.x === count - 128 + i))
        throw Error('DOMPoint.x write');
      return count;
    }, 'writes'),
    inheritedRead: workload(() => ({
      values: points(),
      get: Object.getOwnPropertyDescriptor(DOMPointReadOnly.prototype, 'x').get,
    }), ({values, get}) => {
      let sum = 0;
      for (let i = 0; i < count; ++i) sum += get.call(values[i & 127]);
      if (sum !== count * 63.5) throw Error('DOMPointReadOnly.x on DOMPoint');
      return sum;
    }, 'reads'),
    paramsHas: workload(
      () => Array.from({length: 128}, (_, i) => new URLSearchParams(i & 1 ? 'a=1' : 'b=2')),
      values => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += values[i & 127].has('a');
        if (hits !== count / 2) throw Error('URLSearchParams.has');
        return hits;
      }, 'calls'),
  };
  for (const [name, test] of Object.entries(cases)) {
    cases[name + 'Worker'] = {...test, worker: true};
  }
  return cases;
})()
