(() => {
  const checks = [];
  const check = (name, run) => {
    try {
      checks.push({ name, passed: run() === true });
    } catch (error) {
      checks.push({ name, passed: false, error: String(error) });
    }
  };
  const SVG = 'http://www.w3.org/2000/svg';
  const child = document.querySelector('iframe').contentWindow;
  const strings = ['download', 'rel', 'hreflang', 'type', 'referrerPolicy', 'ping'];
  for (const [realmName, realm] of [
    ['top', globalThis],
    ['child', child],
  ]) {
    const proto = realm.SVGAElement.prototype;
    for (const property of ['target', ...strings]) {
      check(`${realmName} descriptor ${property}`, () => {
        const d = Object.getOwnPropertyDescriptor(proto, property);
        return (
          d.enumerable &&
          d.configurable &&
          typeof d.get === 'function' &&
          (property === 'target' ? d.set === undefined : typeof d.set === 'function')
        );
      });
      const wrong = realm.document.createElement('a');
      const genuine = realm.document.createElementNS(SVG, 'a');
      const revoked = realm.Proxy.revocable(genuine, {});
      revoked.revoke();
      let traps = 0;
      const proxy = new realm.Proxy(genuine, {
        get() {
          traps++;
          throw Error('trap');
        },
      });
      for (const [kind, receiver] of [
        ['null', null],
        ['undefined', undefined],
        ['plain', {}],
        ['forged', Object.create(proto)],
        ['inherited', Object.create(genuine)],
        ['HTML', wrong],
        ['other SVG', realm.document.createElementNS(SVG, 'rect')],
        ['proxy', proxy],
        ['revoked', revoked.proxy],
      ]) {
        check(`${realmName} ${property} rejects ${kind} getter`, () => {
          const d = Object.getOwnPropertyDescriptor(proto, property);
          let error;
          try {
            d.get.call(receiver);
          } catch (e) {
            error = e;
          }
          return error instanceof realm.TypeError && traps === 0;
        });
        if (property !== 'target')
          check(`${realmName} ${property} rejects ${kind} before conversion`, () => {
            let converted = 0,
              error;
            const d = Object.getOwnPropertyDescriptor(proto, property);
            try {
              d.set.call(receiver, {
                toString() {
                  converted++;
                  return 'changed';
                },
              });
            } catch (e) {
              error = e;
            }
            return error instanceof realm.TypeError && converted === 0 && traps === 0;
          });
      }
    }
    const documents = [
      ['live', realm.document],
      ['windowless HTML', realm.document.implementation.createHTMLDocument('')],
      ['XML', new realm.DOMParser().parseFromString(`<svg xmlns="${SVG}"/>`, 'image/svg+xml')],
    ];
    for (const [documentName, doc] of documents) {
      const prefix = `${realmName} ${documentName}`;
      const anchor = doc.createElementNS(SVG, 'a');
      for (const property of ['download', 'rel', 'hreflang', 'type']) {
        const attr = property;
        for (const value of ['', ' MiXeD value ', 'null'])
          check(`${prefix} ${property} DOMString ${JSON.stringify(value)}`, () => {
            Object.getOwnPropertyDescriptor(proto, property).set.call(anchor, value);
            return (
              anchor.getAttribute(attr) === value &&
              Object.getOwnPropertyDescriptor(proto, property).get.call(anchor) === value
            );
          });
        check(`${prefix} ${property} removal`, () => {
          anchor.removeAttribute(attr);
          return anchor[property] === '';
        });
        check(`${prefix} ${property} original conversion exception`, () => {
          const marker = new realm.Error('conversion');
          let error;
          try {
            Object.getOwnPropertyDescriptor(proto, property).set.call(anchor, {
              toString() {
                throw marker;
              },
            });
          } catch (e) {
            error = e;
          }
          return error === marker && !anchor.hasAttribute(attr);
        });
      }
      check(`${prefix} ping USVString`, () => {
        anchor.ping = '\ud800 /two';
        return anchor.getAttribute('ping') === '\ufffd /two' && anchor.ping === '\ufffd /two';
      });
      for (const policy of [
        'no-referrer',
        'no-referrer-when-downgrade',
        'same-origin',
        'origin',
        'strict-origin',
        'origin-when-cross-origin',
        'strict-origin-when-cross-origin',
        'unsafe-url',
        'invalid',
        ' origin ',
      ])
        check(`${prefix} referrerPolicy ${JSON.stringify(policy)}`, () => {
          anchor.referrerPolicy = policy.toUpperCase();
          return (
            anchor.getAttribute('referrerpolicy') === policy.toUpperCase() &&
            anchor.referrerPolicy === (['invalid', ' origin '].includes(policy) ? '' : policy)
          );
        });
      check(`${prefix} target native realm and identity`, () => {
        const target = Object.getOwnPropertyDescriptor(proto, 'target').get.call(anchor);
        return (
          target === anchor.target &&
          target instanceof realm.SVGAnimatedString &&
          target.baseVal === '' &&
          target.animVal === ''
        );
      });
      check(`${prefix} target live updates`, () => {
        const target = anchor.target;
        target.baseVal = '_blank';
        return (
          anchor.getAttribute('target') === '_blank' && target.animVal === '_blank' && target === anchor.target
        );
      });
      check(`${prefix} target removal`, () => {
        const saved = anchor.target;
        anchor.removeAttribute('target');
        return saved.baseVal === '' && saved.animVal === '';
      });
      check(`${prefix} relList SameObject and token updates`, () => {
        anchor.rel = 'one one two';
        const list = anchor.relList;
        if (list.length !== 2 || list[0] !== 'one' || list[1] !== 'two') return false;
        list.add('three');
        list.remove('one');
        list.toggle('four', true);
        list.replace('two', 'five');
        return anchor.rel === 'five three four' && anchor.relList === list;
      });
      check(
        `${prefix} relList supports`,
        () =>
          ['noopener', 'noreferrer', 'opener'].every(t => anchor.relList.supports(t)) &&
          !anchor.relList.supports('stylesheet')
      );
      check(`${prefix} relList token exception`, () => {
        anchor.rel = 'one';
        let error;
        try {
          anchor.relList.add('two', 'has space');
        } catch (e) {
          error = e;
        }
        return (
          error instanceof realm.DOMException && error.name === 'InvalidCharacterError' && anchor.rel === 'one'
        );
      });
    }
  }
  globalThis.__uiEventResults = {
    checks,
    complete: true,
    total: checks.length,
    passed: checks.filter(c => c.passed).length,
  };
})();
