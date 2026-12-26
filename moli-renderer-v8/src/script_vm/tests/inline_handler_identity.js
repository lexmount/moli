(() => {
  const checks = [];
  const check = (name, passed, details = '') => checks.push({name, passed: !!passed, details});
  const owners = [
    ['root', globalThis],
    ['child', document.querySelector('iframe').contentWindow],
  ];
  for (const [label, owner] of owners) {
    const doc = owner.document;
    for (const namespace of ['html', 'svg']) {
      const node = namespace === 'html' ? doc.createElement('button')
        : doc.createElementNS('http://www.w3.org/2000/svg', 'rect');
      const source = 'return "original";';
      node.setAttribute('onclick', source);
      Object.defineProperty(node, 'getAttribute', {value() { throw Error('author getAttribute'); }});
      const handler = node.onclick;
      const prefix = `${label}:${namespace}:`;
      check(prefix + 'compiled', typeof handler === 'function');
      check(prefix + 'callee-realm', typeof handler === 'function' && handler instanceof owner.Function);
      check(prefix + 'cached-identity', node.onclick === handler);
      node.setAttribute('onclick', 'return "replacement";');
      const replacement = node.onclick;
      check(prefix + 'replacement', typeof replacement === 'function' && replacement !== handler && replacement.call(node) === 'replacement');
      node.removeAttribute('onclick');
      check(prefix + 'removal', node.onclick === null);
    }
  }
  globalThis.__uiEventResults = {complete: true, checks, total: checks.length, passed: checks.filter(row => row.passed).length};
  return checks.every(row => row.passed);
})()
