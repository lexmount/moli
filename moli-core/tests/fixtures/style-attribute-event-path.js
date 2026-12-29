async function() {
  const popup = window.open();
  const blank = document.body.appendChild(document.createElement('iframe'));
  const srcdoc = document.createElement('iframe');
  const loaded = new Promise(resolve => srcdoc.onload = resolve);
  srcdoc.srcdoc = '<!doctype html><body>Child';
  document.body.append(srcdoc);
  await loaded;
  const results = {};
  const barrier = document.body.appendChild(document.createElement('span'));
  try {
    for (const [name, w] of Object.entries({
      main: window, blank: blank.contentWindow, srcdoc: srcdoc.contentWindow, popup
    })) {
      const doc = w.document;
      const meta = doc.createElement('meta');
      meta.httpEquiv = 'Content-Security-Policy';
      meta.content = "style-src-attr 'none'";
      doc.head.append(meta);

      const element = doc.body.appendChild(doc.createElement('div'));
      const removed = doc.body.appendChild(doc.createElement('div'));
      const events = [];
      const targets = new Map([[element, 'element'], [doc, 'document'], [w, 'window']]);
      const record = e => {
        if (e.target === barrier) return;
        events.push([targets.get(e.currentTarget), e.eventPhase, targets.get(e.target)]);
      };
      const type = 'securitypolicyviolation';
      w.addEventListener(type, record, true);
      for (const target of targets.keys()) target.addEventListener(type, record);
      element.setAttribute('style', 'margin-left: 7px');
      removed.setAttribute('style', 'padding: 1px');
      removed.remove();
      // An ordinary event uses the same Window boundary, including once
      // listeners in capture and propagation stopped at the Document.
      const phases = [];
      const observe = e => phases.push([e.eventPhase, e.composedPath().at(-1) === w]);
      w.addEventListener('probe', observe, {capture: true, once: true});
      w.addEventListener('probe', observe);
      doc.addEventListener('probe', e => e.stopPropagation(), {once: true});
      element.dispatchEvent(new w.Event('probe', {bubbles: true}));
      element.dispatchEvent(new w.Event('probe', {bubbles: true}));
      results[name] = {margin: w.getComputedStyle(element).marginLeft, events, phases};
    }
    // A final violation lets all earlier tasks run even if their targets are wrong.
    const done = new Promise(resolve => barrier.addEventListener('securitypolicyviolation',
      e => { e.stopPropagation(); resolve(); }, {once: true}));
    barrier.setAttribute('style', 'padding: 1px');
    await done;
    return results;
  } finally {
    popup.close();
  }
}
