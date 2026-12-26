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
  for (const mode of ['remove', 'replace']) {
    const iframe = document.createElement('iframe');
    const initialLoad = new Promise(resolve => { iframe.onload = resolve; });
    iframe.src = '/compat/child-dynamic-markup-document?markup=child';
    document.body.appendChild(iframe);
    await initialLoad;
    try {
      const doc = iframe.contentDocument;
      const own = Object.getOwnPropertyDescriptor(doc, 'location');
      const typeError = iframe.contentWindow.TypeError;
      const originalURL = doc.URL;
      check(mode + ':active', doc.location === iframe.contentWindow.location);
      if (mode === 'remove') {
        iframe.remove();
      } else {
        const loaded = new Promise(resolve => { iframe.onload = resolve; });
        iframe.src = '/compat/child-dynamic-markup-document?markup=replacement';
        await loaded;
        check(mode + ':fresh-document', iframe.contentDocument !== doc);
        check(mode + ':active-replacement', iframe.contentDocument.location === iframe.contentWindow.location);
      }
      inactive(mode, doc, own, typeError);
      check(mode + ':retained-url', doc.URL, originalURL);
      result.scenarios.push(mode);
    } finally {
      iframe.remove();
    }
  }
  return result;
})()
