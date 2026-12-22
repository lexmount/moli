// Even when built alongside Molio with ANGLE installed, the default CLI
// exposes the WebGL API and leaves the caller's readback buffer untouched.
(() => {
    for (const version of ["webgl", "webgl2"]) {
        for (const canvas of [document.createElement("canvas"), new OffscreenCanvas(2, 2)]) {
            const gl = canvas.getContext(version);
            if (!gl) throw Error(`Missing ${version} facade on ${canvas.constructor.name}`);
            const pixel = new Uint8Array([5, 6, 7, 8]);
            gl.clearColor(1, 0, 0, 1);
            gl.clear(gl.COLOR_BUFFER_BIT);
            gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
            if (String(pixel) !== "5,6,7,8") {
                throw Error(`${canvas.constructor.name} ${version} returned ${pixel}`);
            }
        }
    }
    return true;
})()
