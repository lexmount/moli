// Observable compatibility state, shared by HTMLCanvas and OffscreenCanvas.
(() => {
  const results = [];
  for (const kind of ['webgl', 'webgl2']) {
    for (const offscreen of [false, true]) {
      const label = `${offscreen ? 'offscreen' : 'html'}:${kind}`;
      const check = (condition, message) => {
        if (!condition) throw new Error(`${label}: ${message}`);
      };
      const equal = (actual, expected, message) =>
        check(JSON.stringify(actual) === JSON.stringify(expected),
              `${message}: ${JSON.stringify(actual)} != ${JSON.stringify(expected)}`);
      const throwsTypeError = operation => {
        try { operation(); } catch (error) { return error instanceof TypeError; }
        return false;
      };
      const makeCanvas = () => offscreen ? new OffscreenCanvas(320, 180) : document.createElement('canvas');
      const canvas = makeCanvas();
      canvas.width = 320;
      canvas.height = 180;
      const gl = canvas.getContext(kind);
      const parameters = [
        ['SCISSOR_BOX', 0x0C10, Int32Array, [0, 0, 320, 180]],
        ['COLOR_CLEAR_VALUE', 0x0C22, Float32Array, [0, 0, 0, 0]],
        ['COLOR_WRITEMASK', 0x0C23, Array, [true, true, true, true]],
        ['DEPTH_RANGE', 0x0B70, Float32Array, [0, 1]],
        ['BLEND_COLOR', 0x8005, Float32Array, [0, 0, 0, 0]],
        ['ALIASED_LINE_WIDTH_RANGE', 0x846E, Float32Array, Array.from(gl.getParameter(0x846E))],
        ['ALIASED_POINT_SIZE_RANGE', 0x846D, Float32Array, Array.from(gl.getParameter(0x846D))]
      ];
      for (const [name, constant, Type, initial] of parameters) {
        check(gl[name] === constant, `${name} constant`);
        const value = gl.getParameter(constant);
        check(value instanceof Type, `${name} type`);
        check(value.length === initial.length, `${name} length`);
        if (name.startsWith('ALIASED_')) {
          check(value.length === 2 && value[0] > 0 && value[1] >= value[0], `${name} range`);
        }
        equal(Array.from(value), initial, `${name} default`);
        value.fill(7);
        equal(Array.from(gl.getParameter(constant)), initial, `${name} copy`);
        if (value.buffer) {
          structuredClone(value.buffer, { transfer: [value.buffer] });
          equal(Array.from(gl.getParameter(constant)), initial, `${name} detached copy`);
        }
      }
      const query = name => Array.from(gl.getParameter(gl[name]));
      check(gl.scissor(-5, 8, 90, 70) === undefined, 'scissor return');
      equal(query('SCISSOR_BOX'), [-5, 8, 90, 70], 'scissor setter');
      equal(Array.from(gl.getParameter(gl.VIEWPORT)), [0, 0, 320, 180], 'scissor does not change viewport');
      gl.scissor(1, 2, -3, 4);
      equal(query('SCISSOR_BOX'), [-5, 8, 90, 70], 'invalid scissor preserves state');
      equal([gl.getError(), gl.getError()], [gl.INVALID_VALUE, gl.NO_ERROR], 'scissor error');
      gl.scissor(0, 0, 20000, 30000);
      equal(query('SCISSOR_BOX'), [0, 0, 20000, 30000], 'scissor has no viewport clamp');
      gl.clearColor(-1, 0.25, 2, 0.5);
      equal(query('COLOR_CLEAR_VALUE'), [-1, 0.25, 2, 0.5], 'clear color state');
      gl.clearColor(NaN, NaN, NaN, NaN);
      equal(query('COLOR_CLEAR_VALUE'), [0, 0, 0, 1], 'clear color NaN conversion');
      gl.clearColor(0.1, 0.2, 0.3, 0.4);
      equal(query('COLOR_CLEAR_VALUE'), [0.1, 0.2, 0.3, 0.4].map(Math.fround), 'float32 state');
      gl.blendColor(2, 0.5, 0.25, -1);
      equal(query('BLEND_COLOR'), kind === 'webgl2' ? [2, 0.5, 0.25, -1] : [1, 0.5, 0.25, 0],
            'blend color state');
      gl.colorMask(0, {}, '', 'yes');
      equal(query('COLOR_WRITEMASK'), [false, true, false, true], 'boolean conversion');
      gl.depthRange(0.25, 0.75);
      equal(query('DEPTH_RANGE'), [0.25, 0.75], 'depth range setter');
      gl.depthRange(0.75, 0.25);
      equal(query('DEPTH_RANGE'), [0.25, 0.75], 'reversed depth preserves state');
      equal([gl.getError(), gl.getError()], [gl.INVALID_OPERATION, gl.NO_ERROR], 'depth range error');
      gl.depthRange(-1, 2);
      equal(query('DEPTH_RANGE'), [0, 1], 'depth range clamp');
      gl.depthRange(NaN, 0.75);
      equal(query('DEPTH_RANGE'), [0, 0.75], 'NaN near depth clamps to zero');
      gl.depthRange(0.25, NaN);
      equal(query('DEPTH_RANGE'), [0.25, 0], 'NaN far depth clamps to zero');
      let conversions = 0;
      gl.clearColor({ valueOf() { conversions++; return 0.25; } }, 0, 0, 1);
      check(conversions === 1, 'float argument conversion');
      for (const [name, args] of [
        ['scissor', [0, 0, 1, 1]], ['clearColor', [0, 0, 0, 1]],
        ['blendColor', [0, 0, 0, 1]], ['colorMask', [true, true, true, true]],
        ['depthRange', [0, 1]]
      ]) {
        check(gl[name].length === args.length, `${name} length`);
        check(throwsTypeError(() => gl[name](...args.slice(1))), `${name} required arguments`);
        check(throwsTypeError(() => gl[name].call({}, ...args)), `${name} receiver`);
      }
      check(throwsTypeError(() => gl.blendColor(Symbol(), 0, 0, 0)), 'conversion exception');
      check(gl.getError() === gl.NO_ERROR, 'WebIDL failures are not GL errors');
      canvas.width = 500;
      canvas.height = 400;
      equal(query('SCISSOR_BOX'), [0, 0, 20000, 30000], 'resize preserves scissor');
      equal(query('COLOR_CLEAR_VALUE'), [0.25, 0, 0, 1], 'resize preserves clear color');
      const other = makeCanvas().getContext(kind);
      equal(Array.from(other.getParameter(other.BLEND_COLOR)), [0, 0, 0, 0], 'context isolation');
      check(!Object.getOwnPropertyNames(gl).some(name => name.startsWith('__moliWebGl')), 'private state');
      results.push(label);
    }
  }
  return JSON.stringify(results);
})()
