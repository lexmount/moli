// Compare adjacent Web IDL operations with the same receiver and result
// checks. Keep the Window getter separate from document.createElement.
(() => {
  const doc = document;
  const reads = 32768;
  const creations = 4096;

  function identity(get, expected) {
    return {
      count: reads, unit: 'reads',
      run() {
        let sum = 0;
        for (let i = 0; i < reads; ++i) sum += get() === expected;
        if (sum !== reads) throw Error('Receiver returned a different object');
        return sum;
      },
    };
  }

  function create(make, key, expected, type = 1) {
    return {
      count: creations, unit: 'nodes',
      run() {
        let last = null;
        let fresh = 0;
        for (let i = 0; i < creations; ++i) {
          const node = make();
          fresh += node !== last;
          last = node;
        }
        if (fresh !== creations || last[key] !== expected ||
            last.nodeType !== type || last.parentNode !== null || last.ownerDocument !== doc)
          throw Error('Invalid newly created node');
        return fresh + type;
      },
    };
  }

  function moved(operation, connected, children, custom, observe) {
    const count = custom || observe ? 512 : 2048;
    let a, b, node, observer;
    let attaches = 0, detaches = 0, moves = 0;
    const tag = 'x-binding-' + operation;
    function setup() {
      if (a) return;
      if (custom) {
        customElements.define(tag, class extends HTMLElement {
          connectedCallback() { ++attaches; }
          disconnectedCallback() { ++detaches; }
          connectedMoveCallback() { ++moves; }
        });
      }
      a = doc.createElement('div');
      b = doc.createElement('div');
      if (connected) {
        doc.body.appendChild(a);
        doc.body.appendChild(b);
      }
      node = doc.createElement(custom ? tag : 'span');
      if (children) node.innerHTML = '<b>1</b>'.repeat(children);
      a.appendChild(node);
      if (observe) {
        observer = new MutationObserver(() => {});
        observer.observe(a, {childList: true});
        observer.observe(b, {childList: true});
      }
    }
    return {
      count, unit: 'moves', setup,
      run() {
        attaches = detaches = moves = 0;
        for (let i = 0; i < count; ++i) {
          const parent = (i & 1) ? a : b;
          switch (operation) {
            case 'append': parent.appendChild(node); break;
            case 'insert': parent.insertBefore(node, null); break;
            case 'atomic': parent.moveBefore(node, null); break;
          }
        }
        if (node.parentNode !== a || b.firstChild || a.firstChild !== node ||
            node.childElementCount !== children || node.isConnected !== connected)
          throw Error('Incorrect tree after reparenting');
        const records = observer ? observer.takeRecords() : [];
        if (observe && (records.length !== 2 * count ||
            records[0].removedNodes[0] !== node || records.at(-1).addedNodes[0] !== node))
          throw Error('Wrong mutation records');
        const ordinary = custom && operation !== 'atomic' ? count : 0;
        const atomic = custom && operation === 'atomic' ? count : 0;
        if (attaches !== ordinary || detaches !== ordinary || moves !== atomic)
          throw Error('Wrong custom element reactions ' + [attaches, detaches, moves]);
        return count + records.length + attaches + detaches + moves;
      },
    };
  }

  const row = doc.createElement('div');
  row.innerHTML = '<span>t</span><i>u</i>';
  const child = row.lastElementChild;
  const list = row.children;
  const nodes = row.childNodes;
  const getDocument = Object.getOwnPropertyDescriptor(window, 'document').get;
  return {
    globalDocumentRead: identity(() => document, doc),
    windowDocumentRead: identity(() => window.document, doc),
    documentGetterCall: identity(() => getDocument.call(window), doc),
    documentBodyRead: identity(() => doc.body, doc.body),
    ownerDocumentRead: identity(() => child.ownerDocument, doc),
    lastElementRead: identity(() => row.lastElementChild, child),
    rowChildrenRead: identity(() => row.children, list),
    rowIndexRead: identity(() => list[1], child),
    rowNodeIndexRead: identity(() => nodes[1], child),
    rowIndexThroughGetter: identity(() => row.children[1], child),
    rowItemThroughGetter: identity(() => row.children.item(1), child),
    createWithGlobal: create(() => document.createElement('li'), 'localName', 'li'),
    createWithLocal: create(() => doc.createElement('li'), 'localName', 'li'),
    createWithUpper: create(() => doc.createElement('LI'), 'localName', 'li'),
    createWithOptions: create(() => doc.createElement('li', {}), 'localName', 'li'),
    createWithHyphen: create(() => doc.createElement('x-item'), 'localName', 'x-item'),
    createWithText: create(() => doc.createTextNode('item'), 'data', 'item', 3),
    createWithComment: create(() => doc.createComment('item'), 'data', 'item', 8),
    moveDetachedLeaf: moved('append', false, 0, false, false),
    moveDetachedOne: moved('append', false, 1, false, false),
    moveDetachedTree: moved('append', false, 16, false, false),
    moveAttachedLeaf: moved('append', true, 0, false, false),
    moveAttachedTree: moved('append', true, 16, false, false),
    moveAttachedObserved: moved('append', true, 0, false, true),
    moveViaInsert: moved('insert', true, 0, false, false),
    movePreservingState: moved('atomic', true, 0, false, false),
    moveCustomAppend: moved('append', true, 0, true, false),
    moveCustomInsert: moved('insert', true, 0, true, false),
    moveCustomAtomic: moved('atomic', true, 0, true, false),
  };
})()
