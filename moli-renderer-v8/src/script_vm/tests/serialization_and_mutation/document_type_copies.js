(() => {
  const checks = [];
  const check = (name, actual, expected) => checks.push({name, actual, expected, passed: JSON.stringify(actual) === JSON.stringify(expected)});
  const observe = (name, action, expected) => { let actual; try { actual = action(); } catch (error) { actual = {exception: error.name}; } check(name, actual, expected); };
  const quote = id => (id.includes('"') ? "'" : '"') + id + (id.includes('"') ? "'" : '"');
  const markup = ([name, pub, sys]) => '<!DOCTYPE ' + name + (pub ? ' PUBLIC ' + quote(pub) : sys ? ' SYSTEM' : '') + (sys ? ' ' + quote(sys) : '') + '>';
  const fields = node => [node.name, node.nodeName, node.publicId, node.systemId];
  const cases = [
    ['root', '', ''],
    ['', '', ''],
    ['root', '', 's'],
    ['root', '', "s'b"],
    ['\uFFFD', '\uFFFD', '\uFFFD'],
    ['😀', '😀', '😀'],
    ['root', '&<>\t\n\r', '&<>\t\n\r'],
  ];
  const frame = document.createElement('iframe'); document.body.appendChild(frame);
  try {
    const realms = [['main', window], ['iframe', frame.contentWindow]];
    for (const [ownerName, owner] of realms) {
      const documents = [
        ['live', owner.document], ['html', owner.document.implementation.createHTMLDocument('')],
        ['xml', owner.document.implementation.createDocument(null, 'root')],
        ['parsed-html', new owner.DOMParser().parseFromString('<!doctype html><body>', 'text/html')],
        ['parsed-xml', new owner.DOMParser().parseFromString('<root/>', 'application/xml')],
        ['new-document', new owner.Document()],
      ];
      for (const [docName, doc] of documents) for (const [calleeName, callee] of realms) {
        const prefix = `${ownerName}/${docName}/${calleeName}`;
        const create = callee.DOMImplementation.prototype.createDocumentType;
        const serialize = node => callee.XMLSerializer.prototype.serializeToString.call(new callee.XMLSerializer(), node);
        for (const [index, input] of cases.entries()) {
          const label = prefix + '/' + index;
          const expected = [input[0], input[0], input[1], input[2]];
          const node = create.call(doc.implementation, ...input);
          check(label + '/fields', fields(node), expected);
          check(label + '/owner', [node.ownerDocument === doc, node instanceof owner.DocumentType], [true, true]);
          check(label + '/serialize', serialize(node), markup(input));
          for (const deep of [false, true]) {
            observe(label + '/clone-' + deep, () => {
              const clone = callee.Node.prototype.cloneNode.call(node, deep);
              return [fields(clone), node.isEqualNode(clone), clone !== node, clone.ownerDocument === doc];
            }, [expected, true, true, true]);
          }
        }
      }
    }
    globalThis.__uiEventResults = {complete: true, total: checks.length, passed: checks.filter(row => row.passed).length, checks};
    return true;
  } finally { frame.remove(); }
})()
