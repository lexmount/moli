(() => {
  const checks = [];
  const check = (name, run) => {
    try {
      checks.push({ name, passed: run() === true });
    } catch (error) {
      checks.push({ name, passed: false, error: String(error) });
    }
  };
  const child = document.querySelector('iframe').contentWindow;
  for (const [realmName, realm] of [
    ['top', globalThis],
    ['child', child],
  ]) {
    const proto = realm.DOMTokenList.prototype;
    for (const name of [
      'item',
      'contains',
      'add',
      'remove',
      'toggle',
      'replace',
      'supports',
      'toString',
    ]) {
      check(`${realmName} own method ${name}`, () => {
        const d = Object.getOwnPropertyDescriptor(proto, name);
        return d.enumerable && d.configurable && d.writable && typeof d.value === 'function';
      });
    }
    const real = realm.document.createElement('div').classList;
    const revoked = realm.Proxy.revocable(real, {});
    revoked.revoke();
    let traps = 0;
    const proxy = new realm.Proxy(real, {
      get() {
        traps++;
        throw Error('trap');
      },
      getPrototypeOf() {
        traps++;
        throw Error('trap');
      },
    });
    const value = Object.getOwnPropertyDescriptor(proto, 'value');
    const length = Object.getOwnPropertyDescriptor(proto, 'length');
    for (const [kind, receiver] of [
      ['null', null],
      ['undefined', undefined],
      ['plain', {}],
      ['forged', Object.create(proto)],
      ['inherited', Object.create(real)],
      ['node', realm.document.createElement('div')],
      ['proxy', proxy],
      ['revoked', revoked.proxy],
    ]) {
      for (const method of [
        'item',
        'contains',
        'add',
        'remove',
        'toggle',
        'replace',
        'supports',
        'toString',
      ]) {
        check(`${realmName} ${method} rejects ${kind} before conversion`, () => {
          let error,
            conversions = 0;
          const input = {
            toString() {
              conversions++;
              return 'bad';
            },
            valueOf() {
              conversions++;
              return 0;
            },
          };
          try {
            proto[method].call(receiver, input, input);
          } catch (caught) {
            error = caught;
          }
          return error instanceof realm.TypeError && conversions === 0 && traps === 0;
        });
      }
      for (const [name, getter] of [
        ['length', length.get],
        ['value', value.get],
      ])
        check(`${realmName} ${name} rejects ${kind}`, () => {
          let error;
          try {
            getter.call(receiver);
          } catch (caught) {
            error = caught;
          }
          return error instanceof realm.TypeError && traps === 0;
        });
      check(`${realmName} value setter rejects ${kind} before conversion`, () => {
        let error,
          conversions = 0;
        try {
          value.set.call(receiver, {
            toString() {
              conversions++;
              return 'bad';
            },
          });
        } catch (caught) {
          error = caught;
        }
        return error instanceof realm.TypeError && conversions === 0 && traps === 0;
      });
    }
    check(
      `${realmName} array intrinsic identity retained`,
      () =>
        ['entries', 'keys', 'values', 'forEach'].every(
          (name) => proto[name] === realm.Array.prototype[name]
        ) && proto[realm.Symbol.iterator] === realm.Array.prototype.values
    );
  }
  for (const [calleeName, callee, owner] of [
    ['top', globalThis, child],
    ['child', child, globalThis],
  ]) {
    const el = owner.document.createElement('div'),
      list = el.classList,
      proto = callee.DOMTokenList.prototype;
    check(`${calleeName} invalid token DOMException belongs to callee`, () => {
      let error;
      try {
        proto.add.call(list, 'has space');
      } catch (caught) {
        error = caught;
      }
      return (
        error instanceof callee.DOMException &&
        !(error instanceof owner.DOMException) &&
        error.name === 'InvalidCharacterError'
      );
    });
  }
  globalThis.bindingChecks = checks;
})();
