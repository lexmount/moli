(() => {
  // Keep the Field row shape. Both trees are detached so document-wide
  // indexes, layout and style work do not dominate these measurements.
  const size = 400;
  const markup = Array.from({ length: size }, (_, i) =>
    '<li><b>SKU-' + i + '</b><i>' + ((i * 31 + 17) % 10007) + '</i></li>'
  ).join('');
  const prefix = '<output>0</output>';
  function tree(html) {
    const root = document.createElement('div');
    root.innerHTML = html;
    return root;
  }

  const head = tree(prefix + markup);
  const tail = tree(markup + prefix);
  const first = head.firstElementChild;
  const last = tail.lastElementChild;
  const snapshot = head.querySelectorAll('li');
  const rows = Array.from(snapshot);
  const views = rows.map(row => row.children);
  const ends = rows.map(row => row.lastElementChild);
  if (rows.length !== size || first.localName !== 'output' || last.localName !== 'output' ||
      rows.some((row, i) => row.children !== views[i] || views[i][1] !== ends[i])) {
    throw Error('Invalid query or children fixture');
  }

  // Early termination and a full scan use exactly the same type selector.
  function firstMatch(root, expected, count) {
    return {
      count, unit: 'queries',
      run() {
        let hits = 0;
        for (let i = 0; i < count; i++) hits += root.querySelector('output') === expected;
        if (hits !== count) throw Error('querySelector lost wrapper identity');
        return hits;
      },
    };
  }

  // Both walks visit the whole tree. Only the second must populate a
  // snapshot with 400 matches. The row wrappers already exist in this realm.
  function allMatches(selector, expected) {
    const count = 40;
    return {
      count, unit: 'queries',
      run() {
        let matches = 0;
        for (let i = 0; i < count; i++) matches += head.querySelectorAll(selector).length;
        if (matches !== count * expected) throw Error('Wrong snapshot size');
        return matches;
      },
    };
  }

  // Compare only the getter. Never touch an index or length in either
  // measured loop. Adjacent rows must have distinct HTMLCollection objects.
  function readViews(owners, passes) {
    let previous = null;
    let distinct = 0;
    for (let pass = 0; pass < passes; pass++) {
      for (let i = 0; i < owners.length; i++) {
        const current = owners[i].children;
        distinct += current !== previous;
        previous = current;
      }
    }
    if (distinct !== owners.length * passes) throw Error('Unexpected shared children view');
    return distinct;
  }

  const readPasses = 24;
  const reads = readPasses * size;
  const coldPasses = 16;
  let freshRows;

  // Each run starts and ends with the tail matching. Class writes invalidate
  // a real live query. The write-only control never forces a refreshed result.
  last.className = 'active';
  const live = tail.getElementsByClassName('active');
  if (live.length !== 1 || live[0] !== last) throw Error('Invalid live collection fixture');
  function changeClass(refresh, count) {
    return {
      count, unit: 'writes',
      run() {
        let checksum = 0;
        for (let i = 0; i < count; i++) {
          const active = i & 1;
          last.className = active ? 'active' : 'inactive';
          const length = refresh ? live.length : active;
          if (length !== active) throw Error('Stale class collection');
          checksum += length;
        }
        return checksum;
      },
    };
  }

  // Use the same static list and Array.from mapper shape as Field. Query
  // execution and snapshot creation are measured separately above.
  function fieldRows(read) {
    const passes = 8;
    return {
      count: passes * size, unit: 'rows',
      run() {
        let checksum = 0;
        for (let pass = 0; pass < passes; pass++) {
          const pairs = Array.from(snapshot, read);
          if (pairs.length !== size || pairs[pass][0] !== 'SKU-' + pass ||
              pairs[pass][1] !== String((pass * 31 + 17) % 10007)) {
            throw Error('Wrong Field row');
          }
          for (let i = 0; i < pairs.length; i++) {
            checksum += pairs[i][0].length + pairs[i][1].length;
          }
        }
        return checksum;
      },
    };
  }

  // Keep the tree size fixed across the static-list representation boundary.
  // Each pass queries a fresh tree before any matching wrapper has been read.
  function snapshotCost(matches) {
    const batches = 8;
    const html = '<li></li>'.repeat(matches) + '<b></b>'.repeat(1001 - matches);
    let trees;
    function consume(list) {
      let hits = 0;
      for (let i = 0; i < matches; i++) hits += list[i].nodeType === 1;
      return hits;
    }
    return {
      count: matches * batches, unit: 'matches',
      setup() { trees = Array.from({length: batches}, () => tree(html)); },
      run() {
        const start = performance.now();
        const lists = trees.map(root => root.querySelectorAll('li'));
        const count = lists.reduce((sum, list) => sum + list.length, 0);
        const queried = performance.now();
        const first = lists.reduce((sum, list) => sum + consume(list), 0);
        const read = performance.now();
        const second = lists.reduce((sum, list) => sum + consume(list), 0);
        const end = performance.now();
        if (count !== batches * matches || first !== count || second !== count)
          throw Error('Inconsistent snapshot');
        this.phases = {query: queried - start, first: read - queried, second: end - read,
                       queryAndFirst: read - start};
        return count + first + second;
      }
    };
  }

  return {
    snapshot1000: snapshotCost(1000),
    snapshot1001: snapshotCost(1001),
    queryFirstHead: firstMatch(head, first, 3200),
    queryFirstTail: firstMatch(tail, last, 40),
    queryAllMiss: allMatches('section', 0),
    queryAllRows: allMatches('li', size),

    staticIndex: {
      count: reads * 32, unit: 'reads',
      run() {
        let hits = 0;
        for (let pass = 0; pass < readPasses * 32; pass++) {
          for (let i = 0; i < size; i++) hits += snapshot[i] === rows[i];
        }
        if (hits !== reads * 32) throw Error('Wrong static index result');
        return hits;
      },
    },
    staticIterator: {
      count: reads, unit: 'reads',
      run() {
        let hits = 0;
        for (let pass = 0; pass < readPasses; pass++) {
          let i = 0;
          for (const row of snapshot) hits += row === rows[i++];
        }
        if (hits !== reads) throw Error('Wrong static iterator result');
        return hits;
      },
    },

    childrenGetter: {
      count: reads, unit: 'reads',
      run() { return readViews(rows, readPasses); },
    },
    childrenCold: {
      count: coldPasses * size, unit: 'reads',
      // The runner calls setup before each invocation, outside its timer.
      // Materialize the row wrappers without requesting any children views.
      setup() {
        freshRows = Array.from(tree(markup.repeat(coldPasses)).querySelectorAll('li'));
        if (freshRows.length !== coldPasses * size) throw Error('Missing cold rows');
      },
      run() {
        const distinct = readViews(freshRows, 1);
        freshRows = null;
        return distinct;
      },
    },
    childrenIndex: {
      count: reads, unit: 'reads',
      run() {
        let hits = 0;
        for (let pass = 0; pass < readPasses; pass++) {
          for (let i = 0; i < size; i++) hits += views[i][1] === ends[i];
        }
        if (hits !== reads) throw Error('Wrong children index result');
        return hits;
      },
    },
    childrenItem: {
      count: reads, unit: 'reads',
      run() {
        let hits = 0;
        for (let pass = 0; pass < readPasses; pass++) {
          for (let i = 0; i < size; i++) hits += views[i].item(1) === ends[i];
        }
        if (hits !== reads) throw Error('Wrong children.item result');
        return hits;
      },
    },

    liveClassLength: {
      count: reads, unit: 'reads',
      run() {
        let checksum = 0;
        for (let i = 0; i < reads; i++) checksum += live.length;
        if (checksum !== reads) throw Error('Wrong cached length');
        return checksum;
      },
    },
    liveClassWrite: changeClass(false, 1600),
    liveClassInvalidation: changeClass(true, 40),

    fieldLast: fieldRows(row => [row.firstElementChild.textContent, row.lastElementChild.textContent]),
    fieldChildren: fieldRows(row => [row.firstElementChild.textContent, row.children[1].textContent]),
  };
})()
