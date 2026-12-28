(() => {
  const child = document.getElementById('child').contentWindow;
  const popup = window.open('', '_blank');
  const childPopup = child.open('', '_blank');
  const owners = [popup, childPopup];
  const names = ['onload', 'onresize', 'onerror', 'onmessageerror',
    'onunhandledrejection', 'onrejectionhandled', 'onmouseenter', 'onmouseleave'];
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
          check(prefix + ':object-value', true, () => {
            const value = {handleEvent() { throw new Error('not a listener object'); }};
            descriptor.set.call(target, value);
            return descriptor.get.call(target) === value && target[name] === value;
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
    popup.close();
    childPopup.close();
  }
  const failure = rows.find(row => !row.pass);
  if (failure) throw new Error(JSON.stringify(failure));
  return rows.length;
})();
