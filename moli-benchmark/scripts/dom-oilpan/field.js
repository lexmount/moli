// Use the same markup and row values for every component. The split replay
// materializes a list separately to identify first-time wrapper creation.
(() => {
  const rows = 400;
  const jobs = 4;
  const expected = Array.from({length: rows}, (_, i) =>
    ['SKU-' + i, String((i * 31 + 17) % 10007)]);
  const source = expected.map(([key, value]) =>
    '<li><b>' + key + '</b><i>' + value + '</i></li>').join('');
  const markup = Array.from({length: jobs}, (_, n) =>
    '<output>' + n + '</output>' + source);
  const read = li => [li.firstElementChild.textContent, li.children[1].textContent];
  function verify(values) {
    if (values.length !== rows || values.some(([k, v], i) =>
        k !== expected[i][0] || v !== expected[i][1])) {
      throw Error('Wrong row content');
    }
    return values.length;
  }
  function box(html) {
    const node = document.createElement('div');
    node.innerHTML = html;
    return node;
  }
  function prefix(node, i) {
    if (node.querySelector('output').textContent !== String(i)) throw Error('Wrong prefix');
  }
  function batch() {
    let total = 0;
    for (let i = 0; i < jobs; ++i) {
      const root = box(markup[i]);
      prefix(root, i);
      total += verify(Array.from(root.querySelectorAll('li'), read));
    }
    return total;
  }
  // Keep the first read cold and repeat the same reads with cached wrappers.
  // Each phase works on all four trees so small phases have fewer timer calls.
  const split = {
    count: jobs, unit: 'jobs',
    run() {
      const start = performance.now();
      const roots = markup.map(box);
      const parsed = performance.now();
      roots.forEach(prefix);
      const prefixed = performance.now();
      const lists = roots.map(n => n.querySelectorAll('li'));
      const queried = performance.now();
      const arrays = lists.map(list => Array.from(list));
      const materialized = performance.now();
      const first = arrays.map(array => array.map(li => li.firstElementChild.textContent));
      const firstRead = performance.now();
      const second = arrays.map(array => array.map(li => li.children[1].textContent));
      const secondRead = performance.now();
      const warm = arrays.map(array => array.map(read));
      const warmRead = performance.now();
      let total = 0;
      for (let i = 0; i < jobs; ++i) {
        total += verify(first[i].map((k, j) => [k, second[i][j]]));
        total += verify(warm[i]);
      }
      this.phases = {
        build: parsed - start, prefix: prefixed - parsed,
        query: queried - prefixed, materialize: materialized - queried,
        first: firstRead - materialized, children: secondRead - firstRead,
        queryAndMaterialize: materialized - prefixed, coldReads: secondRead - materialized,
        throughColdReads: secondRead - start,
        warmedBoth: warmRead - secondRead, validate: performance.now() - warmRead,
      };
      return total;
    },
  };
  return {fieldBatch: {count: jobs, unit: 'jobs', run: batch}, fieldSplit: split};
})()
