// A single draw covers the canvas. Swap the two halves each frame so that
// a skipped draw or a stale drawing buffer changes the expected pixels.
((width, height, frames, api = "webgl2") => {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    canvas.style.display = "block";
    document.body.appendChild(canvas);

    const start = performance.now();
    const gl = canvas.getContext(api, {
        antialias: false, depth: false, preserveDrawingBuffer: true,
    });
    if (!gl) throw Error(api + " context unavailable");
    const context = performance.now() - start;
    const program = gl.createProgram();
    function attach(type, source) {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS))
            throw Error(gl.getShaderInfoLog(shader));
        gl.attachShader(program, shader);
    }
    attach(gl.VERTEX_SHADER, `
        attribute vec2 position;
        void main() { gl_Position = vec4(position, 0., 1.); }`);
    attach(gl.FRAGMENT_SHADER, `
        precision highp float;
        uniform float flip;
        void main() {
            float red = abs(flip - step(${width / 2}.0, gl_FragCoord.x));
            gl_FragColor = vec4(red, 1. - red, 0., 1.);
        }`);
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS))
        throw Error(gl.getProgramInfoLog(program));
    gl.useProgram(program);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const pos = gl.getAttribLocation(program, "position");
    gl.enableVertexAttribArray(pos);
    gl.vertexAttribPointer(pos, 2, gl.FLOAT, false, 0, 0);
    const flip = gl.getUniformLocation(program, "flip");
    function draw(i) {
        gl.uniform1f(flip, i & 1);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        gl.finish();
    }
    draw(0);
    const first = performance.now() - start;
    if (!frames) return; // Screenshot case. The CLI reads back the canvas.

    for (let i = 1; i <= 10; ++i) draw(i);
    const times = [performance.now()];
    for (let i = 1; i <= frames; ++i) {
        draw(i);
        times.push(performance.now());
    }

    // Keep the full-frame readback and validation outside the timed loop.
    const pixels = new Uint8Array(width * height * 4);
    gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    if (gl.getError() || gl.isContextLost()) throw Error("WebGL failure");
    for (let i = 0; i < pixels.length; i += 4) {
        const red = ((i / 4 % width >= width / 2) ^ (frames & 1)) * 255;
        if (pixels[i] !== red || pixels[i + 1] !== 255 - red ||
            pixels[i + 2] !== 0 || pixels[i + 3] !== 255)
            throw Error("Unexpected pixel at " + i / 4);
    }
    const info = gl.getExtension("WEBGL_debug_renderer_info");
    return {context, first, times, renderer: gl.getParameter(info.UNMASKED_RENDERER_WEBGL)};
})
