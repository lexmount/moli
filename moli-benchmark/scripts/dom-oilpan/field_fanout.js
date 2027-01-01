// Vary the number of removal roots at a fixed cost in nodes and text.
// Each group starts with one row that also contains the remaining rows
// as siblings of its two cells. Use divs so the parser preserves nesting.
(() => {
  const count = 4096;
  function clear(roots, held) {
    const group = count / roots;
    let root, source, rows;
    return {
      count, unit: 'rows',
      setup() {
        if (!root) {
          root = document.body.appendChild(document.createElement('div'));
          const parts = [];
          for (let i = 0; i < count; ++i) {
            parts.push('<div><b>SKU-' + i + '</b><i>' + ((i * 31 + 17) % 10007) + '</i>');
            if (i % group !== 0) parts.push('</div>');
            if ((i + 1) % group === 0) parts.push('</div>');
          }
          source = parts.join('');
        }
        root.innerHTML = source;
        if (root.childElementCount !== roots) throw Error('Wrong number of removal roots');
        if (held) {
          rows = Array.from(root.querySelectorAll('div'));
          if (rows.length !== count) throw Error('Missing rows');
        }
      },
      run() {
        root.innerHTML = '';
        return count;
      },
      verify() {
        if (root.firstChild !== null || root.lastChild !== null) throw Error('Rows survived');
        if (!held) return;
        for (let i = 0; i < count; ++i) {
          const offset = i % group;
          const parent = offset === 0 ? null : rows[i - offset];
          if (rows[i].parentNode !== parent || rows[i].firstChild.textContent !== 'SKU-' + i)
            throw Error('Wrong detached row at ' + i);
        }
      },
    };
  }
  const cases = {};
  for (const roots of [1, 64, 512, 4096]) {
    cases['fieldClearRoots' + roots] = clear(roots, false);
    cases['fieldClearHeldRoots' + roots] = clear(roots, true);
  }
  return cases;
})()
