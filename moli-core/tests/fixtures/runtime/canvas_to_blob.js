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
  const failed = rows.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return rows.length;
})();
