// Keep the other fixed view and any named queries reachable. Every case
// runs in a fresh target. Setup creates a fresh owner bank for each cold
// pass, while warm controls reuse their original wrapper identities.
(() => {
  const reads = 16384;
  const width = 4096;
  const edits = 512;

  function warm(nodes, sibling, queries, borrowed = false) {
    let owner, expected, getter;
    const held = [];
    const read = borrowed ? () => getter.call(owner) :
      nodes ? () => owner.childNodes : () => owner.children;
    return {
      count: reads, unit: 'reads',
      setup() {
        if (owner) return;
        owner = document.createElement('section');
        owner.innerHTML = 'prefix<span>0</span><b>1</b>';
        if (borrowed) {
          const frame = document.body.appendChild(document.createElement('iframe'));
          const realm = frame.contentWindow;
          const proto = nodes ? realm.Node.prototype : realm.Element.prototype;
          getter = Object.getOwnPropertyDescriptor(proto, nodes ? 'childNodes' : 'children').get;
        }
        expected = nodes ? owner.childNodes : owner.children;
        if (sibling) held.push(nodes ? owner.children : owner.childNodes);
        for (let i = 0; i < queries; ++i)
          held.push(owner.getElementsByClassName('other-' + i));
      },
      run() {
        let count = 0;
        for (let i = 0; i < reads; ++i) count += read() === expected;
        if (count !== reads || held.length !== queries + Number(sibling))
          throw Error('Unexpected cached child view');
        return count;
      },
    };
  }

  // Compare fresh and previously observed holders with identical timed
  // reads across many owners. Neither case asks for length or a member.
  function bank(nodes, fresh) {
    const read = nodes ? e => e.childNodes : e => e.children;
    let owners, expected;
    return {
      count: width, unit: 'reads',
      setup() {
        if (owners && !fresh) return;
        owners = Array.from({length: width}, () => document.createElement('div'));
        if (!fresh) expected = owners.map(read);
      },
      run() {
        let count = 0, last;
        for (let i = 0; i < width; ++i) {
          const next = read(owners[i]);
          count += next !== last;
          last = next;
        }
        if (count !== width || last !== read(owners[width - 1]) ||
            (expected && last !== expected[width - 1]))
          throw Error('Child view lost its owner identity');
        return count;
      },
    };
  }

  function mutate() {
    let root, first, next, text, elements, nodes;
    return {
      count: edits * 4, unit: 'edits',
      setup() {
        if (root) return;
        root = document.createElement('div');
        first = root.appendChild(document.createElement('b'));
        next = document.createElement('i');
        text = document.createTextNode('x');
        nodes = root.childNodes;
        elements = root.children;
      },
      run() {
        let count = 0;
        for (let i = 0; i < edits; ++i) {
          root.appendChild(next);
          count += root.children === elements && elements[1] === next;
          root.insertBefore(text, first);
          count += root.childNodes === nodes && nodes.item(1) === first;
          root.removeChild(next);
          count += root.children === elements && elements.item(1) === null;
          root.removeChild(text);
          count += root.childNodes === nodes && nodes[0] === first;
        }
        if (count !== edits * 4) throw Error('Stale mixed child view');
        return count;
      },
    };
  }

  // A dense element view and a sparse mixed child-node list have different
  // native positions. Each search observes a fixed original JS wrapper.
  function search(nodes, tail, borrowed = false) {
    let list, needle, from, index, find;
    const calls = 512;
    return {
      count: calls, unit: 'searches',
      setup() {
        if (list) return;
        const root = document.createElement('div');
        root.innerHTML = 't<i></i><!--gap-->'.repeat(128);
        list = nodes ? root.childNodes : root.children;
        index = tail ? list.length - 2 : 1;
        needle = list[index];
        from = tail ? -8 : 0;
        const realm = borrowed
          ? document.body.appendChild(document.createElement('iframe')).contentWindow
          : window;
        find = realm.Array.prototype.indexOf;
      },
      run() {
        let sum = 0;
        for (let i = 0; i < calls; ++i) sum += find.call(list, needle, from);
        if (sum !== index * calls) throw Error('Wrong child search position');
        return sum;
      },
    };
  }

  return {
    hotChildrenAlone: warm(false, false, 0),
    hotNodesAlone: warm(true, false, 0),
    hotChildrenPair: warm(false, true, 0),
    hotNodesPair: warm(true, true, 0),
    hotChildrenNamed: warm(false, true, 24),
    hotNodesNamed: warm(true, true, 24),
    hotChildrenBorrowed: warm(false, true, 0, true),
    hotNodesBorrowed: warm(true, true, 0, true),
    childrenBankFirst: bank(false, true),
    childrenBankHeld: bank(false, false),
    childNodesBankFirst: bank(true, true),
    childNodesBankHeld: bank(true, false),
    mixedViewEdits: mutate(),
    searchChildrenEarly: search(false, false),
    searchChildrenLate: search(false, true),
    searchNodesEarly: search(true, false),
    searchNodesLate: search(true, true),
    searchNodesBorrowed: search(true, true, true),
  };
})()
