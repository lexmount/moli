(() => {
  const rows = [], other = document.querySelector('#child').contentWindow, popup = open('about:blank', '_blank');
  if (!popup) throw Error('controlled eligibility probe requires a popup');
  const owners = [['top', globalThis], ['frame', other], ['popup', popup]];
  for (const [, owner] of owners) owner.__scriptEligibility = Object.create(null);
  const cases = ['legacy-for', 'legacy-event', 'nomodule'];
  for (const [kind, owner] of owners) for (const scenario of cases) {
    const label = `${kind}/${scenario}`;
    try {
      const doc = owner.document, script = doc.createElement('script');
      const source = `globalThis.__scriptEligibility[${JSON.stringify(label)}] = (globalThis.__scriptEligibility[${JSON.stringify(label)}] || 0) + 1;`;
      script.textContent = source;
      if (scenario.startsWith('legacy')) {
        script.setAttribute('for', scenario === 'legacy-for' ? 'other' : 'window');
        script.setAttribute('event', scenario === 'legacy-event' ? 'onclick' : 'onload');
      }
      if (scenario === 'nomodule') script.noModule = true;
      doc.body.appendChild(script);
      const firstQuiet = owners.every(([, realm]) => realm.__scriptEligibility[label] === undefined);
      script.remove();
      script.removeAttribute('for');script.removeAttribute('event');script.noModule = false;
      doc.body.appendChild(script);
      const observed = owners.map(([kind, realm]) => [kind, realm.__scriptEligibility[label] ?? null]);
      const passed = firstQuiet && owners.every(([, realm]) => realm.__scriptEligibility[label] === undefined);
      rows.push({name: label, passed, observed});script.remove();
    } catch (error) {rows.push({name: label, passed: false, error: String(error)});}
  }
  popup.close();
  globalThis.__uiEventResults = {complete: true, total: rows.length, passed: rows.filter(row => row.passed).length, rows};
  return rows.every(row => row.passed);
})()
