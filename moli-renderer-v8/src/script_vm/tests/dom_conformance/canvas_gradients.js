(() => {
  const probe = (owner, callee, kind, label) => {
    const rows = [];
    const check = (name, fn) => {
      try {
        rows.push({ name: label + '/' + name, passed: !!fn() });
      } catch (error) {
        rows.push({ name: label + '/' + name, passed: false, error: error.name + ': ' + error.message });
      }
    };
    const make = () => {
      const c =
        kind === 'element' ? owner.document.createElement('canvas') : new owner.OffscreenCanvas(4, 4);
      c.width = 4;
      c.height = 4;
      return c;
    };
    const canvas = make(),
      ctx = canvas.getContext('2d');
    const iface = kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D';
    const methods = callee[iface].prototype;
    const linear = (...args) => Reflect.apply(methods.createLinearGradient, ctx, args);
    const radial = (...args) => Reflect.apply(methods.createRadialGradient, ctx, args);
    const stop = (gradient, ...args) =>
      Reflect.apply(callee.CanvasGradient.prototype.addColorStop, gradient, args);
    const throws = (fn, name) => {
      try {
        fn();
        return false;
      } catch (error) {
        return (
          error.name === name &&
          (name === 'TypeError'
            ? Object.getPrototypeOf(error) === callee.TypeError.prototype
            : error instanceof callee.DOMException)
        );
      }
    };
    check(
      'factory descriptors',
      () =>
        methods.createLinearGradient.length === 4 &&
        methods.createRadialGradient.length === 6 &&
        methods.createConicGradient.length === 3 &&
        callee.CanvasGradient.prototype.addColorStop.length === 2,
    );
    check('invalid color uses SyntaxError', () =>
      throws(() => stop(linear(0, 0, 4, 0), 0, 'definitely-not-a-color'), 'SyntaxError'),
    );
    check('invalid offset uses IndexSizeError', () =>
      throws(() => stop(linear(0, 0, 4, 0), 2, 'red'), 'IndexSizeError'),
    );
    check('nonfinite offset rejects before color conversion', () => {
      let count = 0;
      return (
        throws(
          () =>
            stop(linear(0, 0, 4, 0), Infinity, {
              toString() {
                count++;
                return 'red';
              },
            }),
          'TypeError',
        ) && count === 0
      );
    });
    check('color conversion precedes offset range validation', () => {
      const marker = {};
      try {
        stop(linear(0, 0, 4, 0), 2, {
          toString() {
            throw marker;
          },
        });
      } catch (error) {
        return error === marker;
      }
      return false;
    });
    check('factory nonfinite rejection precedes later conversion', () => {
      let count = 0;
      return (
        throws(
          () =>
            linear(
              Infinity,
              0,
              {
                valueOf() {
                  count++;
                  return 4;
                },
              },
              0,
            ),
          'TypeError',
        ) && count === 0
      );
    });
    check('negative radius uses IndexSizeError', () =>
      throws(() => radial(0, 0, -1, 0, 0, 1), 'IndexSizeError'),
    );
    check('radius validation follows all argument conversion', () => {
      const marker = {};
      try {
        radial(0, 0, -1, 0, 0, {
          valueOf() {
            throw marker;
          },
        });
      } catch (error) {
        return error === marker;
      }
      return false;
    });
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
