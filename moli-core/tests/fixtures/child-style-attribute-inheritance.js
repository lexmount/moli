async function() {
  const blank = document.createElement('iframe');
  document.body.append(blank);
  const srcdoc = document.createElement('iframe');
  const loaded = new Promise(resolve => srcdoc.onload = resolve);
  srcdoc.srcdoc = '<!doctype html><body>Child';
  document.body.append(srcdoc);
  await loaded;

  const popup = window.open();
  // Existing documents retain the policies captured at creation.
  const meta = document.createElement('meta');
  meta.httpEquiv = 'Content-Security-Policy';
  meta.content = "style-src-attr 'none'";
  document.head.append(meta);

  const rows = [blank.contentWindow, srcdoc.contentWindow, popup].map(w => {
    const doc = w.document;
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
    return {margin: w.getComputedStyle(target).marginLeft, violations};
  });

  // A later violation on the same task queue fences earlier notifications.
  const reported = new Promise(resolve =>
    document.addEventListener('securitypolicyviolation', resolve, {once:true}));
  document.body.setAttribute('style', 'padding: 1px');
  await reported;
  popup.close();
  return rows;
}
