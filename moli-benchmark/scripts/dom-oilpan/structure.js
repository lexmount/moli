// Probe tree shape, materialized indexes and the boundary between small and
// large static NodeLists. Each case runs in a fresh page.
(() => {
  const doc = document;
  const cases = {};

  // Finish many elements in a row before inserting the next sibling. The
  // fragment scanner accepts up to 256 nested elements and falls back to the
  // general parser beyond that. Keep the number of allocated nodes similar.
  function nested(depth, attributes = false) {
    const start = attributes ? '<div class="row">' : '<div>';
    const row = start.repeat(depth) + 't' + '</div>'.repeat(depth) + '<i>end</i>';
    const rows = Math.ceil(4096 / (depth + 3));
    const html = row.repeat(rows);
    return {
      count: rows * (depth + 3), unit: 'nodes',
      run() {
        const root = doc.createElement('section');
        root.innerHTML = html;
        const end = root.lastChild;
        if (end.localName !== 'i' || end.textContent !== 'end' ||
            root.childElementCount !== 2 * rows || end.previousSibling.textContent !== 't' ||
            (attributes && end.previousSibling.className !== 'row')) {
          throw Error('An end tag changed the next insertion point');
        }
        return 2 * rows + 1;
      },
    };
  }

  function indexed(name) {
    const rows = 2048;
    const html = '<span>x</span>'.repeat(rows);
    let root, view;
    const expected = name === 'span' ? rows : 0;
    return {
      count: rows * 2, unit: 'nodes',
      setup() {
        root = doc.createElement('div');
        view = root.getElementsByTagNameNS('http://www.w3.org/1999/xhtml', name);
        if (view.length) throw Error('Unexpected initial result');
      },
      run() {
        root.innerHTML = html;
        if (root.childElementCount !== rows || view.length !== expected ||
            (expected && view.item(expected - 1) !== root.lastChild)) {
          throw Error('Live result missed newly inserted elements');
        }
        return rows + expected;
      },
    };
  }

  function reparent(size, connected, deep) {
    const count = 512;
    const a = doc.createElement('section');
    const b = doc.createElement('section');
    const root = a.appendChild(doc.createElement('div'));
    root.innerHTML = deep ? '<i>'.repeat(size) + 'x' + '</i>'.repeat(size)
      : '<i></i>'.repeat(size);
    const first = root.firstElementChild;
    const last = root.lastElementChild;
    if (connected) doc.body.append(a, b);
    return {
      count, unit: 'moves',
      run() {
        for (let i = 0; i < count; ++i) (i & 1 ? a : b).appendChild(root);
        if (a.firstChild !== root || b.firstChild || root.firstChild !== first ||
            root.lastChild !== last || first.isConnected !== connected ||
            root.childElementCount !== (deep ? 1 : size)) throw Error('Invalid subtree');
        return count;
      },
    };
  }

  function staticList(length, method) {
    const count = 32768;
    const root = doc.createElement('div');
    root.innerHTML = '<span></span>'.repeat(length);
    const list = root.querySelectorAll('span');
    const first = root.firstChild;
    const last = root.lastChild;
    root.replaceChildren();
    if (list.length !== length || list.item(length) !== null ||
        list[length] !== undefined) throw Error('Invalid snapshot length');
    return {
      count, unit: 'reads',
      run() {
        let sum = 0;
        for (let i = 0; i < count; ++i) {
          const index = i & 1 ? 0 : length - 1;
          const item = method ? list.item(index) : list[index];
          sum += item === (i & 1 ? first : last);
        }
        if (sum !== count) throw Error('Snapshot member changed');
        return sum;
      },
    };
  }

  for (const depth of [1, 4, 5, 16, 64, 256, 257])
    cases['parseDepth' + depth] = nested(depth);
  cases.parseDepthAttrs = nested(16, true);
  cases.parseIndexedHit = indexed('span');
  cases.parseIndexedMiss = indexed('strong');
  for (const size of [4, 16, 64]) {
    // Use lazy factories so inactive workloads do not affect GC or the
    // connected tree of the case that was selected.
    for (const connected of [false, true]) {
      const prefix = connected ? 'moveConnected' : 'moveOffline';
      for (const deep of [false, true]) {
        const name = prefix + (deep ? 'Deep' : 'Wide') + size;
        Object.defineProperty(cases, name, {
          enumerable: true, get: () => reparent(size, connected, deep),
        });
      }
    }
  }
  for (const size of [2, 400, 1000, 1001, 4096]) {
    for (const method of [true, false]) {
      const name = (method ? 'staticItemAt' : 'staticIndexAt') + size;
      Object.defineProperty(cases, name, {
        enumerable: true, get: () => staticList(size, method),
      });
    }
  }
  return cases;
})()
