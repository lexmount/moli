(() => {
  const probe = (owner, callee, kind, label) => {
    const make = () => {
      const canvas =
        kind === 'element'
          ? owner.document.createElement('canvas')
          : new owner.OffscreenCanvas(8, 8);
      canvas.width = canvas.height = 8;
      return canvas;
    };
    const canvas = make(),
      ctx = canvas.getContext('2d');
    const iface =
      kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D';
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
    const is = (x, y, color) => Array.from(ctx.getImageData(x, y, 1, 1).data).join() === color;
    const red = '255,0,0,255',
      green = '0,255,0,255';
    const paint = color => {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 8, 8);
    };
    const fresh = () => {
      ctx.reset();
      paint('red');
    };
    const rect = (x, y, w, h) => {
      ctx.beginPath();
      ctx.rect(x, y, w, h);
    };
    check('clip method length', () => clipMethod.length === 0);
    check('nonzero double paths retain area', () => {
      fresh();
      rect(0, 0, 8, 8);
      ctx.rect(0, 0, 8, 8);
      clip('nonzero');
      paint('lime');
      return is(3, 3, green);
    });
    check('restore does not restore the current path', () => {
      fresh();
      rect(0, 0, 4, 8);
      ctx.save();
      rect(4, 0, 4, 8);
      ctx.restore();
      return !ctx.isPointInPath(1, 1) && ctx.isPointInPath(6, 1);
    });
    check('reset restores an unbounded clip', () => {
      fresh();
      ctx.beginPath();
      clip();
      ctx.reset();
      paint('lime');
      return is(6, 6, green);
    });
    check('dimension reset restores an unbounded clip', () => {
      fresh();
      ctx.beginPath();
      clip();
      canvas.width = 8;
      paint('lime');
      return is(6, 6, green);
    });
    return rows;
  };
  const child = document.getElementById('child').contentWindow;
  const results = [];
  for (const [ownerName, owner] of [
    ['top', window],
    ['child', child],
  ]) {
    for (const [calleeName, callee] of [
      ['top', window],
      ['child', child],
    ]) {
      for (const kind of ['element', 'offscreen']) {
        results.push(...probe(owner, callee, kind, [ownerName, calleeName, kind].join('/')));
      }
    }
  }
  const failure = results.find(row => !row.passed);
  if (failure) throw new Error(JSON.stringify(failure));
  return results.length;
})();
