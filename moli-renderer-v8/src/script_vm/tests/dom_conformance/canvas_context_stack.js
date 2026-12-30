(() => {
  const run = (owner, callee, kind, label) => {
    const checks = [];
    const check = (name, passed) => checks.push({ name: label + ':' + name, passed: !!passed });
    const make = (width = 8, height = 8) => {
      const canvas =
        kind === 'element'
          ? owner.document.createElement('canvas')
          : new owner.OffscreenCanvas(width, height);
      canvas.width = width;
      canvas.height = height;
      return [canvas, canvas.getContext('2d')];
    };
    const iface = kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D';
    const proto = callee[iface].prototype;
    const call = (ctx, name, ...args) => Reflect.apply(proto[name], ctx, args);
    const get = (ctx, name) => Reflect.apply(Object.getOwnPropertyDescriptor(proto, name).get, ctx, []);
    const equal = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    const matrix = (ctx) => {
      const m = call(ctx, 'getTransform');
      return [m.a, m.b, m.c, m.d, m.e, m.f];
    };
    const pixel = (ctx, x, y) => Array.from(call(ctx, 'getImageData', x, y, 1, 1).data);
    if (owner.document) {
      const other =
        kind === 'element' ? new owner.OffscreenCanvas(8, 8) : owner.document.createElement('canvas');
      const ctx = other.getContext('2d');
      for (const name of ['save', 'restore', 'reset']) {
        ctx.globalAlpha = 0.25;
        ctx.save();
        ctx.globalAlpha = 0.75;
        let error;
        try {
          call(ctx, name);
        } catch (caught) {
          error = caught;
        }
        const unchanged = ctx.globalAlpha === 0.75;
        ctx.restore();
        check(
          name + ' rejects the other 2D context without changing its drawing stack',
          error instanceof callee.TypeError && unchanged && ctx.globalAlpha === 0.25,
        );
      }
    }
    if (kind === 'offscreen') {
      const [canvas, ctx] = make();
      ctx.lineWidth = 2;
      ctx.fillStyle = '#00ff00';
      call(ctx, 'translate', 4, 0);
      call(ctx, 'save');
      ctx.lineWidth = 3;
      ctx.fillStyle = '#ff0000';
      call(ctx, 'resetTransform');
      call(ctx, 'fillRect', 0, 0, 8, 8);
      const bitmap = canvas.transferToImageBitmap();
      call(ctx, 'restore');
      check(
        'transfer preserves drawing stack',
        get(ctx, 'lineWidth') === 2 && get(ctx, 'fillStyle') === '#00ff00' && matrix(ctx)[4] === 4,
      );
      check('restore cannot resurrect transferred pixels', equal(pixel(ctx, 1, 1), [0, 0, 0, 0]));
      call(ctx, 'fillRect', 0, 0, 4, 4);
      check('restored state paints replacement bitmap', equal(pixel(ctx, 5, 1), [0, 255, 0, 255]));
      bitmap.close();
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
