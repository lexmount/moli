// A cold name probe must be the first one in this document. Each trial
// gets a fresh host. Use the same tree for the cold and repeated lookups.
(() => {
  const owner = document.createElement('section');
  const source = '<li><b>k</b><i>v</i></li>'.repeat(3000);
  owner.innerHTML = source;
  const namespace = 'http://www.w3.org/1999/xhtml';

  function indexCost(count) {
    const names = Array.from({length: count}, (_, i) => 'unknown-' + i);
    function query() {
      let hits = 0;
      for (const name of names) hits += owner.getElementsByTagNameNS(namespace, name).length;
      return hits;
    }
    return {
      once: true, count, unit: 'names',
      run() {
        const start = performance.now();
        let hits = query();
        const first = performance.now();
        hits += query();
        const second = performance.now();
        const next = document.createElement('section');
        next.innerHTML = source;
        const end = performance.now();
        if (hits !== 0 || next.childElementCount !== 3000) throw Error('Wrong name probe');
        this.phases = {first: first - start, repeat: second - first, nextBuild: end - second};
        return next.childElementCount;
      },
    };
  }
  return {namespaceOne: indexCost(1), namespaceSix: indexCost(6), namespaceMany: indexCost(16)};
})()
