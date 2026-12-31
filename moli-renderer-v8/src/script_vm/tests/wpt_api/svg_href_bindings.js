(() => {
  const checks = [];
  const check = (name, callback) => {
    try {
      checks.push({ name, passed: callback() === true });
    } catch (error) {
      checks.push({ name, passed: false, error: String(error) });
    }
  };
  const invoke = (getter, receiver) => Reflect.apply(getter, receiver, []);
  const typeError = (getter, receiver, realm) => {
    if (typeof getter !== 'function') return false;
    try {
      invoke(getter, receiver);
    } catch (error) {
      return error instanceof realm.TypeError;
    }
    return false;
  };
  const ns = 'http://www.w3.org/2000/svg';
  const xlink = 'http://www.w3.org/1999/xlink';
  const child = document.querySelector('iframe').contentWindow;
  const definitions = [
    ['a', 'SVGAElement', 'SVGAElement'],
    ['image', 'SVGImageElement', 'SVGImageElement'],
    ['use', 'SVGUseElement', 'SVGUseElement'],
    ['textPath', 'SVGTextPathElement', 'SVGTextPathElement'],
    ['pattern', 'SVGPatternElement', 'SVGPatternElement'],
    ['script', 'SVGScriptElement', 'SVGScriptElement'],
    ['linearGradient', 'SVGGradientElement', 'SVGLinearGradientElement'],
    ['radialGradient', 'SVGGradientElement', 'SVGRadialGradientElement'],
    ['filter', 'SVGFilterElement', 'SVGFilterElement'],
    ['feImage', 'SVGFEImageElement', 'SVGFEImageElement'],
    ['mpath', 'SVGMPathElement', 'SVGMPathElement'],
  ];
  for (const [world, realm] of [
    ['main', globalThis],
    ['child', child],
  ]) {
    for (const [documentKind, doc] of [
      ['live', realm.document],
      ['windowless-html', realm.document.implementation.createHTMLDocument('')],
      ['windowless-xml', new realm.DOMParser().parseFromString('<root/>', 'application/xml')],
    ]) {
      for (const [tag, name, concrete] of definitions) {
        const prefix = `${world}/${documentKind}/${tag}/href`;
        const proto = realm[name].prototype;
        const descriptor = Object.getOwnPropertyDescriptor(proto, 'href');
        const getter = descriptor?.get;
        const make = () => doc.createElementNS(ns, tag);
        const real = make(),
          value = real.href;
        const other = realm === globalThis ? child : globalThis;
        const foreign = Object.getOwnPropertyDescriptor(other[name].prototype, 'href')?.get;
        const same = (animated, expected) =>
          animated.baseVal === expected && animated.animVal === expected;
        check(prefix + '/declaring-prototype', () => typeof getter === 'function');
        check(prefix + '/concrete-placement', () =>
          concrete === name
            ? !!descriptor
            : Object.getOwnPropertyDescriptor(realm[concrete].prototype, 'href') === undefined &&
              !!descriptor
        );
        check(
          prefix + '/readonly-descriptor',
          () => descriptor.set === undefined && descriptor.enumerable && descriptor.configurable
        );
        check(
          prefix + '/function-realm',
          () => Object.getPrototypeOf(getter) === realm.Function.prototype
        );
        check(
          prefix + '/valid-native-receiver',
          () => invoke(getter, real) === value && value instanceof realm.SVGAnimatedString
        );
        check(prefix + '/stable-tear-off', () => invoke(getter, real) === invoke(getter, real));
        check(
          prefix + '/clone',
          () => invoke(getter, real.cloneNode(false)) instanceof realm.SVGAnimatedString
        );
        check(
          prefix + '/import',
          () => invoke(getter, doc.importNode(real, false)) instanceof realm.SVGAnimatedString
        );
        check(prefix + '/bypass-author-property', () => {
          const element = make(),
            original = element.href;
          let reads = 0;
          Object.defineProperty(element, 'href', {
            get() {
              reads++;
              throw 42;
            },
          });
          return invoke(getter, element) === original && reads === 0;
        });
        check(prefix + '/borrowed-foreign-getter', () => invoke(foreign, real) === value);
        check(prefix + '/borrowed-foreign-getter-cold', () => {
          const element = make(),
            first = invoke(foreign, element);
          return (
            first === element.href &&
            Object.getPrototypeOf(first) === realm.SVGAnimatedString.prototype
          );
        });
        check(prefix + '/foreign-error-realm', () => typeError(foreign, {}, other));
        check(prefix + '/wrong-svg-interface', () => {
          for (const [otherTag, otherOwner] of definitions) {
            // Both gradient elements implement SVGGradientElement.
            if (otherOwner === name) continue;
            const wrong = doc.createElementNS(ns, otherTag);
            if (!typeError(getter, wrong, realm) || !typeError(foreign, wrong, other)) return false;
          }
          return typeError(getter, doc.createElementNS(ns, 'rect'), realm);
        });
        const revoked = Proxy.revocable(real, {});
        revoked.revoke();
        let traps = 0;
        const author = new Proxy(real, {
          get() {
            traps++;
            throw 42;
          },
          getPrototypeOf() {
            traps++;
            throw 42;
          },
          has() {
            traps++;
            throw 42;
          },
        });
        for (const [label, receiver] of [
          ['undefined', undefined],
          ['null', null],
          ['boolean', true],
          ['number', 42],
          ['symbol', Symbol('receiver')],
          ['plain', {}],
          ['interface-prototype', proto],
          ['forged-prototype', Object.create(proto)],
          ['inherit-real', Object.create(real)],
          ['author-proxy', author],
          ['revoked-proxy', revoked.proxy],
          ['html-namespace', doc.createElementNS('http://www.w3.org/1999/xhtml', tag)],
        ]) {
          check(
            prefix + '/receiver/' + label,
            () => typeError(getter, receiver, realm) && traps === 0
          );
        }
        check(
          prefix + '/retained-value-after-invalid-calls',
          () => real.href === value && value instanceof realm.SVGAnimatedString
        );
        check(prefix + '/default-empty', () => same(make().href, ''));
        check(prefix + '/href-precedence', () => {
          const element = make(),
            original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          element.setAttribute('href', '#current');
          return same(original, '#current');
        });
        check(prefix + '/empty-href-precedence', () => {
          const element = make(),
            original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          element.setAttribute('href', '');
          return same(original, '');
        });
        check(prefix + '/remove-href-restores-xlink', () => {
          const element = make(),
            original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          element.setAttribute('href', '#current');
          element.removeAttribute('href');
          return same(original, '#legacy');
        });
        check(prefix + '/remove-both-restores-empty', () => {
          const element = make(),
            original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          element.setAttribute('href', '#current');
          element.removeAttribute('href');
          element.removeAttributeNS(xlink, 'href');
          return same(original, '');
        });
        check(prefix + '/unqualified-xlink-spelling-ignored', () => {
          const element = make();
          element.setAttribute('xlink:href', '#fake');
          return same(element.href, '');
        });
        check(prefix + '/wrong-namespace-ignored', () => {
          const element = make();
          element.setAttributeNS('urn:wrong', 'other:href', '#fake');
          return same(element.href, '');
        });
        check(prefix + '/value-brand-before-conversion', () => {
          const element = make(),
            original = element.href;
          const setter = Object.getOwnPropertyDescriptor(
            realm.SVGAnimatedString.prototype,
            'baseVal'
          ).set;
          let conversions = 0,
            reads = 0,
            error;
          const receiver = new Proxy(original, {
            get() {
              reads++;
              throw 42;
            },
          });
          try {
            setter.call(receiver, {
              toString() {
                conversions++;
                return '#forged';
              },
            });
          } catch (caught) {
            error = caught;
          }
          return (
            error instanceof realm.TypeError &&
            conversions === 0 &&
            reads === 0 &&
            !element.hasAttribute('href')
          );
        });
        check(prefix + '/conversion-exception-no-mutation', () => {
          const element = make(),
            original = element.href,
            sentinel = {};
          element.setAttribute('href', '#current');
          let error;
          try {
            original.baseVal = {
              toString() {
                throw sentinel;
              },
            };
          } catch (caught) {
            error = caught;
          }
          return (
            error === sentinel &&
            element.getAttribute('href') === '#current' &&
            same(original, '#current')
          );
        });
        check(prefix + '/conversion-reselects-namespace', () => {
          const element = make(),
            original = element.href;
          element.setAttribute('href', '#current');
          element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          let conversions = 0;
          original.baseVal = {
            toString() {
              conversions++;
              element.removeAttribute('href');
              return '#after';
            },
          };
          return (
            conversions === 1 &&
            !element.hasAttribute('href') &&
            element.getAttributeNS(xlink, 'href') === '#after' &&
            same(original, '#after')
          );
        });
      }
    }
  }
  globalThis.bindingChecks = checks;
})();
