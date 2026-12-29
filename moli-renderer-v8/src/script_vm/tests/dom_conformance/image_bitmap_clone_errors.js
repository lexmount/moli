(() => {
  const run = (owner, callee, label) => {
    const checks = [];
    const check = (name, run) => {
      try {
        run();
        checks.push({ name: label + ': ' + name, passed: true });
      } catch (error) {
        checks.push({ name: label + ': ' + name, passed: false, error: String(error) });
      }
    };
    const assert = (value, message = 'assertion failed') => {
      if (!value) throw new Error(message);
    };
    const throws = (run, expected = 'DataCloneError') => {
      try {
        run();
      } catch (error) {
        assert(error instanceof callee.DOMException && error.name === expected, String(error));
        return;
      }
      throw new Error('expected ' + expected);
    };
    const make = (colorSpace = 'srgb', colorType = 'unorm8') => {
      const canvas = new owner.OffscreenCanvas(2, 1);
      const context = canvas.getContext('2d', { colorSpace, colorType });
      const data =
        colorType === 'float16'
          ? new owner.Float16Array([1.25, -0.25, 0.125, 0.5, 0.25, 0.5, 0.75, 1])
          : new owner.Uint8ClampedArray([17, 34, 51, 255, 255, 0, 128, 128]);
      context.putImageData(
        new owner.ImageData(data, 2, 1, {
          colorSpace,
          pixelFormat: colorType === 'float16' ? 'rgba-float16' : 'rgba-unorm8',
        }),
        0,
        0,
      );
      return canvas.transferToImageBitmap();
    };
    check('closed bitmap rejects ordinary cloning', () => {
      const bitmap = make();
      bitmap.close();
      throws(() => callee.structuredClone(bitmap));
    });
    check('getter closes referenced transfer before transfer steps', () => {
      const bitmap = make(),
        buffer = new owner.ArrayBuffer(4);
      throws(() =>
        callee.structuredClone(
          {
            bitmap,
            get value() {
              bitmap.close();
              return 1;
            },
          },
          { transfer: [bitmap, buffer] },
        ),
      );
      assert(buffer.byteLength === 4);
    });
    check('getter closes unreferenced transfer before transfer steps', () => {
      const bitmap = make(),
        buffer = new owner.ArrayBuffer(4);
      throws(() =>
        callee.structuredClone(
          {
            get value() {
              bitmap.close();
              return 1;
            },
          },
          { transfer: [bitmap, buffer] },
        ),
      );
      assert(buffer.byteLength === 4);
    });
    check('serialization failure leaves all senders usable', () => {
      const bitmap = make(),
        buffer = new owner.ArrayBuffer(4);
      throws(() => callee.structuredClone({ bitmap, bad() {} }, { transfer: [bitmap, buffer] }));
      assert(bitmap.width === 2 && buffer.byteLength === 4);
      bitmap.close();
    });
    check('duplicate transfer rejects before message getters', () => {
      const bitmap = make();
      let reads = 0;
      throws(() =>
        callee.structuredClone(
          {
            get value() {
              reads++;
            },
          },
          { transfer: [bitmap, bitmap] },
        ),
      );
      assert(reads === 0 && bitmap.width === 2);
      bitmap.close();
    });
    check('author proxies and forged prototypes have no native brand', () => {
      const bitmap = make();
      let traps = 0;
      const revoked = owner.Proxy.revocable(bitmap, {});
      revoked.revoke();
      for (const value of [
        new owner.Proxy(bitmap, {
          get() {
            traps++;
          },
        }),
        revoked.proxy,
        Object.create(bitmap),
        Object.create(owner.ImageBitmap.prototype),
      ]) {
        throws(() => callee.structuredClone(1, { transfer: [value] }));
      }
      throws(() =>
        callee.structuredClone(
          new owner.Proxy(bitmap, {
            get() {
              traps++;
            },
          }),
        ),
      );
      assert(traps === 0 && bitmap.width === 2);
      bitmap.close();
    });
    check('getter detaches ArrayBuffer before mixed transfer steps', () => {
      const bitmap = make(),
        buffer = new owner.ArrayBuffer(4);
      throws(() =>
        callee.structuredClone(
          {
            bitmap,
            get value() {
              owner.structuredClone(buffer, { transfer: [buffer] });
              return 1;
            },
          },
          { transfer: [buffer, bitmap] },
        ),
      );
      assert(bitmap.width === 2);
      bitmap.close();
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
    const label = [owner === window ? 'main' : 'frame', callee === window ? 'main' : 'frame'].join('/');
    checks.push(...run(owner, callee, label));
  }
  const failed = checks.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
