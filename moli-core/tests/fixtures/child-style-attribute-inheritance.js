async function() {
  const blank = document.createElement('iframe');
  document.body.append(blank);
  const srcdoc = document.createElement('iframe');
  const loaded = new Promise(resolve => srcdoc.onload = resolve);
  srcdoc.srcdoc = '<!doctype html><body>Child';
  document.body.append(srcdoc);
  await loaded;

  // Neither child should pick up a policy delivered after its creation.
  const meta = document.createElement('meta');
  meta.httpEquiv = 'Content-Security-Policy';
  meta.content = "style-src-attr 'none'";
  document.head.append(meta);

  const rows = [blank, srcdoc].map(frame => {
    const doc = frame.contentDocument;
    const violations = [];
    doc.addEventListener('securitypolicyviolation', event => {
      violations.push([event.disposition, event.target === doc ? 'document' : event.target.id]);
    });
    const target = doc.body.appendChild(doc.createElement('div'));
    target.id = 'connected';
    target.setAttribute('style', 'margin-left: 7px');
    const removed = doc.body.appendChild(doc.createElement('div'));
    removed.setAttribute('style', 'padding: 1px');
    removed.remove();
    return {margin: frame.contentWindow.getComputedStyle(target).marginLeft, violations};
  });

  // A later violation on the same task queue lets both child queues drain.
  const reported = new Promise(resolve =>
    document.addEventListener('securitypolicyviolation', resolve, {once:true}));
  document.body.setAttribute('style', 'padding: 1px');
  await reported;
  return rows;
}
