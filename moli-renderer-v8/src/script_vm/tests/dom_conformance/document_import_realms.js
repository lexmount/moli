(() => {
  const realms = [window, document.querySelector('#child').contentWindow];
  let cases = 0;
  for (const [ci, caller] of realms.entries()) {
    const importNode = caller.Document.prototype.importNode;
    for (const [oi, owner] of realms.entries()) {
      const documents = {
        live: owner.document,
        html: owner.document.implementation.createHTMLDocument(''),
        xml: owner.document.implementation.createDocument(null, 'root'),
        parsed: new owner.DOMParser().parseFromString('<root/>', 'application/xml'),
        fresh: new owner.Document(),
      };
      for (const [si, {document: source}] of realms.entries()) {
        const inputs = [
          ['Text', source.createTextNode('text')],
          ['Comment', source.createComment('comment')],
          ['HTMLElement', source.createElement('b')],
          ['Attr', source.createAttribute('data-test')],
          ['ProcessingInstruction', source.createProcessingInstruction('pi', 'data')],
          ['DocumentFragment', source.createDocumentFragment()],
        ];
        for (const [name, doc] of Object.entries(documents)) {
          for (const [type, node] of inputs) {
            const result = importNode.call(doc, node, true);
            if (result === node || result.ownerDocument !== doc ||
                Object.getPrototypeOf(result) !== owner[type].prototype ||
                result.nodeValue !== node.nodeValue || node.ownerDocument !== source) {
              throw Error([ci, oi, si, name, type].join('/'));
            }
            cases++;
          }
        }
      }
    }
  }
  return cases;
})()
