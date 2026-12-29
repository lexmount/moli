// Vary the contents without varying the UTF-16 length. Use distinct nodes
// and a rotating character index to exercise both conversion and contents.
(() => {
  function fixture(width, symbol, kind = 'text') {
    const count = kind === 'js' ? 1048576 : width <= 7 ? 32768 : width <= 64 ? 16384 : 4096;
    const strings = Array.from({length:64}, (_, i) => {
      const head = String.fromCharCode(65 + (i % 26));
      const n = Math.floor((width - 1) / symbol.length);
      // Pad an odd payload before the non-BMP symbols. Keep pairs intact.
      return head.padEnd(width - n * symbol.length, '.') + symbol.repeat(n);
    });
    const items = strings.map(value => {
      if (kind === 'js') return {textContent: value};
      const leaf = document.createTextNode(value);
      if (kind !== 'span') return leaf;
      const parent = document.createElement('span');
      parent.appendChild(leaf);
      return parent;
    });
    const read = kind === 'data' ? node => node.data : node => node.textContent;
    // These tests measure repeated reads of already exposed wrappers.
    for (let i = 0; i < items.length; ++i) {
      if (read(items[i]) !== strings[i] || strings[i].length !== width)
        throw Error('String did not round-trip');
    }
    let expected = 0;
    for (let i = 0; i < count; ++i)
      expected += strings[i & 63].charCodeAt(i % width);
    return {
      count, unit: 'reads',
      run() {
        let sum = 0;
        for (let i = 0; i < count; ++i)
          sum += read(items[i & 63]).charCodeAt(i % width);
        if (sum !== expected) throw Error('Unexpected UTF-16 units');
        return sum;
      },
    };
  }

  // Discovery inspects only property names. Construct just the selected case.
  const cases = {};
  function add(name, width, symbol, kind) {
    Object.defineProperty(cases, name, {
      enumerable: true,
      get: () => fixture(width, symbol, kind),
    });
  }
  for (const [name, symbol] of Object.entries({Ascii:'x', Latin1:'é', Cjk:'中', Astral:'𠮷'})) {
    for (const width of [7, 64, 1024]) add('text' + name + width, width, symbol);
  }
  add('jsString7', 7, 'x', 'js');
  add('textAscii3', 3, 'x');
  add('textData7', 7, 'x', 'data');
  add('textData64', 64, 'x', 'data');
  add('textSpan7', 7, 'x', 'span');
  add('textSpan64', 64, 'x', 'span');
  add('textSpanCjk64', 64, '中', 'span');
  return cases;
})()
