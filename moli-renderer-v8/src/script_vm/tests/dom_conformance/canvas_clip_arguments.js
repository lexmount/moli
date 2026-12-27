(() => {
  const probe = (owner, callee, kind, label) => {
    const make = () => {
      const canvas =
        kind === 'element' ? owner.document.createElement('canvas') : new owner.OffscreenCanvas(8, 8);
      canvas.width = canvas.height = 8;
      return canvas;
    };
    const canvas = make(),
      ctx = canvas.getContext('2d');
    const iface = kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D';
    const clipMethod = callee[iface].prototype.clip;
    const clip = (...args) => Reflect.apply(clipMethod, ctx, args);
    const rows = [];
    const check = (name, run) => {
      try {
        rows.push({ name: label + ':' + name, passed: run() === true });
      } catch (error) {
        rows.push({ name: label + ':' + name, passed: false, error: String(error) });
      }
    };
    const throws = (run) => {
      try {
        run();
      } catch (error) {
        return error instanceof callee.TypeError;
      }
      return false;
    };
    const revoked = owner.Proxy.revocable(ctx, {});
    revoked.revoke();
    const receivers = [
      null,
      undefined,
      {},
      Object.create(callee[iface].prototype),
      Object.create(ctx),
      new owner.Proxy(ctx, {}),
      revoked.proxy,
    ];
    for (const [index, receiver] of receivers.entries()) {
      check('clip receiver before conversion ' + index, () => {
        let count = 0;
        return (
          throws(() =>
            Reflect.apply(clipMethod, receiver, [
              {
                toString() {
                  count++;
                  return 'nonzero';
                },
              },
            ]),
          ) && count === 0
        );
      });
      check('clearRect receiver before conversion ' + index, () => {
        let count = 0;
        return (
          throws(() =>
            Reflect.apply(callee[iface].prototype.clearRect, receiver, [
              {
                valueOf() {
                  count++;
                  return 0;
                },
              },
              0,
              8,
              8,
            ]),
          ) && count === 0
        );
      });
    }
    const path = new owner.Path2D(),
      revokedPath = owner.Proxy.revocable(path, {});
    revokedPath.revoke();
    for (const [index, p] of [
      null,
      undefined,
      {},
      Object.create(owner.Path2D.prototype),
      Object.create(path),
      new owner.Proxy(path, {}),
      revokedPath.proxy,
    ].entries()) {
      check('invalid explicit path before enum conversion ' + index, () => {
        let count = 0;
        return (
          throws(() =>
            clip(p, {
              toString() {
                count++;
                return 'nonzero';
              },
            }),
          ) && count === 0
        );
      });
    }
    return rows;
  };
  const other = document.getElementById('child').contentWindow;
  const results = [];
  for (const [owner, callee] of [
    [window, window],
    [other, other],
    [other, window],
    [window, other],
  ]) {
    for (const kind of ['element', 'offscreen']) {
      const label = [
        kind,
        owner === window ? 'main' : 'child',
        callee === window ? 'main' : 'child',
      ].join('/');
      results.push(...probe(owner, callee, kind, label));
    }
  }
  const failed = results.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return results.length;
})();
