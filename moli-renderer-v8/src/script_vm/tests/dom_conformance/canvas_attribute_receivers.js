(() => {
  const other = document.querySelector('iframe').contentWindow;
  let checks = 0;
  for (const owner of [window, other]) for (const callee of [window, other]) {
    for (const kind of ['element', 'offscreen']) {
      const canvas = kind === 'element' ? owner.document.createElement('canvas') : new owner.OffscreenCanvas(2, 1);
      const proto = callee[kind === 'element' ? 'CanvasRenderingContext2D' : 'OffscreenCanvasRenderingContext2D'].prototype;
      const context = canvas.getContext('2d', {colorSpace: 'srgb', colorType: 'unorm8', willReadFrequently: true});
      const attributes = Reflect.apply(proto.getContextAttributes, context, []);
      const copy = Reflect.apply(proto.getContextAttributes, context, []);
      copy.colorSpace = 'author';
      const fresh = Reflect.apply(proto.createImageData, context, [1, 1]);
      const image = Reflect.apply(proto.getImageData, context, [0, 0, 1, 1]);
      let reads = 0;
      const reused = canvas.getContext('2d', {get colorType() { reads++; return 'float16'; }});
      if (reused !== context || (kind === 'element' && reads !== 1) ||
          Reflect.apply(proto.getContextAttributes, reused, []).colorType !== 'unorm8' ||
          attributes === copy || attributes.alpha !== true || attributes.colorSpace !== 'srgb' ||
          attributes.colorType !== 'unorm8' || attributes.willReadFrequently !== true ||
          typeof attributes.desynchronized !== 'boolean' || fresh.colorSpace !== 'srgb' ||
          image.colorSpace !== 'srgb') throw Error(kind + ' context settings');
      checks++;
      let traps = 0, caught;
      const proxy = new owner.Proxy(context, {get() { traps++; }});
      try {
        Reflect.apply(proto.getContextAttributes, proxy, []);
      } catch (error) {
        caught = error;
      }
      if (!(caught instanceof callee.TypeError) || traps !== 0) throw Error(kind + ' attribute receiver');
      checks++;
    }
  }
  return checks;
})()
