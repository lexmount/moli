(() => {
  // Each sample uses fresh detached Field trees. "Held" means the target
  // nodes already have JS wrappers, kept alive through the measured read.
  // "Fresh" means this test has not exposed the targets to JS. Engines may
  // choose to materialize them earlier, e.g. when constructing a NodeList.
  const size = 400;
  const batches = 12;
  const count = size * batches;
  function markup(tag) {
    return '<output>0</output>' + Array.from({length: size}, (_, i) =>
      '<li><b>SKU-' + i + '</b><' + tag + '>' + ((i * 31 + 17) % 10007) +
      '</' + tag + '></li>').join('');
  }
  const field = markup('i');
  function trees(html) {
    return Array.from({length: batches}, () => {
      const root = document.createElement('div');
      root.innerHTML = html;
      return root;
    });
  }

  // Query and Snapshot perform the same complete Array.from read. Move
  // querySelectorAll into setup for Snapshot, without touching its items.
  // Keep 400 matches per list regardless of the engine's eager/lazy cutoff.
  function query(snapshot, hold) {
    let inputs, held;
    return {
      count, unit: 'rows',
      setup() {
        const roots = trees(field);
        held = [];
        for (const root of roots) {
          const marker = root.firstElementChild;
          if (marker.localName !== 'output') throw Error('Missing Field prefix');
          if (hold) {
            for (let row = marker.nextElementSibling; row; row = row.nextElementSibling)
              held.push(row);
          }
        }
        if (hold && held.length !== count) throw Error('Wrong number of held rows');
        inputs = snapshot ? roots.map(root => root.querySelectorAll('li')) : roots;
      },
      run() {
        let previous = null;
        let hits = 0;
        for (const input of inputs) {
          const rows = Array.from(snapshot ? input : input.querySelectorAll('li'));
          if (rows.length !== size) throw Error('Wrong snapshot size');
          for (let i = 0; i < size; ++i) {
            const row = rows[i];
            hits += row != null && row !== previous;
            previous = row;
          }
        }
        if (hits !== count || previous.localName !== 'li' ||
            (hold && previous !== held[count - 1])) throw Error('Wrong row wrappers');
        return hits;
      },
    };
  }

  // Hold the second child via lastChild, leaving the measured accessor and
  // the collection index untouched. Build every tree before priming any
  // collection so a subsequent innerHTML write cannot invalidate the cache.
  function child(mode, hold, tag = 'i') {
    const html = tag === 'i' ? field : markup(tag);
    const read = mode === 'last' ? row => row.lastElementChild
      : mode === 'children' ? row => row.children[1]
      : view => view[1];
    let inputs, held;
    return {
      count, unit: 'rows',
      setup() {
        const rows = trees(html).flatMap(root => Array.from(root.querySelectorAll('li')));
        if (rows.length !== count) throw Error('Missing Field rows');
        held = hold ? rows.map(row => row.lastChild) : null;
        inputs = mode === 'view' || mode === 'length' ? rows.map(row => row.children) : rows;
        if (mode === 'length') {
          for (const view of inputs) {
            if (view.length !== 2) throw Error('Wrong children length');
          }
        }
      },
      run() {
        let previous = null;
        let hits = 0;
        for (let i = 0; i < count; ++i) {
          const item = read(inputs[i]);
          hits += item != null && item !== previous;
          previous = item;
        }
        if (hits !== count || previous.localName !== tag ||
            (hold && previous !== held[count - 1])) throw Error('Wrong child wrappers');
        return hits;
      },
    };
  }

  return {
    wrapQueryFresh: query(false, false),
    wrapQueryHeld: query(false, true),
    wrapSnapshotFresh: query(true, false),
    wrapSnapshotHeld: query(true, true),

    // Same relation and tree shape, changing only the returned element
    // interface from HTMLElement to HTMLSpanElement or HTMLOutputElement.
    wrapLastFresh: child('last', false),
    wrapLastHeld: child('last', true),
    wrapSpanFresh: child('last', false, 'span'),
    wrapOutputFresh: child('last', false, 'output'),

    // Each index is read exactly once. Compare a new view, an existing
    // untouched view and a view whose length was requested in setup.
    wrapChildrenFresh: child('children', false),
    wrapChildrenHeld: child('children', true),
    wrapViewFresh: child('view', false),
    wrapViewHeld: child('view', true),
    wrapLengthFresh: child('length', false),
    wrapLengthHeld: child('length', true),
  };
})()
