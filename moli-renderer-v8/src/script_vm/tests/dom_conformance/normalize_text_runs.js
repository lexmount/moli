(() => {
  const child = document.getElementById('child').contentWindow;
  const documents = [
    ['main', document],
    ['iframe', child.document],
    ['windowless', document.implementation.createHTMLDocument('')],
    ['xml', document.implementation.createDocument(null, 'root')],
  ];
  const failures = [];
  let checks = 0;
  const check = (name, condition, details) => {
    checks++;
    if (!condition) failures.push({ name, details });
  };
  for (const [context, doc] of documents) {
    for (const [entry, normalize] of [
      ['own', (node) => node.normalize()],
      ['top', (node) => Node.prototype.normalize.call(node)],
      ['iframe', (node) => child.Node.prototype.normalize.call(node)],
    ]) {
      for (const values of [
        ['ab', 'cd', 'ef'],
        ['', 'a', '', 'b', ''],
        ['', '', ''],
        ['a', ''],
        ['a', '', 'b'],
        ['a', '', '', 'b', '', ''],
        ['only'],
        [],
      ]) {
        const parent = doc.createElement('container');
        values.forEach((value) => parent.appendChild(doc.createTextNode(value)));
        const first = values.findIndex((value) => value.length > 0);
        normalize(parent);
        const label = `${context}/${entry}/${JSON.stringify(values)}`;
        check(
          `${label}/contents`,
          parent.textContent === values.join('') && parent.childNodes.length === (first < 0 ? 0 : 1),
        );
      }
      const container = doc.createElement('container');
      const left = container.appendChild(doc.createTextNode('a'));
      container.appendChild(doc.createTextNode(''));
      const comment = container.appendChild(doc.createComment(''));
      const nested = container.appendChild(doc.createElement('nested'));
      nested.append(doc.createTextNode('x'), doc.createTextNode('y'));
      const right = container.appendChild(doc.createTextNode('b'));
      normalize(container);
      check(
        `${context}/${entry}/separate-runs`,
        container.childNodes.length === 4 &&
          left.data === 'a' &&
          right.data === 'b' &&
          comment.parentNode === container &&
          nested.childNodes.length === 1 &&
          nested.textContent === 'xy',
      );
    }
    if (context === 'xml') {
      const parent = doc.createElement('container');
      parent.append(doc.createTextNode('a'), doc.createCDATASection(''), doc.createTextNode('b'));
      parent.normalize();
      check('xml/cdata-separates-runs', parent.childNodes.length === 3);
    }
  }
  if (failures.length) throw new Error(JSON.stringify(failures[0]));
  return checks;
})();
