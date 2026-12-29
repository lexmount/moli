(() => {
  // Keep the DOM and validation work the same when changing the spelling of
  // the input. Each target is new and detached. Replacing an existing tree
  // is covered separately by parser.js.
  function fragment(open, close, literal, expected, attr = null) {
    const rows = 256;
    const copies = 8;
    const html = (open + literal + close).repeat(rows);
    return {
      count: rows * copies * 2, unit: 'nodes',
      run() {
        let total = 0;
        for (let i = 0; i < copies; ++i) {
          const parent = document.createElement('div');
          parent.innerHTML = html;
          const end = parent.lastChild;
          if (end.localName !== 'span' || end.textContent !== expected ||
              parent.childElementCount !== rows ||
              (attr && end.getAttribute(attr[0]) !== attr[1])) {
            throw Error('Incorrect fragment');
          }
          total += end.textContent.length;
        }
        return total;
      },
    };
  }

  function createNS(qualifiedName) {
    const size = 1024;
    const namespace = 'urn:dom-benchmark';
    let nodes;
    return {
      count: size, unit: 'nodes',
      setup() { nodes = new Array(size); },
      run() {
        for (let i = 0; i < size; ++i)
          nodes[i] = document.createElementNS(namespace, qualifiedName);
        const node = nodes[size - 1];
        if (node.nodeName !== qualifiedName || node.namespaceURI !== namespace ||
            node.localName !== 'row') throw Error('Qualified name changed');
        return nodes.length;
      },
    };
  }

  // Distinguish the count of siblings from the count of matching elements.
  // Alternate between two positions or use a fixed index. Validate identities
  // with nextSibling/nextElementSibling, independently of the collection.
  function index(nodes, gap, left, right = left) {
    const loops = 16384;
    const parents = 8;
    const views = [], a = [], b = [];
    const markup = ('x<!--gap-->'.repeat(gap) + '<i></i>').repeat(32);
    const elementAt = (parent, n) => {
      let item = nodes ? parent.firstChild : parent.firstElementChild;
      while (n-- && item) item = nodes ? item.nextSibling : item.nextElementSibling;
      return item ?? undefined;
    };
    return {
      count: loops, unit: 'reads',
      setup() {
        if (views.length) return;
        for (let i = 0; i < parents; ++i) {
          const parent = document.createElement('div');
          parent.innerHTML = markup;
          a.push(elementAt(parent, left));
          b.push(elementAt(parent, right));
          views.push(nodes ? parent.childNodes : parent.children);
        }
      },
      run() {
        let hits = 0;
        for (let i = 0; i < loops; ++i) {
          const owner = i % parents;
          const first = !(i & parents);
          hits += views[owner][first ? left : right] === (first ? a : b)[owner];
        }
        if (hits !== loops) throw Error('Live list identity changed');
        return hits;
      },
    };
  }

  function changing(nodes, length) {
    const loops = 512;
    const parent = document.createElement('div');
    parent.innerHTML = '<i></i>'.repeat(length);
    const list = nodes ? parent.childNodes : parent.children;
    const marker = parent.lastChild;
    return {
      count: loops, unit: 'cycles',
      run() {
        let hits = 0;
        for (let i = 0; i < loops; ++i) {
          parent.removeChild(marker);
          hits += list[length - 1] === undefined;
          parent.appendChild(marker);
          hits += list[length - 1] === marker;
        }
        if (hits !== 2 * loops) throw Error('Invalidated list returned stale child');
        return hits;
      },
    };
  }

  // Vary how many matches already have a wrapper without using the selector
  // itself to prime the cache. Match counts straddle the old eager snapshot
  // limit. Use enough trees to resolve sub-millisecond snapshot creation.
  function snapshot(size, held, selector) {
    const copies = 32;
    const markup = '<section class="r"><b>v</b></section>'.repeat(size);
    let roots, keep;
    return {
      count: size * copies, unit: 'matches',
      setup() {
        keep = [];
        roots = Array.from({length: copies}, () => {
          const parent = document.createElement('div');
          parent.innerHTML = markup;
          if (held) {
            let row = parent.firstChild;
            for (let i = 0; i < size * held; ++i) {
              keep.push(row);
              row = row.nextSibling;
            }
          }
          return parent;
        });
      },
      run() {
        let total = 0;
        for (const root of roots) {
          const list = root.querySelectorAll(selector);
          total += list.length;
          if (list[0] !== root.firstChild || list.item(size - 1) !== root.lastChild)
            throw Error('Snapshot in the wrong tree order');
        }
        if (total !== copies * size || keep.length !== copies * size * held)
          throw Error('Wrong snapshot length');
        return total;
      },
    };
  }

  return {
    fragmentLiteral: fragment('<span>', '</span>', 'value1', 'value1'),
    fragmentEntity: fragment('<span>', '</span>', 'value&#49;', 'value1'),
    fragmentUpper: fragment('<SPAN>', '</SPAN>', 'value1', 'value1'),
    fragmentCjk: fragment('<span>', '</span>', '薄荷绿', '薄荷绿'),
    fragmentClass: fragment('<span class="r">', '</span>', 'value1', 'value1', ['class', 'r']),
    fragmentDataClass: fragment('<span data-id="7" class="r">', '</span>', 'value1', 'value1', ['data-id', '7']),
    fragmentStyle: fragment('<span style="color:red">', '</span>', 'value1', 'value1', ['style', 'color:red']),
    createNsPlain: createNS('row'),
    createNsPrefixed: createNS('q:row'),
    childrenAt0: index(false, 0, 0),
    childrenAt7: index(false, 0, 7),
    childrenAt8: index(false, 0, 8),
    childrenAt31: index(false, 0, 31),
    childrenAt32: index(false, 0, 32),
    childrenSparse1: index(false, 8, 1),
    childrenAlternate: index(false, 0, 1, 31),
    childNodesAt1: index(true, 1, 1),
    childNodesAt31: index(true, 1, 31),
    childNodesAlternate: index(true, 1, 1, 31),
    childrenChange2: changing(false, 2),
    childrenChange64: changing(false, 64),
    childNodesChange2: changing(true, 2),
    childNodesChange64: changing(true, 64),
    queryTypeFresh: snapshot(400, 0, 'section'),
    queryTypeMixed: snapshot(400, 0.5, 'section'),
    queryTypeHeld: snapshot(400, 1, 'section'),
    queryClassHeld: snapshot(400, 1, '.r'),
    queryCompoundHeld: snapshot(400, 1, 'section.r'),
    queryUpperHeld: snapshot(400, 1, 'SECTION'),
    queryTypeHeld1000: snapshot(1000, 1, 'section'),
    queryTypeHeld1001: snapshot(1001, 1, 'section'),
  };
})()
