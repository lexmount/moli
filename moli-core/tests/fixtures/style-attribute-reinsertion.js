async function() {
  const parsed = document.getElementById('parsed');
  const container = document.createElement('div');
  container.innerHTML = '<div id="fragment" style="margin-left:7px"></div>';
  const fragment = document.body.appendChild(container.firstChild);
  const created = document.body.appendChild(document.createElement('div'));
  created.id = 'created';
  created.setAttribute('style', 'margin-left:7px');
  const targets = [parsed, fragment, created];
  const margins = () => targets.map(el => getComputedStyle(el).marginLeft);
  const before = margins();
  const barrier = document.body.appendChild(document.createElement('span'));
  const violations = [];
  const reported = new Promise(resolve => {
    document.addEventListener('securitypolicyviolation', e => {
      if (e.target === barrier) resolve();
      else violations.push(e.target.id);
    });
  });

  const meta = document.createElement('meta');
  meta.httpEquiv = 'Content-Security-Policy';
  meta.content = "style-src-attr 'none'";
  document.head.append(meta);
  for (const el of targets) {
    el.remove();
    document.body.append(el);
  }
  const reinserted = margins();
  const clone = document.body.appendChild(parsed.cloneNode(true));
  clone.id = 'clone';
  // A new value checks the current policy. Cloning and importing copy both
  // the attempted DOM text and the declarations that survived the check.
  created.setAttribute('style', 'margin-left:9px');
  const imported = document.body.appendChild(document.importNode(created, true));
  imported.id = 'imported';
  const copied = [getComputedStyle(clone).marginLeft, getComputedStyle(imported).marginLeft,
                  imported.getAttribute('style')];
  clone.style.marginLeft = '11px';
  imported.style.marginLeft = '12px';
  barrier.setAttribute('style', 'padding:1px');
  await reported;
  const rewritten = margins();
  const raw = created.getAttribute('style');
  const specified = created.style.marginLeft;
  created.style.color = 'green';
  const cssom = getComputedStyle(created).marginLeft;
  created.removeAttribute('style');
  return {before, reinserted, copied, rewritten, raw, specified, cssom,
          cleared: getComputedStyle(created).marginLeft, violations};
}
