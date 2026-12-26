(() => {
  const ns = 'http://www.w3.org/2000/svg',
    checks = [];
  const check = (name, fn) => {
    try {
      const passed = fn() === true;
      checks.push({ name, passed });
    } catch (e) {
      checks.push({ name, passed: false, error: String(e) });
    }
  };
  const throws = (fn, Type, name) => {
    try {
      fn();
    } catch (e) {
      return (!Type || e instanceof Type) && (!name || e.name === name);
    }
    return false;
  };
  const child = document.querySelector('iframe').contentWindow;
  const definitions = [
    ['g', 'SVGGraphicsElement', 'transform'],
    ['text', 'SVGGraphicsElement', 'transform'],
    ['rect', 'SVGGraphicsElement', 'transform'],
    ['pattern', 'SVGPatternElement', 'patternTransform'],
    ['linearGradient', 'SVGGradientElement', 'gradientTransform'],
    ['radialGradient', 'SVGGradientElement', 'gradientTransform'],
    ['clipPath', 'SVGClipPathElement', 'transform'],
  ];
  const matrices = (m) => ['a', 'b', 'c', 'd', 'e', 'f'].map((k) => m[k]);
  const near = (a, b) =>
    a.length === b.length &&
    a.every((v, i) => Math.abs(v - b[i]) <= 1e-10 * Math.max(1, Math.abs(b[i])));
  for (const [realmName, realm] of [
    ['main', window],
    ['child', child],
  ]) {
    for (const [docName, doc] of [
      ['live', realm.document],
      ['html', realm.document.implementation.createHTMLDocument('')],
      ['xml', new realm.DOMParser().parseFromString('<root/>', 'application/xml')],
    ]) {
      for (const [tag, interfaceName, attribute] of definitions) {
        const label = realmName + '/' + docName + '/' + tag;
        function owner() {
          const e = doc.createElementNS(ns, tag);
          e.setAttribute(attribute, 'translate(2 3) scale(4 5)');
          return e;
        }
        function setup() {
          const e = owner(),
            animated = e[attribute];
          return {
            e,
            animated,
            base: animated.baseVal,
            anim: animated.animVal,
            root: doc.createElementNS(ns, 'svg'),
          };
        }
        const tests = {
          'owner/descriptor': () => {
            const d = Object.getOwnPropertyDescriptor(realm[interfaceName].prototype, attribute);
            return typeof d.get === 'function' && d.enumerable && d.configurable && !d.set;
          },
          'owner/cache': () => {
            const { e, animated, base, anim } = setup();
            return (
              e[attribute] === animated &&
              animated.baseVal === base &&
              animated.animVal === anim &&
              base !== anim
            );
          },
          'owner/producer': () => {
            const e = owner(),
              get = Object.getOwnPropertyDescriptor(window[interfaceName].prototype, attribute).get,
              v = get.call(e);
            return (
              Object.getPrototypeOf(v) === realm.SVGAnimatedTransformList.prototype &&
              Object.getPrototypeOf(v.baseVal) === realm.SVGTransformList.prototype
            );
          },
        };
        for (const [name, fn] of Object.entries(tests)) check(label + '/' + name, fn);
      }
    }
  }
  globalThis.bindingChecks = checks;
})();
