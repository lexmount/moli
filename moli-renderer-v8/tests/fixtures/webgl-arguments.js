// Check the WebIDL boundary using drawing calls that do not need a GPU result.
(() => {
  for (const kind of ['webgl', 'webgl2']) {
    for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
      const gl = canvas.getContext(kind);
      const check = (condition, message) => {
        if (!condition) throw new Error(`${kind}: ${message}`);
      };
      const caught = operation => {
        try { operation(); } catch (error) { return error; }
      };
      const typeError = (operation, message) => check(caught(operation) instanceof TypeError, message);
      const sentinel = new Error('author valueOf');
      const throwing = { valueOf() { throw sentinel; } };
      const texture = gl.createTexture();
      const image = new ImageData(1, 1);
      const pixels = new Uint8Array(4);
      const image2D = [gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE];
      const sized2D = [gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE];

      typeError(() => gl.bindTexture(gl.TEXTURE_2D, {}), 'bindTexture rejects a plain object');
      typeError(() => gl.bindTexture(gl.TEXTURE_2D, Object.create(WebGLTexture.prototype)),
                'bindTexture requires the native brand');
      typeError(() => gl.bindTexture(throwing), 'bindTexture checks arity before conversion');
      gl.bindTexture(gl.TEXTURE_2D, null);
      gl.bindTexture(gl.TEXTURE_2D, undefined);
      gl.bindTexture(gl.TEXTURE_2D, texture);
      const converted = [];
      const number = (name, value) => ({ valueOf() { converted.push(name); return value; } });
      gl.texParameteri(number('target', gl.TEXTURE_2D), number('pname', gl.TEXTURE_MIN_FILTER),
                       number('value', gl.NEAREST));
      check(converted.join(',') === 'target,pname,value', 'texParameteri converts in argument order');
      check(caught(() => gl.texParameteri(throwing, gl.TEXTURE_MIN_FILTER, gl.NEAREST)) === sentinel,
            'texParameteri propagates the original exception');
      typeError(() => gl.texParameteri(throwing, gl.TEXTURE_MIN_FILTER), 'texParameteri checks arity');

      const numericMethods = [
        ['clearDepth', [1]], ['clearStencil', [0]], ['frontFace', [gl.CCW]],
        ['cullFace', [gl.BACK]], ['stencilMask', [0xffffffff]], ['disable', [gl.BLEND]],
        ['drawElements', [gl.TRIANGLES, 0, gl.UNSIGNED_SHORT, 0]]
      ];
      for (const [name, args] of numericMethods) {
        typeError(() => gl[name](...args.slice(0, -1)), `${name} checks arity`);
        check(caught(() => gl[name](...args.slice(0, -1), throwing)) === sentinel,
              `${name} converts its last argument`);
      }
      typeError(() => gl.depthMask(), 'depthMask checks arity');
      gl.depthMask(Symbol()); // WebIDL boolean conversion accepts symbols.

      gl.texImage2D(...image2D, image);
      gl.texImage2D(...sized2D, pixels);
      gl.texImage2D(...sized2D, null);
      gl.texImage2D(...sized2D, undefined);
      typeError(() => gl.texImage2D(...image2D, null), 'six-argument upload needs an image');
      typeError(() => gl.texImage2D(...image2D, Object.create(ImageData.prototype)), 'image brand');
      typeError(() => gl.texImage2D(throwing, ...image2D.slice(1), image, 0),
                'seven arguments match no upload overload');
      typeError(() => gl.texImage2D(...sized2D), 'eight arguments match no upload overload');
      const resizable = new Uint8Array(new ArrayBuffer(4, { maxByteLength: 8 }));
      typeError(() => gl.texImage2D(...sized2D, resizable), 'upload rejects resizable views');
      check(caught(() => gl.texImage2D(gl.TEXTURE_2D, 0, throwing, ...sized2D.slice(3), pixels)) === sentinel,
            'texImage2D propagates numeric conversion errors');

      if (kind === 'webgl2') {
        for (const name of ['bindVertexArray', 'deleteVertexArray']) {
          typeError(() => gl[name](), `${name} checks arity`);
          typeError(() => gl[name](texture), `${name} rejects the wrong WebGL object type`);
          gl[name](null);
          gl[name](undefined);
        }
        const vao = gl.createVertexArray();
        gl.bindVertexArray(vao);
        gl.deleteVertexArray(vao);
        gl.texImage2D(...sized2D, image);
        gl.texImage2D(...sized2D, pixels, 0);
        typeError(() => gl.texImage2D(...sized2D, null, 0), 'source-offset upload requires a view');
        check(caught(() => gl.texImage2D(...sized2D, throwing)) === sentinel, 'buffer offset conversion');
        check(caught(() => gl.texImage2D(...sized2D, pixels, throwing)) === sentinel, 'source offset conversion');

        gl.bindTexture(gl.TEXTURE_3D, gl.createTexture());
        const sized3D = [gl.TEXTURE_3D, 0, gl.RGBA, 1, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE];
        gl.texImage3D(...sized3D, pixels);
        gl.texImage3D(...sized3D, image);
        gl.texImage3D(...sized3D, null);
        gl.texImage3D(...sized3D, pixels, 0);
        typeError(() => gl.texImage3D(...sized3D), 'texImage3D checks arity');
        typeError(() => gl.texImage3D(...sized3D, null, 0), '3D source-offset upload requires a view');
        check(caught(() => gl.texImage3D(...sized3D, pixels, throwing)) === sentinel, '3D source offset conversion');
      } else {
        typeError(() => gl.texImage2D(...sized2D, pixels.buffer), 'a bare buffer is not a view');
        gl.texImage2D(...sized2D, pixels, throwing); // WebGL 1 ignores trailing arguments.
      }

      for (const name of ['getProgramParameter', 'getActiveAttrib', 'getActiveUniform']) {
        for (const program of [null, undefined]) {
          typeError(() => gl[name](program, throwing), `${name} requires a non-null program`);
        }
      }
      check(gl.getError() === gl.NO_ERROR, 'conversion exceptions do not set a GL error');
    }
  }
  return 'ok';
})()
