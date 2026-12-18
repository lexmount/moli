(() => {
  const checks = [];
  const check = (name, actual, expected) => {
    checks.push({name, actual, expected, passed: JSON.stringify(actual) === JSON.stringify(expected)});
  };
  const fields = node => [node.name, node.nodeName, node.publicId, node.systemId];
  const frame = document.body.appendChild(document.createElement('iframe'));
  try {
    const realms = [window, frame.contentWindow];
    for (const owner of realms) {
      const detached = owner.document.implementation.createDocument(null, 'root');
      for (const doc of [owner.document, detached]) {
        for (const caller of realms) {
          const method = caller.DOMImplementation.prototype.createDocumentType;
          const values = ['root', 'p\uD800', 's\uDC00'];
          const expected = [values[0], ...values];
          const doctype = method.call(doc.implementation, ...values);
          check('constructor fields', fields(doctype), expected);
          check('constructor owner', [doctype.ownerDocument === doc, doctype instanceof owner.DocumentType], [true, true]);
          const clone = caller.Node.prototype.cloneNode.call(doctype, true);
          check('clone fields', [fields(clone), clone.ownerDocument === doc, clone.isEqualNode(doctype)], [expected, true, true]);
          const target = owner.document.implementation.createDocument(null, 'target');
          const imported = target.importNode(doctype, true);
          check('import fields', [fields(imported), imported.ownerDocument === target, imported.isEqualNode(doctype)], [expected, true, true]);
          target.insertBefore(imported, target.documentElement);
          check('connected fields', fields(target.doctype), expected);
          const distinct = method.call(doc.implementation, 'root', 'p\uD801', values[2]);
          check('native identity distinguishes surrogate units', doctype.isEqualNode(distinct), false);
        }
      }
    }
  } finally { frame.remove(); }
  globalThis.__documentTypeCopyChecks = checks;
})()
