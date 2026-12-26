(() => {
  const checks = [];
  const check = (name, actual, expected) => {
    checks.push({name, passed: JSON.stringify(actual) === JSON.stringify(expected), actual, expected});
  };
  const capture = (action, sentinel) => {
    try { action(); return null; }
    catch (error) { return error === sentinel ? 'sentinel' : error.name; }
  };
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const realms = [['main', window], ['iframe', frame.contentWindow]];
  try {
    for (const [realmName, w] of realms) {
      const docs = [
        ['live', w.document],
        ['html', w.document.implementation.createHTMLDocument('')],
        ['xml', w.document.implementation.createDocument(null, 'root')],
        ['parsed', new w.DOMParser().parseFromString('<root/>', 'application/xml')],
      ];
      for (const [docName, doc] of docs) {
        for (const [method, namespace, name, expectedError] of [
          ['setAttribute', null, 'x y', 'InvalidCharacterError'],
          ['setAttributeNS', 'urn:test', 'x y', 'InvalidCharacterError'],
          ['setAttributeNS', null, 'p:name', 'NamespaceError'],
          ['setAttributeNS', 'urn:test', 'xml:name', 'NamespaceError'],
        ]) {
          for (const shape of ['plain', 'throw', 'symbol', 'primitive-throw']) {
            const element = doc.createElement('div');
            const records = new w.MutationObserver(() => {});
            records.observe(element, {attributes: true});
            const log = [];
            const sentinel = {};
            const value = shape === 'symbol' ? Symbol('value') :
              shape === 'primitive-throw' ? {[Symbol.toPrimitive](hint) {log.push(hint); throw sentinel;}} :
              {toString() {log.push('value'); if (shape === 'throw') throw sentinel; return 'ok';}};
            const args = method === 'setAttribute' ? [name, value] : [namespace, name, value];
            const error = capture(() => element[method](...args), sentinel);
            const expectedLog = shape === 'symbol' ? [] : [shape === 'primitive-throw' ? 'string' : 'value'];
            const expected = shape === 'symbol' ? 'TypeError' : shape.includes('throw') ? 'sentinel' : expectedError;
            const label = `${realmName}/${docName}/${method}/${name}/${shape}`;
            check(label + '/order', [log, error], [expectedLog, expected]);
            check(label + '/mutation', [element.attributes.length, records.takeRecords().length], [0, 0]);
            records.disconnect();
          }
        }
      }
    }
  } finally { frame.remove(); }
  globalThis.__uiEventResults = {complete: true, total: checks.length, passed: checks.filter(row => row.passed).length, checks};
  return checks.every(row => row.passed);
})();
