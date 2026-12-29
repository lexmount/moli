(() => {
  const checks = [];
  const observe = (action, realm) => {
    try {
      return action();
    } catch (error) {
      return { name: error.name, code: error.code, realm: error instanceof realm.DOMException };
    }
  };
  const check = (name, action, expected, realm) => {
    const actual = observe(action, realm);
    checks.push({ name, actual, expected, passed: JSON.stringify(actual) === JSON.stringify(expected) });
  };
  const htmlNS = 'http://www.w3.org/1999/xhtml';
  const escape = (value) =>
    value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
  const escapeAttr = (value) =>
    escape(value)
      .replaceAll('"', '&quot;')
      .replaceAll('\t', '&#9;')
      .replaceAll('\n', '&#10;')
      .replaceAll('\r', '&#13;');
  const values = [
    ['', true],
    ['text &<>', true],
    ['\t\n\r', true],
    ['\uD7FF\uE000\uFFFD', true],
    ['\u{10000}\u{10FFFF}', true],
    ['\u007F\u0085\uFDD0\u{1FFFE}', true],
  ].map(([value]) => value);
  const frame = document.getElementById('child');
  const realms = [
    ['main', window],
    ['iframe', frame.contentWindow],
  ];
  for (const [ownerName, owner] of realms) {
    const docs = [
      ['xml', owner.document.implementation.createDocument(null, 'root')],
      ['parsed', new owner.DOMParser().parseFromString('<root/>', 'application/xml')],
      [
        'xhtml',
        new owner.DOMParser().parseFromString(`<html xmlns="${htmlNS}"/>`, 'application/xhtml+xml'),
      ],
    ];
    for (const [docName, doc] of docs) {
      const serializer = new owner.XMLSerializer();
      const root = () => doc.createElementNS(null, 'root');
      for (const [index, value] of values.entries()) {
        const node = root();
        const text = doc.createTextNode(value);
        node.appendChild(text);
        const attribute = root();
        attribute.setAttribute('v', value);
        const comment = root();
        comment.appendChild(doc.createComment(value));
        const cdata = root();
        const section = doc.createCDATASection('');
        section.data = value;
        cdata.appendChild(section);
        const prefix = `${ownerName}/${docName}/char-${index}`;
        for (const [calleeName, callee] of realms) {
          const inner = Object.getOwnPropertyDescriptor(callee.Element.prototype, 'innerHTML').get;
          const outer = Object.getOwnPropertyDescriptor(callee.Element.prototype, 'outerHTML').get;
          check(`${prefix}/${calleeName}/text-inner`, () => inner.call(node), escape(value), callee);
          check(
            `${prefix}/${calleeName}/text-outer`,
            () => outer.call(node),
            `<root>${escape(value)}</root>`,
            callee,
          );
          check(
            `${prefix}/${calleeName}/attribute-outer`,
            () => outer.call(attribute),
            `<root v="${escapeAttr(value)}"/>`,
            callee,
          );
          check(
            `${prefix}/${calleeName}/comment-inner`,
            () => inner.call(comment),
            `<!--${value}-->`,
            callee,
          );
          // DOM Parsing's CDATASection algorithm does not inspect the flag.
          check(
            `${prefix}/${calleeName}/cdata-inner`,
            () => inner.call(cdata),
            `<![CDATA[${value}]]>`,
            callee,
          );
        }
        check(
          `${prefix}/permissive-text`,
          () => serializer.serializeToString(node),
          `<root>${escape(value)}</root>`,
          owner,
        );
        check(
          `${prefix}/permissive-attribute`,
          () => serializer.serializeToString(attribute),
          `<root v="${escapeAttr(value)}"/>`,
          owner,
        );
        check(`${prefix}/preserved-data`, () => text.data, value, owner);
      }
    }
  }
  const failed = checks.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
