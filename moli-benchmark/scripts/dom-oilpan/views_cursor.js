// Warm, detached child-list reads. All cases use the same number of calls
// and the same schedules for both list kinds. Precompute each order and
// pin every expected wrapper outside timing. Short lists and cold wrapper
// creation have separate controls in views_hot and wrappers.
(() => {
  const width = 256;
  const reads = 16384;

  function positions(nodes, order, owners = 1, item = false) {
    let records, indices;
    const read = item ? (list, i) => list.item(i) : (list, i) => list[i];
    return {
      count: reads, unit: 'reads',
      setup() {
        if (records) return;
        records = Array.from({length: owners}, () => {
          const root = document.createElement('div');
          root.innerHTML = 't<i></i><!--gap--><b></b>'.repeat(nodes ? width / 4 : width / 2);
          const list = nodes ? root.childNodes : root.children;
          const held = [];
          for (let node = root.firstChild; node; node = node.nextSibling) {
            if (nodes || node.nodeType === 1) held.push(node);
          }
          if (list.length !== width || held.length !== width) throw Error('Wrong list size');
          return {root, list, held};
        });
        const positions = Array.from({length: width}, (_, i) => i);
        if (order === 'reverse') positions.reverse();
        if (order === 'fixed') positions.fill(width / 2);
        if (order === 'random') {
          let seed = 391;
          for (let i = width - 1; i; --i) {
            seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
            const j = Math.floor((seed / 4294967296) * (i + 1));
            [positions[i], positions[j]] = [positions[j], positions[i]];
          }
        }
        indices = new Uint16Array(width * owners);
        for (let i = 0; i < indices.length; ++i) indices[i] = positions[Math.floor(i / owners)];
      },
      run() {
        const ownerMask = records.length - 1;
        const scheduleMask = indices.length - 1;
        let sum = 0;
        for (let i = 0; i < reads; ++i) {
          const record = records[i & ownerMask];
          const index = indices[i & scheduleMask];
          sum += read(record.list, index) === record.held[index];
        }
        if (sum !== reads) throw Error('Incorrect child identity');
        return sum;
      },
    };
  }

  return {
    childrenForward: positions(false, 'forward'),
    childrenReverse: positions(false, 'reverse'),
    childrenFixed: positions(false, 'fixed'),
    childrenRandom: positions(false, 'random'),
    childrenInterleave2: positions(false, 'forward', 2),
    childrenInterleave8: positions(false, 'forward', 8),
    childrenItemForward: positions(false, 'forward', 1, true),
    nodesForward: positions(true, 'forward'),
    nodesReverse: positions(true, 'reverse'),
    nodesFixed: positions(true, 'fixed'),
    nodesRandom: positions(true, 'random'),
    nodesInterleave2: positions(true, 'forward', 2),
    nodesInterleave8: positions(true, 'forward', 8),
    nodesItemForward: positions(true, 'forward', 1, true),
  };
})()
