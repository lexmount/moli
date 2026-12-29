(() => {
  const run = (owner, callee, label) => {
    const checks = [];
    const assert = (condition, message = 'assertion failed') => {
      if (!condition) throw Error(message);
    };
    const check = (name, body) => {
      try {
        body();
        checks.push({ name: label + ': ' + name, passed: true });
      } catch (error) {
        checks.push({ name: label + ': ' + name, passed: false, error: String(error) });
      }
    };
    const expectError = (name, body) => {
      let error;
      try {
        body();
      } catch (caught) {
        error = caught;
      }
      assert(error instanceof callee.DOMException && error.name === name, String(error));
    };
    const make = (width = 3, height = 2) => new owner.OffscreenCanvas(width, height);
    const clone = (data, transfer = []) => callee.structuredClone(data, { transfer });
    const width = Object.getOwnPropertyDescriptor(callee.OffscreenCanvas.prototype, 'width');
    const height = Object.getOwnPropertyDescriptor(callee.OffscreenCanvas.prototype, 'height');
    const getContext = callee.OffscreenCanvas.prototype.getContext;
    const dimensions = (canvas, w, h) =>
      assert(width.get.call(canvas) === w && height.get.call(canvas) === h);
    check('OffscreenCanvas is transferable but not cloneable', () => {
      const source = make();
      expectError('DataCloneError', () => clone({ source }));
      dimensions(source, 3, 2);
    });
    check('duplicate transfers reject before message getters', () => {
      const source = make();
      let reads = 0;
      expectError('DataCloneError', () =>
        clone(
          {
            get value() {
              reads++;
            },
          },
          [source, source],
        ),
      );
      assert(reads === 0);
      dimensions(source, 3, 2);
    });
    check('message serialization failure does not detach', () => {
      const source = make(),
        buffer = new owner.ArrayBuffer(1);
      expectError('DataCloneError', () => clone({ source, bad: () => {} }, [buffer, source]));
      assert(buffer.byteLength === 1);
      dimensions(source, 3, 2);
      assert(getContext.call(source, '2d') !== null);
    });
    for (const mode of ['proxy', 'revoked', 'forged']) {
      check(mode + ' receivers cannot supply transferable brands', () => {
        const source = make();
        let reads = 0,
          traps = 0,
          candidate;
        if (mode === 'forged') candidate = Object.create(source);
        else if (mode === 'revoked') {
          const pair = Proxy.revocable(source, {});
          pair.revoke();
          candidate = pair.proxy;
        } else
          candidate = new Proxy(source, {
            get() {
              traps++;
              throw Error('trap');
            },
          });
        expectError('DataCloneError', () =>
          clone(
            {
              get value() {
                reads++;
              },
            },
            [candidate],
          ),
        );
        assert(reads === 0 && traps === 0);
        dimensions(source, 3, 2);
        let conversions = 0;
        const poison = {
          valueOf() {
            conversions++;
            return 1;
          },
          toString() {
            conversions++;
            return '2d';
          },
        };
        for (const invoke of [
          () => width.get.call(candidate),
          () => width.set.call(candidate, poison),
          () => getContext.call(candidate, poison),
        ]) {
          let error;
          try {
            invoke();
          } catch (caught) {
            error = caught;
          }
          assert(error instanceof callee.TypeError, String(error));
        }
        assert(conversions === 0 && traps === 0);
      });
    }
    return checks;
  };
  const child = document.getElementById('child').contentWindow;
  const checks = [];
  for (const [owner, callee] of [
    [window, window],
    [child, child],
    [window, child],
    [child, window],
  ]) {
    const label = [owner === window ? 'main' : 'frame', callee === window ? 'main' : 'frame'].join('/');
    checks.push(...run(owner, callee, label));
  }
  const failed = checks.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
