(async () => {
  const result = {checks: 0, failures: [], scenarios: []};
  const check = (name, actual, expected = true) => {
    result.checks++;
    if (actual !== expected) result.failures.push({name, actual, expected});
  };
  const root = Object.getOwnPropertyDescriptor(document, 'location');
  const constructed = Object.getOwnPropertyDescriptor(new Document(), 'location');
  function inactive(name, doc, own, errorConstructor) {
    check(name + ':null', doc.location === null);
    const accessors = [['own', own, errorConstructor], ['constructed', constructed, TypeError]];
    // Chromium's HTMLDocument accessor does not accept an XML Document.
    if (doc.contentType === 'text/html') accessors.push(['root', root, TypeError]);
    for (const [label, descriptor, expectedError] of accessors) {
      check(name + ':' + label + ':descriptor', !!descriptor);
      if (!descriptor) continue;
      check(name + ':' + label + ':getter', descriptor.get.call(doc) === null);
      let conversions = 0, error;
      try { descriptor.set.call(doc, {toString() { conversions++; return '#detached'; }}); }
      catch (caught) { error = caught; }
      check(name + ':' + label + ':setter-error', error instanceof expectedError);
      check(name + ':' + label + ':no-conversion', conversions, 0);
    }
  }
  check('root-location', document.location === window.location);
  check('constructed-getter-on-root', constructed.get.call(document) === window.location);
  for (const [label, doc] of [
    ['constructor', new Document()],
    ['html', document.implementation.createHTMLDocument('')],
    ['parser', new DOMParser().parseFromString('<p>parsed</p>', 'text/html')],
    ['clone', document.cloneNode(false)],
  ]) {
    inactive(label, doc, Object.getOwnPropertyDescriptor(doc, 'location'), TypeError);
    result.scenarios.push(label);
  }
  return result;
})()
