(() => {
  const EventConstructor = Event;
  const mainBody = document.body;
  const parser = new DOMParser();
  const parsed = () => parser.parseFromString('<title>old</title><p>old</p>', 'text/html');
  const unsafe = () => Document.parseHTMLUnsafe('<p>old</p>');
  const sources = [
    ['implementation', document.implementation.createHTMLDocument('old')],
    ['DOMParser', parsed()],
    ['parseHTMLUnsafe', unsafe()],
    ['live shallow clone', document.cloneNode()],
    ['live deep clone', document.cloneNode(true)],
    ['DOMParser shallow clone', parsed().cloneNode()],
    ['DOMParser deep clone', parsed().cloneNode(true)],
    ['unsafe shallow clone', unsafe().cloneNode()],
    ['unsafe deep clone', unsafe().cloneNode(true)],
  ];
  const failures = [];
  let checks = 0;
  function equal(label, actual, expected) {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  }
  for (const [name, doc] of sources) {
    try {
      const originalURL = doc.URL;
      equal(name + ' open receiver', doc.open() === doc, true);
      equal(name + ' open clears all children', doc.childNodes.length, 0);
      equal(name + ' open readyState', doc.readyState, 'loading');
      equal(name + ' open resets mode', doc.compatMode, 'CSS1Compat');
      equal(name + ' open keeps URL', doc.URL, originalURL);
      doc.write('<!doctype html><html><head><title>written</title></head><body><section id="host"><template shadowrootmode="open"><span>shadow</span></template><b id="keep">light</b>');
      equal(name + ' document title', doc.title, 'written');
      equal(name + ' document doctype', doc.doctype?.name, 'html');
      equal(name + ' write retains loading', doc.readyState, 'loading');
      const host = doc.getElementById('host');
      const keep = doc.getElementById('keep');
      let listenerCalls = 0;
      keep.addEventListener('probe', () => listenerCalls++);
      const observer = new MutationObserver(() => {});
      observer.observe(host, {childList: true});
      doc.write('<i id="ta');
      doc.write('il">tail</i></section>');
      const tail = doc.getElementById('tail');
      equal(name + ' streamed token', tail?.textContent, 'tail');
      equal(name + ' tree builder insertion point', tail?.parentNode === host, true);
      equal(name + ' existing node identity', doc.getElementById('keep') === keep, true);
      keep.dispatchEvent(new EventConstructor('probe'));
      equal(name + ' existing listener identity', listenerCalls, 1);
      equal(name + ' parser insert is observable', observer.takeRecords().some(record => Array.from(record.addedNodes).includes(tail)), true);
      observer.disconnect();
      const priorEvent = globalThis.Event;
      globalThis.Event = function() { throw new Error('author Event constructor called'); };
      try { doc.close(); } finally { globalThis.Event = priorEvent; }
      equal(name + ' close readiness', doc.readyState, 'complete');
      const closedRoot = doc.documentElement;
      doc.close();
      equal(name + ' repeated close keeps tree', doc.documentElement === closedRoot, true);
      doc.writeln('<p id="replacement">new</p>');
      equal(name + ' implicit open replaces previous tree', doc.getElementById('keep'), null);
      equal(name + ' implicit open creates body', doc.body?.textContent, 'new\n');
      doc.close();
      doc.open();
      doc.write('<script>globalThis.__windowlessStreamScriptRan = true;</scr' + 'ipt>');
      doc.close();
      equal(name + ' scripts remain inert', globalThis.__windowlessStreamScriptRan, undefined);
      equal(name + ' main Document unchanged', document.body === mainBody, true);
      equal(name + ' no browsing context', doc.defaultView, null);
    } catch (error) {
      equal(name + ' unexpected exception', error.name + ': ' + error.message, null);
    }
  }
  return {checks, failures};
})()
