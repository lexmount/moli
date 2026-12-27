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
    }
  }
  if (failures.length) throw new Error(JSON.stringify(failures[0]));
  return checks;
})();
