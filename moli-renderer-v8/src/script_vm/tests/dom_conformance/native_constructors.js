(() => {
  const rows = [];
  const check = (name, ok, detail = null) => rows.push({ name, ok: !!ok, detail });
  const child = document.querySelector('iframe');
  const other = child.contentWindow;
  const definitions = [
    ['DOMParser', () => [], 'DOMParser'],
    ['MediaStream', () => [], 'MediaStream'],
  ];
  for (const w of [window, other]) {
    const realm = w === window ? 'main' : 'child';
    for (const [name, args, defaultName] of definitions) {
      try {
        const C = w[name],
          defaults = w[defaultName].prototype;
        check(
          `${realm}/${name}/metadata`,
          typeof C === 'function' && C.name === name && C.prototype === defaults,
        );
        check(
          `${realm}/${name}/native-source`,
          Function.prototype.toString.call(C) === `function ${name}() { [native code] }`,
        );
        class Derived extends C {}
        const derived = new Derived(...args(w));
        check(
          `${realm}/${name}/subclass`,
          Object.getPrototypeOf(derived) === Derived.prototype &&
            derived instanceof Derived &&
            derived instanceof C,
        );
      } catch (error) {
        check(`${realm}/${name}/setup`, false, String(error));
      }
    }
  }
  const failed = rows.find(row => !row.ok);
  if (failed) throw new Error(JSON.stringify(failed));
  return rows.length;
})();
