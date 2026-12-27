(() => {
  const checks = [];
  const check = (name, run) => {
    try { checks.push({name, passed: run() === true}); }
    catch (error) { checks.push({name, passed: false, error: String(error)}); }
  };
  const child = document.querySelector('iframe').contentWindow;
  for (const [realmName, realm] of [['top', globalThis], ['child', child]]) {
    const proto = realm.DOMTokenList.prototype;
    for (const name of ['item', 'contains', 'add', 'remove', 'toggle', 'replace', 'supports', 'toString']) {
      check(`${realmName} own method ${name}`, () => {
        const d = Object.getOwnPropertyDescriptor(proto, name);
        return d.enumerable && d.configurable && d.writable && typeof d.value === 'function';
      });
    }
    check(`${realmName} array intrinsic identity retained`, () => ['entries','keys','values','forEach'].every(name => proto[name] === realm.Array.prototype[name]) && proto[realm.Symbol.iterator] === realm.Array.prototype.values);
  }
  const failed = checks.find(row => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
