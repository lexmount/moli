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
      ctx.globalAlpha = 0.25;
      check('shared save across 2D context interfaces', call(ctx, 'save') === undefined);
      ctx.globalAlpha = 0.75;
      call(ctx, 'restore');
      check('shared state across 2D context interfaces', ctx.globalAlpha === 0.25);
      call(ctx, 'reset');
      check('shared reset across 2D context interfaces', ctx.globalAlpha === 1);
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
