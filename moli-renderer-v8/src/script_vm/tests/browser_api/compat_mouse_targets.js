globalThis.observeCompatibilityMouseTarget = function (mode, inChild) {
  function prepareDocument(doc) {
    doc.documentElement.style.cssText = 'margin:0;padding:0';
    doc.body.style.cssText = 'margin:0;padding:0;user-select:none';
  }
  prepareDocument(document);
  let win = window;
  if (inChild) {
    const frame = document.createElement('iframe');
    frame.style.cssText = 'position:fixed;left:0;top:0;width:600px;height:420px;border:0';
    document.body.appendChild(frame);
    win = frame.contentWindow;
    prepareDocument(win.document);
  }

  const doc = win.document;
  function box(parent, style) {
    const node = doc.createElement('div');
    node.style.cssText = 'position:fixed;' + style;
    parent.appendChild(node);
    return node;
  }
  const parent = box(doc.body, 'left:30px;top:30px;width:450px;height:180px');
  const branch = box(parent, 'left:40px;top:40px;width:180px;height:150px');
  let holder = branch;
  let host;
  if (mode === 'shadow-child' || mode === 'shadow-host') {
    host = box(branch, 'left:40px;top:40px;width:180px;height:150px');
    holder = host.attachShadow({mode: mode === 'shadow-child' ? 'open' : 'closed'});
  }
  const source = box(holder, 'left:50px;top:50px;width:100px;height:100px;background:#acf');
  const expected = mode === 'parent' ? parent : mode === 'shadow-child' ? host : branch;
  const removed = mode === 'parent' ? branch : mode === 'shadow-host' ? host : source;

  const observations = [];
  source.addEventListener('pointerdown', event => {
    observations.push(['pointerdown', event.target === source, event.isTrusted]);
    removed.remove();
  });
  expected.addEventListener('mousedown', event => {
    observations.push([
      'mousedown',
      event.target === expected,
      event.composedPath()[0] === expected,
      event instanceof win.MouseEvent,
      event.isTrusted,
      event.view === win,
      event.button,
      event.buttons,
      event.clientX,
      event.clientY,
    ]);
  });
  return () => observations;
};
