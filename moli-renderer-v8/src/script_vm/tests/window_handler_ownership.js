(() => {
  const child = document.getElementById('child').contentWindow;
  const owners = [window, child];
  const names = ['onload', 'onresize', 'onerror', 'onmessageerror',
    'onunhandledrejection', 'onrejectionhandled'];
  const rows = [];
  function check(name, expected, run) {
    let actual;
    try { actual = run(); }
    catch (error) { actual = {error: error.name, message: error.message}; }
    rows.push({name, expected, actual,
      pass: JSON.stringify(actual) === JSON.stringify(expected)});
  }
  const saved = owners.map(owner => names.map(name => owner[name]));
  try {
    for (let s = 0; s < owners.length; ++s) {
      const source = owners[s];
      for (const name of names) {
        const descriptor = Object.getOwnPropertyDescriptor(source, name);
        for (let t = 0; t < owners.length; ++t) {
          const target = owners[t];
          const prefix = `${s}->${t}:${name}`;
          const callbacks = owners.map(() => function () {});
          owners.forEach((owner, i) => { owner[name] = callbacks[i]; });
          check(prefix + ':get', true, () => descriptor.get.call(target) === callbacks[t]);
          check(prefix + ':set', true, () => {
            const replacement = function () {};
            descriptor.set.call(target, replacement);
            return owners.every((owner, i) => owner[name] === (i === t ? replacement : callbacks[i]));
          });
          check(prefix + ':primitive-clears', true, () => {
            descriptor.set.call(target, 42);
            return target[name] === null && descriptor.get.call(target) === null;
          });
          owners.forEach(owner => { owner[name] = null; });
        }
      }
    }
  } finally {
    owners.forEach((owner, i) => {
      names.forEach((name, j) => { owner[name] = saved[i][j]; });
    });
  }
  const failures = rows.filter(row => !row.pass);
  globalThis.__uiEventResults = {total: rows.length,
    passed: rows.length - failures.length, failures, rows};
  return failures.length === 0;
})()
