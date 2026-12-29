(() => {
  const checks = [];
  const other = document.querySelector('iframe').contentWindow;
  const realms = [
    ['main', globalThis],
    ['iframe', other],
  ];
  const same = (actual, expected) => JSON.stringify(actual) === JSON.stringify(expected);
  const assert = (condition, message) => {
    if (!condition) throw Error(message);
  };
  const run = (name, body) => {
    try {
      body();
      checks.push({ name, passed: true });
    } catch (error) {
      checks.push({ name, passed: false, detail: String(error) });
    }
  };
  const errorFrom = body => {
    try {
      body();
    } catch (error) {
      return error;
    }
  };
  const green = [0, 255, 0, 255];
  function sourceCanvas(owner) {
    const canvas = owner.document.createElement('canvas');
    canvas.width = canvas.height = 2;
    const context = canvas.getContext('2d');
    for (const [color, x, y] of [
      ['red', 0, 0],
      ['lime', 1, 0],
      ['blue', 0, 1],
      ['white', 1, 1],
    ]) {
      context.fillStyle = color;
      context.fillRect(x, y, 1, 1);
    }
    return canvas;
  }
  function destination(owner, offscreen) {
    const canvas = offscreen
      ? new owner.OffscreenCanvas(4, 4)
      : owner.document.createElement('canvas');
    canvas.width = canvas.height = 4;
    const context = canvas.getContext('2d');
    context.imageSmoothingEnabled = false;
    return context;
  }
  const pixel = (context, x = 0, y = 0) => Array.from(context.getImageData(x, y, 1, 1).data);
  for (let ownerIndex = 0; ownerIndex < realms.length; ownerIndex++) {
    const [ownerName, owner] = realms[ownerIndex],
      image = new owner.Image();
    for (const [calleeName, callee] of realms)
      for (const offscreen of [false, true]) {
        const label =
          ownerName + ' image / ' + calleeName + ' ' + (offscreen ? 'offscreen' : 'html');
        const context = destination(callee, offscreen);
        const draw = context.drawImage;
        const clear = () => context.clearRect(0, 0, 4, 4);
        for (const count of [3, 5, 9])
          run(label + ' ' + count + ' argument conversion order', () => {
            const values =
              count === 9 ? [0, 0, 2, 2, 0, 0, 2, 2] : count === 5 ? [0, 0, 2, 2] : [0, 0];
            const calls = [];
            draw.call(
              context,
              image,
              ...values.map((value, index) => ({
                valueOf() {
                  calls.push(index);
                  return value;
                },
              })),
            );
            assert(
              same(
                calls,
                values.map((_, index) => index),
              ),
              'conversion order',
            );
          });
        for (const count of [4, 6, 7, 8])
          run(label + ' rejects unsupported arity ' + count + ' before conversion', () => {
            let conversions = 0;
            const coordinate = {
              valueOf() {
                conversions++;
                return 0;
              },
            };
            const error = errorFrom(() =>
              draw.call(context, image, ...Array(count - 1).fill(coordinate)),
            );
            assert(
              error instanceof callee.TypeError && conversions === 0,
              'overload resolution before conversion',
            );
          });
        for (const count of [0, 1, 2])
          run(label + ' requires minimum arguments ' + count, () => {
            const args = [image, 0].slice(0, count);
            assert(
              errorFrom(() => draw.call(context, ...args)) instanceof callee.TypeError,
              'callee TypeError',
            );
          });
        run(label + ' ignores argument beyond longest overload', () =>
          draw.call(context, image, 0, 0, 2, 2, 0, 0, 2, 2, Symbol('ignored')),
        );
        run(label + ' numeric getter error identity', () => {
          const sentinel = {};
          assert(
            errorFrom(() =>
              draw.call(
                context,
                image,
                {
                  valueOf() {
                    throw sentinel;
                  },
                },
                0,
              ),
            ) === sentinel,
            'exception identity',
          );
        });
        run(label + ' converts all arguments before nonfinite no-op', () => {
          assert(
            errorFrom(() => draw.call(context, image, Infinity, Symbol('dy'))) instanceof
              callee.TypeError,
            'convert dy',
          );
        });
        run(label + ' unloaded image no-op', () => {
          clear();
          draw.call(context, new owner.Image(), 0, 0);
          assert(same(pixel(context), [0, 0, 0, 0]), 'unloaded draws nothing');
        });
        const revocable = Proxy.revocable(image, {});
        revocable.revoke();
        let traps = 0;
        const invalidSources = [
          ['plain', {}],
          ['forged', Object.create(owner.HTMLImageElement.prototype)],
          ['inherited real', Object.create(image)],
          [
            'author proxy',
            new Proxy(image, {
              get() {
                traps++;
                throw Error('trap');
              },
            }),
          ],
          ['revoked proxy', revocable.proxy],
          ['null', null],
          ['number', 1],
        ];
        for (const [kind, source] of invalidSources)
          run(label + ' rejects ' + kind + ' source before conversion', () => {
            let conversions = 0;
            const error = errorFrom(() =>
              draw.call(
                context,
                source,
                {
                  valueOf() {
                    conversions++;
                    return 0;
                  },
                },
                0,
              ),
            );
            assert(
              error instanceof callee.TypeError && conversions === 0 && traps === 0,
              'native source brand',
            );
          });
        const receiverRevocable = Proxy.revocable(context, {});
        receiverRevocable.revoke();
        for (const [kind, receiver] of [
          ['plain', {}],
          ['inherited real', Object.create(context)],
          ['author proxy', new Proxy(context, {})],
          ['revoked proxy', receiverRevocable.proxy],
        ]) {
          run(label + ' rejects ' + kind + ' receiver before conversion', () => {
            let conversions = 0;
            const error = errorFrom(() =>
              draw.call(
                receiver,
                image,
                {
                  valueOf() {
                    conversions++;
                    return 0;
                  },
                },
                0,
              ),
            );
            assert(error instanceof callee.TypeError && conversions === 0, 'native receiver brand');
          });
        }
        run(label + ' snapshots canvas after numeric getter', () => {
          const canvas = sourceCanvas(owner);
          clear();
          draw.call(
            context,
            canvas,
            {
              valueOf() {
                canvas.width = 1;
                const c = canvas.getContext('2d');
                c.fillStyle = 'lime';
                c.fillRect(0, 0, 1, 2);
                return 0;
              },
            },
            0,
          );
          assert(
            same(pixel(context), green) && same(pixel(context, 1, 0), [0, 0, 0, 0]),
            'new size and pixels',
          );
        });
      }
  }
  const failure = checks.find(c => !c.passed);
  if (failure) throw new Error(JSON.stringify(failure));
  return checks.length;
})();
