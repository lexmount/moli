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
    if (!expected || (type !== null && expected.nodeType !== type)) throw Error('Missing document child');
    return {
      count: reads, unit: 'reads',
      run() {
        let same = 0;
        for (let i = 0; i < reads; ++i) same += get() === expected;
        if (same !== reads) throw Error('Document child changed identity');
        return same;
      },
    };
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
    get rowIndexWithFactory() {
      return withRow((row, child, list) => read(() => list[1], child));
    },
  };
})()
