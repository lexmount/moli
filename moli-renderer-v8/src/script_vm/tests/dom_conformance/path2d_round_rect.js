(() => {
  const run = function path2dContract(owner, callee, kind, tag) {
    const checks = [];
    const check = (name, run) => {
      try {
        checks.push({ name: 'path2d/' + tag + '/' + name, passed: run() === true });
      } catch (error) {
        checks.push({ name: 'path2d/' + tag + '/' + name, passed: false, error: String(error) });
      }
    };
    const P = owner.Path2D,
      proto = callee.Path2D.prototype;
    const canvas =
      kind === 'element' ? owner.document.createElement('canvas') : new owner.OffscreenCanvas(96, 96);
    canvas.width = canvas.height = 96;
    const ctx = canvas.getContext('2d');
    const cp =
      callee[kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D']
        .prototype;
    const typeError = (fn) => {
      try {
        fn();
      } catch (e) {
        return e instanceof callee.TypeError;
      }
      return false;
    };
    const rect = () => {
      const p = new P();
      p.rect(10, 10, 20, 20);
      return p;
    };
    const clear = () => {
      ctx.resetTransform();
      ctx.clearRect(0, 0, 96, 96);
      ctx.beginPath();
      ctx.fillStyle = '#00f';
      ctx.strokeStyle = '#00f';
      ctx.lineWidth = 4;
      ctx.setLineDash([]);
    };
    const pixel = (x, y) => ctx.getImageData(x, y, 1, 1).data[3];
    const fill = (p, rule = 'nonzero') => cp.fill.call(ctx, p, rule);
    check('roundRect default radius', () => {
      const p = new P();
      proto.roundRect.call(p, 10, 10, 40, 40);
      clear();
      fill(p);
      return pixel(10, 10) === 255 && pixel(50, 50) === 0;
    });
    check('roundRect reflected corners and winding', () => {
      const p = new P();
      proto.roundRect.call(p, 70, 10, -60, 60, [30, 0, 0, 0]);
      p.rect(30, 30, 20, 20);
      clear();
      fill(p);
      return pixel(68, 11) === 0 && pixel(11, 11) === 255 && pixel(40, 40) === 0;
    });
    check('roundRect overflowing radius sums', () => {
      const p = new P();
      p.roundRect(10, 10, 60, 60, Number.MAX_VALUE);
      clear();
      fill(p);
      return pixel(12, 12) === 0 && pixel(40, 12) === 255 && pixel(21, 21) === 255;
    });
    check('roundRect nonfinite coordinates and radii', () => {
      const p = rect();
      p.roundRect(Infinity, 0, 1, 1, []);
      p.roundRect(40, 40, 40, 40, [NaN, -1]);
      p.roundRect(40, 40, 40, 40, { x: -1, y: Infinity });
      clear();
      fill(p);
      return pixel(20, 20) === 255 && pixel(60, 60) === 0;
    });
    check('roundRect reentrant dictionary conversion precedes path transform', () => {
      clear();
      const order = [];
      cp.roundRect.call(ctx, 0, 0, 40, 40, {
        get [Symbol.iterator]() {
          order.push('iterator');
        },
        get w() {
          order.push('w');
          return 1;
        },
        get x() {
          order.push('x');
          ctx.rect(5, 5, 5, 5);
          ctx.translate(50, 0);
          return 20;
        },
        get y() {
          order.push('y');
          return 20;
        },
        get z() {
          order.push('z');
          return 0;
        },
      });
      ctx.resetTransform();
      ctx.fill();
      return (
        order.join() === 'iterator,w,x,y,z' &&
        pixel(6, 6) === 255 &&
        pixel(20, 20) === 0 &&
        pixel(51, 1) === 0 &&
        pixel(70, 20) === 255
      );
    });
    check('roundRect iterable before dictionary', () => {
      let reads = 0;
      const p = new P();
      proto.roundRect.call(p, 10, 10, 60, 60, {
        get [Symbol.iterator]() {
          reads++;
          return function* () {
            yield { x: 30, y: 30 };
            yield 0;
          };
        },
        get x() {
          throw Error('unexpected point conversion');
        },
      });
      clear();
      fill(p);
      return reads === 1 && pixel(12, 12) === 0 && pixel(67, 12) === 255 && pixel(67, 67) === 0;
    });
    check('roundRect sequence conversion precedes length validation', () => {
      const sentinel = {},
        p = rect();
      try {
        proto.roundRect.call(p, 40, 40, 40, 40, [
          1,
          2,
          3,
          4,
          {
            get z() {
              throw sentinel;
            },
          },
        ]);
      } catch (e) {
        clear();
        fill(p);
        return e === sentinel && pixel(20, 20) === 255 && pixel(60, 60) === 0;
      }
      return false;
    });
    check('roundRect invalid radii leave the path alone', () => {
      const p = rect();
      for (const radii of [[], [1, 2, 3, 4, 5], [-1, NaN], { x: 1, y: -1 }]) {
        try {
          proto.roundRect.call(p, 40, 40, 40, 40, radii);
          return false;
        } catch (e) {
          if (!(e instanceof callee.RangeError)) return false;
        }
      }
      clear();
      fill(p);
      return pixel(20, 20) === 255 && pixel(60, 60) === 0;
    });
    check('roundRect resumes at origin after closing', () => {
      const p = new P();
      p.roundRect(20, 40, 40, 40, 20);
      p.lineTo(20, 10);
      clear();
      cp.stroke.call(ctx, p);
      return pixel(20, 25) === 255 && pixel(30, 25) === 0;
    });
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
    for (const kind of ['element', 'offscreen']) {
      const label = [
        owner === window ? 'main' : 'frame',
        callee === window ? 'main' : 'frame',
        kind,
      ].join('/');
      checks.push(...run(owner, callee, kind, label));
    }
  }
  const failed = checks.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
