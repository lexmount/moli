// Keep the tags, text, number of nodes and source bytes identical. Moving
// the closing </ul> changes the number of roots transferred from 401 to 1.
(() => {
  const batches = 4;
  const rows = 400;
  const items = Array.from({length: rows}, (_, i) =>
    '<li><b>SKU-' + i + '</b><i>' + i + '</i></li>').join('');
  const flat = '<ul></ul>' + items;
  const grouped = '<ul>' + items + '</ul>';

  function measure(mode, source, activeRange = true) {
    let inputs, range;
    const test = {
      count: batches * (5 * rows + 1), unit: 'nodes',
      run() {
        let total = 0;
        for (let i = 0; i < batches; ++i) {
          let root;
          if (mode === 'parse') {
            root = range.createContextualFragment(source);
          } else if (mode === 'set') {
            root = document.createElement('div');
            root.innerHTML = source;
          } else {
            const {fragment, target} = inputs[i];
            target.appendChild(fragment);
            if (fragment.firstChild) throw Error('Unconsumed fragment');
            root = target;
          }
          const list = root.firstChild;
          const last = root.lastChild;
          if (list.localName !== 'ul' || (list === last) !== (source === grouped))
            throw Error('Incorrect fragment structure');
          const tail = list === last ? list.lastChild : last;
          if (tail.localName !== 'li' || tail.lastChild.textContent !== String(rows - 1))
            throw Error('Incorrect final item');
          total += rows;
        }
        return total;
      },
    };
    // Each fragment can be consumed once. Build the input outside the
    // insertion timer, using the same range and source as in the parse case.
    if (activeRange) {
      test.setup = () => {
        if (!range) {
          range = document.createRange();
          range.selectNodeContents(document.createElement('div'));
        }
        if (mode !== 'insert') return;
        inputs = Array.from({length: batches}, () => ({
          fragment: range.createContextualFragment(source),
          target: document.createElement('div'),
        }));
      };
    }
    return test;
  }

  return {
    parseFlat: measure('parse', flat),
    parseGrouped: measure('parse', grouped),
    setFlat: measure('set', flat),
    setGrouped: measure('set', grouped),
    setFlatNoRange: measure('set', flat, false),
    setGroupedNoRange: measure('set', grouped, false),
    insertFlat: measure('insert', flat),
    insertGrouped: measure('insert', grouped),
  };
})()
