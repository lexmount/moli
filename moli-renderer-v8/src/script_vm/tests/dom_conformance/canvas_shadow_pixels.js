(() => {
  const probe = (owner, callee, kind, label) => {
    const rows = [];
    function check(name, run) {
      try {
        run();
        rows.push({name: label + ': ' + name, passed: true});
      } catch (error) {
        rows.push({name: label + ': ' + name, passed: false, error: String(error)});
      }
    }
    const prototype = callee[kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D'].prototype;
    const call = (ctx, name, ...args) => Reflect.apply(prototype[name], ctx, args);
    const make = () => {
      const canvas = kind === 'element' ? owner.document.createElement('canvas') : new owner.OffscreenCanvas(32, 16);
      canvas.width = 32;
      canvas.height = 16;
      return [canvas, canvas.getContext('2d')];
    };
    const near = (ctx, x, y, expected) => {
      const pixel = Array.from(call(ctx, 'getImageData', x, y, 1, 1).data);
      if (!pixel.every((v, i) => Math.abs(v - expected[i]) <= 3)) throw Error('pixel ' + pixel);
    };
    for (const reset of ['reset', 'resize']) {
      check('shadow drawing follows ' + reset, () => {
        const [canvas, ctx] = make();
        ctx.shadowColor = 'blue';
        ctx.shadowOffsetX = 8;
        call(ctx, 'save');
        ctx.shadowColor = 'lime';
        ctx.shadowOffsetX = 16;
        if (reset === 'reset') call(ctx, 'reset');
        else canvas.width = 32;
        ctx.fillStyle = 'red';
        call(ctx, 'fillRect', -8, 0, 8, 16);
        near(ctx, 4, 8, [0, 0, 0, 0]);
      });
    }
    check('conversion exceptions do not draw either image', () => {
      const [, ctx] = make();
      ctx.fillStyle = 'red';
      call(ctx, 'fillRect', 0, 0, 32, 16);
      const sentinel = new Error('sentinel');
      let caught;
      try {
        call(ctx, 'fillRect', {
          valueOf() { ctx.shadowColor = 'blue'; ctx.shadowOffsetX = 8; return -8; }
        }, {valueOf() { throw sentinel; }}, 8, 16);
      } catch (error) {
        caught = error;
      }
      if (caught !== sentinel) throw Error('lost conversion exception');
      near(ctx, 4, 8, [255, 0, 0, 255]);
    });
    check('raw pixel upload and clearing do not cast shadows', () => {
      const [, ctx] = make();
      ctx.shadowColor = 'blue';
      ctx.shadowOffsetX = 8;
      call(ctx, 'putImageData', new owner.ImageData(new owner.Uint8ClampedArray([255, 0, 0, 255]), 1, 1), 0, 0);
      near(ctx, 8, 0, [0, 0, 0, 0]);
      call(ctx, 'clearRect', 0, 0, 1, 1);
      near(ctx, 0, 0, [0, 0, 0, 0]);
      near(ctx, 8, 0, [0, 0, 0, 0]);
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
