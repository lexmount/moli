(() => {
  const rows = [];
  const owners = [['top', globalThis], ['frame', document.querySelector('#child').contentWindow]];
  for (const [, owner] of owners) owner.__scriptEligibility = Object.create(null);
  const cases = ['disconnected-nonempty-inert', 'connected-empty-inert', 'connected-invalid-inert'];
  for (const [kind, owner] of owners) for (const scenario of cases) {
    const label = `${kind}/${scenario}`;
    try {
      const doc = owner.document, inert = doc.implementation.createHTMLDocument('inert');
      const script = inert.createElement('script');
      const source = `globalThis.__scriptEligibility[${JSON.stringify(label)}] = (globalThis.__scriptEligibility[${JSON.stringify(label)}] || 0) + 1;`;
      if (scenario === 'connected-invalid-inert') script.type = 'unsupported';
      if (scenario !== 'connected-empty-inert') script.textContent = source;
      if (scenario.startsWith('connected')) inert.body.appendChild(script);
      const firstQuiet = owners.every(([, realm]) => realm.__scriptEligibility[label] === undefined);
      script.remove();
      if (scenario === 'connected-empty-inert') script.textContent = source;
      if (scenario === 'connected-invalid-inert') script.type = '';
      doc.body.appendChild(script);
      const observed = owners.map(([kind, realm]) => [kind, realm.__scriptEligibility[label] ?? null]);
      const passed = firstQuiet && owners.every(([, realm]) => realm.__scriptEligibility[label] === (realm === owner ? 1 : undefined));
      rows.push({name: label, passed, observed});script.remove();
    } catch (error) {rows.push({name: label, passed: false, error: String(error)});}
  }
  globalThis.__uiEventResults = {complete: true, total: rows.length, passed: rows.filter(row => row.passed).length, rows};
  return rows.every(row => row.passed);
})()
