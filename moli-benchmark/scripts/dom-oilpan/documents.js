// Use the same getter on the primary document and on a factory document.
// The direct access also pays the legacy named-property interceptor.
(() => {
  const doc = document;
  const factory = () => doc.implementation.createHTMLDocument('title');
  const getter = key => Object.getOwnPropertyDescriptor(Document.prototype, key).get;
  const getBody = getter('body');
  const getHead = getter('head');
  const getRoot = getter('documentElement');
  const reads = 32768;
  if (!doc.head) doc.documentElement.insertBefore(doc.createElement('head'), doc.body);

  function read(get, expected, type = 1) {
    if (expected == null || (type !== null && expected.nodeType !== type)) throw Error('Missing document child');
    return {
      count: reads, unit: 'reads',
      run() {
        let same = 0;
        for (let i = 0; i < reads; ++i) same += get() === expected;
        if (same !== reads) throw Error('Document read returned an unexpected value');
        return same;
      },
    };
  }

  function optionCount(owner, count) {
    const select = owner.createElement('select');
    select.innerHTML = '<option></option>'.repeat(count);
    return read(() => select.length, count, null);
  }

  function options(owner, get, index = 0) {
    const select = owner.createElement('select');
    select.innerHTML = '<option id="first"></option>' + '<option></option>'.repeat(127);
    const expected = select.children[index];
    return read(() => get(select), expected);
  }

  // Object.keys discovers the cases without running their getters.
  // Keep factory allocation out of both primary controls and timed loops.
  function inert(get, type = 1) {
    const other = factory();
    return read(() => get(other), get(other), type);
  }

  function withFactory(make) {
    const other = factory();
    return {other, ...make()};
  }

  function withRow(make) {
    return withFactory(() => {
      const row = doc.createElement('div');
      row.innerHTML = '<span>t</span><i>u</i>';
      return make(row, row.lastElementChild, row.children);
    });
  }

  // Include wrapper construction, with the document and parser outside the timer.
  function allocate(make, count = 2048, unit = 'nodes') {
    return {
      count, unit,
      run() {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += make() != null;
        if (hits !== count) throw Error('Detached allocation failed');
        return hits;
      },
    };
  }

  function create(tag) {
    const other = factory();
    return allocate(() => other.createElement(tag));
  }

  function swap() {
    const scratch = doc.implementation.createHTMLDocument('temporary');
    const first = scratch.body;
    const alternative = scratch.createElement('body');
    const count = 1024;
    return {
      count, unit: 'replacements',
      run() {
        let same = 0;
        for (let i = 0; i < count; ++i) {
          const next = i & 1 ? first : alternative;
          scratch.body = next;
          same += scratch.body === next;
        }
        if (same !== count || alternative.parentNode) throw Error('Stale body after mutation');
        return same;
      },
    };
  }

  return {
    get detachedElementCreate() { return create('section'); },
    get detachedInputCreate() { return create('input'); },
    get detachedAnchorCreate() { return create('a'); },
    get detachedFormCreate() { return create('form'); },
    get detachedSelectCreate() { return create('select'); },
    get detachedTextCreate() {
      const other = factory();
      return allocate(() => other.createTextNode('x'));
    },
    get detachedDOMParser() {
      const parser = new DOMParser();
      const html = '<body>' + '<div><input><a></a></div>'.repeat(20);
      return allocate(() => parser.parseFromString(html, 'text/html').body, 12, 'documents');
    },
    documentRootRead: read(() => doc.documentElement, doc.documentElement),
    documentHeadRead: read(() => doc.head, doc.head),
    documentRootGetter: read(() => getRoot.call(doc), doc.documentElement),
    documentHeadGetter: read(() => getHead.call(doc), doc.head),
    documentBodyGetter: read(() => getBody.call(doc), doc.body),
    get inertRootRead() { return inert(d => d.documentElement); },
    get inertHeadRead() { return inert(d => d.head); },
    get inertBodyRead() { return inert(d => d.body); },
    get inertDoctypeRead() { return inert(d => d.doctype, 10); },
    get inertBodyGetter() { return inert(d => getBody.call(d)); },
    get inertBodyReplace() { return swap(); },
    get documentBodyWithFactory() {
      return withFactory(() => read(() => doc.body, doc.body));
    },
    get documentBodyGetterWithFactory() {
      return withFactory(() => read(() => getBody.call(doc), doc.body));
    },
    get documentRootWithFactory() {
      return withFactory(() => read(() => doc.documentElement, doc.documentElement));
    },
    get lastElementWithFactory() {
      return withRow((row, child) => read(() => row.lastElementChild, child));
    },
    get ownerDocumentWithFactory() {
      return withRow((row, child) => read(() => child.ownerDocument, doc, 9));
    },
    get rowChildrenWithFactory() {
      return withRow((row, child, list) => read(() => row.children, list, null));
    },
    get emptySelectLength() { return optionCount(doc, 0); },
    get inertEmptySelectLength() { return optionCount(factory(), 0); },
    get selectLength128() { return optionCount(doc, 128); },
    get selectFirstIndex() { return options(doc, s => s[0]); },
    get selectFirstItem() { return options(doc, s => s.item(0)); },
    get selectFirstNamed() { return options(doc, s => s.namedItem('first')); },
    get selectLastIndex() { return options(doc, s => s[127], 127); },
    get inertSelectFirstIndex() { return options(factory(), s => s[0]); },
    get rowIndexWithFactory() {
      return withRow((row, child, list) => read(() => list[1], child));
    },
  };
})()
