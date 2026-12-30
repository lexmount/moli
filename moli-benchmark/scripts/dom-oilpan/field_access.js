// Isolate Field reads on detached lists of 400 rows. Build each list and
// materialize its rows outside the clock. Keep returned objects alive for
// verification after the last timed pass.
(() => {
  const rows = 400;
  const markup = Array.from({length: rows}, (_, i) =>
    '<li><b>SKU-' + i + '</b><i>' + ((i * 31 + 17) % 10007) + '</i></li>').join('');

  function sample(read, check, {prepare = x => x, fresh = false} = {}) {
    // A first read can only run once per row. Use more lists for it so
    // coarse performance.now() ticks are a smaller fraction of a sample.
    const jobs = fresh ? 16 : 4;
    const size = jobs * rows;
    let inputs;
    const results = new Array(size);
    const passes = fresh ? 1 : 16;
    return {
      count: size * passes, unit: 'rows', repeatAfterSetup: !fresh,
      setup() {
        if (inputs && !fresh) return;
        inputs = [];
        if (fresh) results.fill(undefined);
        for (let i = 0; i < jobs; ++i) {
          const root = document.createElement('div');
          root.innerHTML = markup;
          for (const row of root.querySelectorAll('li')) inputs.push(prepare(row));
        }
        if (inputs.length !== size) throw Error('Wrong Field row count');
        if (!fresh) {
          for (let i = 0; i < size; ++i) results[i] = read(inputs[i]);
        }
      },
      run() {
        let total = 0;
        for (let p = 0; p < passes; ++p) {
          for (let i = 0; i < size; ++i) {
            const value = read(inputs[i]);
            results[i] = value;
            total += value != null;
          }
        }
        if (total !== size * passes) throw Error('Missing Field result');
        return total;
      },
      verify() {
        for (let i = 0; i < size; ++i) {
          if (!check(results[i], i % rows)) throw Error('Wrong Field result at ' + i);
        }
      },
    };
  }

  const view = row => row.children;
  const child = row => row.firstElementChild;
  const second = row => row.children[1];
  const leaf = row => child(row).firstChild;
  const text = node => node.textContent;
  const firstText = row => row.firstElementChild.textContent;
  const secondText = row => row.children[1].textContent;
  const key = (v, i) => v === 'SKU-' + i;
  const price = (v, i) => v === String((i * 31 + 17) % 10007);
  const firstNode = (v, i) => v.localName === 'b' && key(v.textContent, i);
  const secondNode = (v, i) => v.localName === 'i' && price(v.textContent, i);
  const pair = (v, i) => v.length === 2 && firstNode(v[0], i) && secondNode(v[1], i);

  // Field's standalone DOM task uses one large, attached tree. Keep its
  // Array.from mapping and JSON encoding together with a detached control.
  function inventory(attached) {
    const count = 12000;
    let root, source, expected, encoded;
    return {
      count, unit: 'rows',
      setup() {
        if (root) return;
        root = document.createElement('div');
        if (attached) document.body.appendChild(root);
        const values = Array.from({length: count}, (_, i) =>
          ['SKU-' + i, String((i * 31 + 17) % 10007)]);
        source = values.map(([k, v]) => '<li><b>' + k + '</b><i>' + v + '</i></li>').join('');
        expected = JSON.stringify(values);
      },
      run() {
        const start = performance.now();
        root.innerHTML = source;
        const built = performance.now();
        const list = root.querySelectorAll('li');
        const selected = performance.now();
        const values = Array.from(list, row => [firstText(row), secondText(row)]);
        const read = performance.now();
        encoded = JSON.stringify(values);
        const serialized = performance.now();
        root.innerHTML = '';
        this.phases = {
          build: built - start, query: selected - built, read: read - selected,
          serialize: serialized - read, clear: performance.now() - serialized,
        };
        return values.length;
      },
      verify() {
        if (encoded !== expected) throw Error('Wrong Field inventory');
      },
    };
  }

  return {
    fieldJsControl: sample(row => row[1], price, {prepare: row => [null, secondText(row)]}),
    fieldNodeType: sample(row => row.nodeType, v => v === 1),
    fieldFirst: sample(child, firstNode),
    fieldFirstChild: sample(row => row.firstChild, firstNode),
    fieldLastElement: sample(row => row.lastElementChild, secondNode),
    fieldChildren: sample(view, pair),
    fieldLength: sample(list => list.length, v => v === 2, {prepare: view}),
    fieldIndex: sample(list => list[1], secondNode, {prepare: view}),
    fieldItem: sample(list => list.item(1), secondNode, {prepare: view}),
    fieldSecond: sample(second, secondNode),
    fieldText: sample(text, key, {prepare: child}),
    fieldTextLeaf: sample(text, key, {prepare: leaf}),
    fieldNodeValue: sample(node => node.nodeValue, key, {prepare: leaf}),
    fieldCharData: sample(node => node.data, key, {prepare: leaf}),
    fieldFirstText: sample(firstText, key),
    fieldSecondText: sample(secondText, price),
    fieldFirstCold: sample(child, firstNode, {fresh: true}),
    fieldChildrenCold: sample(view, pair, {fresh: true}),
    fieldSecondCold: sample(second, secondNode, {fresh: true}),
    fieldFirstTextCold: sample(firstText, key, {fresh: true}),
    fieldSecondTextCold: sample(secondText, price, {fresh: true}),
    fieldAttachedInventory: inventory(true),
    fieldDetachedInventory: inventory(false),
  };
})()
