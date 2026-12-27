(async () => {
  const rows = [];
  const check = (name, passed) => rows.push({ name, passed: Boolean(passed) });
  const canvas = document.createElement('canvas');
  const method = HTMLCanvasElement.prototype.toBlob;
  check('native method exposed', typeof method === 'function');
  check('method length', method.length === 1);
  const descriptor = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, 'toBlob');
  check('method descriptor', descriptor.enumerable && descriptor.writable && descriptor.configurable);

  let conversions = 0;
  const type = {
    toString() {
      conversions++;
      return 'image/png';
    },
  };
  for (const callback of [undefined, null, {}, 3, 'callback']) {
    let error;
    try {
      method.call(canvas, callback, type);
    } catch (caught) {
      error = caught;
    }
    check(
      `callback rejected before type: ${String(callback)}`,
      error instanceof TypeError && conversions === 0,
    );
  }
  for (const receiver of [
    {},
    document.createElement('div'),
    Object.create(HTMLCanvasElement.prototype),
    Object.create(canvas),
    new Proxy(canvas, {}),
  ]) {
    let error;
    try {
      method.call(receiver, () => {}, type);
    } catch (caught) {
      error = caught;
    }
    check('illegal receiver before conversion', error instanceof TypeError && conversions === 0);
  }
  const revoked = Proxy.revocable(canvas, {});
  revoked.revoke();
  let revokedError;
  try {
    method.call(revoked.proxy, () => {}, type);
  } catch (caught) {
    revokedError = caught;
  }
  check('revoked receiver', revokedError instanceof TypeError && conversions === 0);
  const marker = new Error('type conversion');
  let conversionError;
  try {
    method.call(canvas, () => {}, {
      toString() {
        throw marker;
      },
    });
  } catch (caught) {
    conversionError = caught;
  }
  check('type exception preserved', conversionError === marker);
  let symbolError;
  try {
    method.call(canvas, () => {}, Symbol('png'));
  } catch (caught) {
    symbolError = caught;
  }
  check('symbol type rejected', symbolError instanceof TypeError);

  canvas.width = 2;
  canvas.height = 1;
  const context = canvas.getContext('2d');
  context.fillStyle = '#00ff00';
  context.fillRect(0, 0, 2, 1);
  const order = [];
  let returned;
  const exported = new Promise((resolve) => {
    const callback = new Proxy(
      function (blob) {
        'use strict';
        check('callback undefined receiver', this === undefined);
        order.push('callback');
        resolve(blob);
      },
      {
        apply(target, receiver, args) {
          check('callable Proxy callback', receiver === undefined && args.length === 1);
          return Reflect.apply(target, receiver, args);
        },
      },
    );
    returned = canvas.toBlob(callback, type, {
      valueOf() {
        throw new Error('quality converted');
      },
      toString() {
        throw new Error('quality converted');
      },
    });
    order.push('return');
    queueMicrotask(() => order.push('microtask'));
  });
  check('returns undefined and callback deferred', returned === undefined && order.join() === 'return');
  check('type converted once', conversions === 1);
  canvas.width = 9;
  context.fillStyle = '#ff0000';
  context.fillRect(0, 0, 9, 1);
  const blob = await exported;
  check('callback follows microtasks', order.join() === 'return,microtask,callback');
  const failed = rows.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return rows.length;
})();
