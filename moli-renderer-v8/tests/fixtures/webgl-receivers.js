(() => {
  const one = WebGLRenderingContext.prototype;
  const two = WebGL2RenderingContext.prototype;
  if (Object.getPrototypeOf(WebGLRenderingContext) !== Function.prototype ||
      Object.getPrototypeOf(WebGL2RenderingContext) !== Function.prototype ||
      Object.getPrototypeOf(one) !== Object.prototype ||
      Object.getPrototypeOf(two) !== Object.prototype ||
      Object.getPrototypeOf(gl) !== one || Object.getPrototypeOf(gl2) !== two ||
      gl instanceof WebGL2RenderingContext || gl2 instanceof WebGLRenderingContext)
    return 'prototypes';

  let conversions = 0;
  const input = { [Symbol.toPrimitive]() { ++conversions; return 1; } };
  for (const [proto, context, other] of [[one, gl, gl2], [two, gl2, gl]]) {
    for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(proto))) {
      if (name === 'constructor') continue;
      for (const fn of [descriptor.get, descriptor.set, descriptor.value]) {
        if (typeof fn !== 'function') continue;
        const args = Array(Math.max(fn.length, 1)).fill(input);
        try {
          fn.apply(other, args);
          return name + ' accepted a different interface';
        } catch (error) {
          if (!(error instanceof TypeError) || conversions) return name + ' receiver check';
        }
      }
    }
    for (const receiver of [Object.create(proto), new Proxy(context, {}), {}]) {
      try { proto.scissor.call(receiver, input, 0, 1, 1); return 'accepted'; }
      catch (e) { if (!(e instanceof TypeError) || conversions) return 'conversion'; }
    }

    for (const name of ['drawingBufferColorSpace', 'unpackColorSpace']) {
      const sibling = name === 'drawingBufferColorSpace' ? 'unpackColorSpace' : 'drawingBufferColorSpace';
      const {get, set} = Object.getOwnPropertyDescriptor(proto, name);
      if (get.length !== 0 || set.length !== 1 || context[name] !== 'srgb')
        return name + ' default';
      let calls = 0;
      const p3 = { [Symbol.toPrimitive](hint) { ++calls; return hint === 'string' ? 'display-p3' : ''; } };
      if (set.call(context, p3) !== undefined || calls !== 1) return name + ' conversion';
      context[name] = 'unknown';
      context[name] = 'SRGB';
      if (get.call(context, input) !== 'display-p3' || conversions ||
          other[name] !== 'srgb' || context[sibling] !== 'srgb')
        return name + ' state';
      const marker = { toString() { throw marker; } };
      try { context[name] = marker; return name + ' swallowed exception'; }
      catch (e) { if (e !== marker) return name + ' replaced exception'; }
      for (const value of [Symbol(), 'rec2020', 'srgb-linear']) {
        try { context[name] = value; return name + ' accepted ' + String(value); }
        catch (e) { if (!(e instanceof TypeError)) return name + ' wrong exception'; }
      }
      if (context[name] !== 'display-p3') return name + ' overwritten';
      context[name] = 'srgb';
      if (context[name] !== 'srgb') return name + ' reset';
    }
  }

  // The original functions still work on their own receivers after detaching both prototypes.
  for (const [proto, context, size, red] of [[one, gl, 4096, 1], [two, gl2, 8192, 2]]) {
    Object.setPrototypeOf(context, null);
    proto.scissor.call(context, 0, 0, -1, 0);
    if (proto.getError.call(context) !== 0x501) return 'scissor';
    if (proto.getParameter.call(context, 0x0d33) !== size) return 'versioned query';
    proto.blendColor.call(context, 2, 0, 0, 1);
    if (proto.getParameter.call(context, 0x8005)[0] !== red) return 'versioned state';
  }
  return 'ok';
})()
