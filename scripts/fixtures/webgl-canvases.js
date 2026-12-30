(async () => {
    function check(ok, label) {
        if (!ok) throw Error(label);
    }
    function checkReceivers(gl1, gl2) {
        function rejects(call, label) {
            try { call(); } catch (e) {
                if (e instanceof TypeError) return;
                throw e;
            }
            throw Error(label);
        }
        let conversions = 0;
        const argument = { [Symbol.toPrimitive]() { conversions++; return 0; } };
        for (const [own, other] of [[gl1, gl2], [gl2, gl1]]) {
            const proto = Object.getPrototypeOf(own);
            const width = Object.getOwnPropertyDescriptor(proto, "drawingBufferWidth").get;
            rejects(() => proto.isContextLost.call(other), "borrowed isContextLost");
            rejects(() => proto.clear.call(other, argument), "borrowed clear");
            rejects(() => width.call(other), "borrowed drawingBufferWidth");
            for (const name of ["drawingBufferColorSpace", "unpackColorSpace"]) {
                const color = Object.getOwnPropertyDescriptor(proto, name);
                rejects(() => color.set.call(other, argument), "borrowed " + name);
                rejects(() => color.get.call(other), "borrowed " + name);
                if (own[name] !== "srgb") throw Error("default " + name);
                let reads = 0;
                own[name] = { toString() { ++reads; return "display-p3"; } };
                if (reads !== 1 || own[name] !== "srgb") throw Error("unsupported " + name);
                rejects(() => { own[name] = Symbol(); }, "invalid " + name);
                own[name] = "unknown";
                if (color.get.call(own, argument) !== "srgb" || other[name] !== "srgb")
                    throw Error("state " + name);
                own[name] = "srgb";
            }
            if (conversions) throw Error("converted before receiver check");
            const expectedWidth = own.drawingBufferWidth;
            Object.setPrototypeOf(own, null);
            const color = Object.getOwnPropertyDescriptor(proto, "unpackColorSpace");
            color.set.call(own, "display-p3");
            if (proto.isContextLost.call(own) || width.call(own) !== expectedWidth ||
                color.get.call(own) !== "srgb")
                throw Error("detached WebGL prototype");
            color.set.call(own, "srgb");
            Object.setPrototypeOf(own, proto);
        }
        const vao = gl1.getExtension("OES_vertex_array_object");
        if (vao) {
            rejects(() => vao.bindVertexArrayOES.call(gl1, null), "borrowed VAO extension");
            const array = vao.createVertexArrayOES();
            vao.bindVertexArrayOES(array);
            if (!vao.isVertexArrayOES(array)) throw Error("WebGL 1 VAO extension");
            vao.bindVertexArrayOES(null);
            vao.deleteVertexArrayOES(array);
        }
    }
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 16;
    document.body.appendChild(canvas);
    const gl = canvas.getContext("webgl2", {preserveDrawingBuffer: true});
    check(gl && gl === canvas.getContext("webgl2") && !canvas.getContext("2d"), "mode");
    check(gl.canvas === canvas && gl.getParameter(gl.VERSION).startsWith("WebGL 2"), "version");
    const shader = gl.createShader(gl.VERTEX_SHADER);
    gl.shaderSource(shader, "invalid shader");
    gl.compileShader(shader);
    check(!gl.getShaderParameter(shader, gl.COMPILE_STATUS) && gl.getShaderInfoLog(shader), "compile");

    gl.clearColor(1, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.enable(gl.SCISSOR_TEST);
    gl.scissor(0, 0, 16, 8);
    gl.clearColor(0, 1, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const p = new Uint8Array(4);
    gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, p);
    check(String(p) === "0,255,0,255", "GL origin");
    const framebuffer = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
    gl.pixelStorei(gl.PACK_SKIP_PIXELS, 2);
    check(canvas.toDataURL().startsWith("data:image/png;base64,"), "export");
    const ctx = document.createElement("canvas").getContext("2d");
    ctx.drawImage(canvas, 0, 0);
    check(String(ctx.getImageData(0, 0, 1, 1).data) === "255,0,0,255", "canvas origin");
    check(gl.getParameter(gl.FRAMEBUFFER_BINDING) === framebuffer, "framebuffer restore");
    check(gl.getParameter(gl.PACK_SKIP_PIXELS) === 2, "pack restore");
    gl.deleteFramebuffer(framebuffer);
    gl.pixelStorei(gl.PACK_SKIP_PIXELS, 0);
    check(gl.getError() === gl.NO_ERROR, "readback error");

    function uniforms() {
        const program = gl.createProgram();
        for (const [type, source] of [
            [gl.VERTEX_SHADER, `#version 300 es
                uniform bool enabled;
                uniform ivec2 offset;
                uniform int count;
                void main() { gl_Position = vec4(vec2(offset), float(count), enabled ? 1.0 : 0.0); }`],
            [gl.FRAGMENT_SHADER, `#version 300 es
                precision highp float; out vec4 c; void main() { c = vec4(1); }`],
        ]) {
            const shader = gl.createShader(type);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            gl.attachShader(program, shader);
        }
        gl.linkProgram(program);
        check(gl.getProgramParameter(program, gl.LINK_STATUS), "uniform link");
        return program;
    }
    const a = uniforms(), b = uniforms();
    gl.useProgram(a);
    const enabled = gl.getUniformLocation(a, "enabled");
    const offset = gl.getUniformLocation(a, "offset");
    const count = gl.getUniformLocation(a, "count");
    gl.uniform1i(enabled, 1);
    gl.uniform2i(offset, 2, -3);
    gl.uniform1i(count, 16777217);
    gl.useProgram(b);
    check(gl.getUniform(a, enabled) === true, "boolean uniform");
    const vector = gl.getUniform(a, offset);
    check(vector instanceof Int32Array && String(vector) === "2,-3", "integer vector");
    check(gl.getUniform(a, count) === 16777217 && !gl.getError(), "full integer precision");
    check(gl.getUniform(b, count) === null && gl.getError() === gl.INVALID_OPERATION, "location owner");

    const query = gl.createQuery();
    const target = gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN;
    gl.beginQuery(target, query);
    check(gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE) === null &&
        gl.getError() === gl.INVALID_OPERATION, "active query");
    gl.endQuery(target);
    gl.finish();
    await Promise.resolve();
    check(gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE) === false &&
        gl.getQueryParameter(query, gl.QUERY_RESULT) === 0, "query before next task");
    gl.beginQuery(target, query);
    gl.deleteQuery(query);
    check(gl.getQuery(target, gl.CURRENT_QUERY) === null && !gl.getError(), "deleted active query");

    const off = new OffscreenCanvas(2, 2);
    const gl1 = off.getContext("webgl");
    checkReceivers(gl1, gl);
    gl1.clearColor(0, 0, 1, 1);
    gl1.clear(gl1.COLOR_BUFFER_BIT);
    ctx.drawImage(off.transferToImageBitmap(), 0, 0);
    check(String(ctx.getImageData(0, 0, 1, 1).data) === "0,0,255,255", "offscreen transfer");
    gl1.readPixels(0, 0, 1, 1, gl1.RGBA, gl1.UNSIGNED_BYTE, p);
    check(String(p) === "0,0,0,0", "new drawing buffer");

    // Three.js r180 uses WebGL 2. Exercise an actual GLES 2 shader pair too.
    const program = gl1.createProgram();
    for (const [type, source] of [
        [gl1.VERTEX_SHADER, "attribute vec2 pos; void main(){gl_Position=vec4(pos,0.,1.);}"],
        [gl1.FRAGMENT_SHADER, "precision mediump float; void main(){gl_FragColor=vec4(1.,0.,1.,1.);}"],
    ]) {
        const shader = gl1.createShader(type);
        gl1.shaderSource(shader, source);
        gl1.compileShader(shader);
        gl1.attachShader(program, shader);
    }
    gl1.linkProgram(program);
    check(gl1.getProgramParameter(program, gl1.LINK_STATUS), "WebGL 1 link");
    gl1.useProgram(program);
    gl1.bindBuffer(gl1.ARRAY_BUFFER, gl1.createBuffer());
    gl1.bufferData(gl1.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl1.STATIC_DRAW);
    const pos = gl1.getAttribLocation(program, "pos");
    gl1.enableVertexAttribArray(pos);
    gl1.vertexAttribPointer(pos, 2, gl1.FLOAT, false, 0, 0);
    gl1.drawArrays(gl1.TRIANGLES, 0, 3);
    gl1.readPixels(0, 0, 1, 1, gl1.RGBA, gl1.UNSIGNED_BYTE, p);
    check(String(p) === "255,0,255,255" && !gl1.getError(), "WebGL 1 triangle");

    const opaque = new OffscreenCanvas(2, 2).getContext("webgl2", {alpha: false});
    opaque.clearColor(0, 0, 1, .25);
    function readAlpha() {
        opaque.clear(opaque.COLOR_BUFFER_BIT);
        opaque.readPixels(0, 0, 1, 1, opaque.RGBA, opaque.UNSIGNED_BYTE, p);
        return p[3];
    }
    check(readAlpha() === 255 && !opaque.getParameter(opaque.ALPHA_BITS), "opaque canvas");
    const texture = opaque.createTexture();
    opaque.bindTexture(opaque.TEXTURE_2D, texture);
    opaque.texStorage2D(opaque.TEXTURE_2D, 1, opaque.RGBA8, 2, 2);
    const fbo = opaque.createFramebuffer();
    opaque.bindFramebuffer(opaque.FRAMEBUFFER, fbo);
    opaque.framebufferTexture2D(opaque.FRAMEBUFFER, opaque.COLOR_ATTACHMENT0, opaque.TEXTURE_2D, texture, 0);
    check(readAlpha() === 64, "alpha in user framebuffer");
    opaque.deleteFramebuffer(fbo);
    check(readAlpha() === 255 && !opaque.getError(), "opaque canvas after framebuffer deletion");

    const buffer = gl.createBuffer();
    gl1.bindBuffer(gl1.ARRAY_BUFFER, buffer);
    check(gl1.getError() === gl1.INVALID_OPERATION, "foreign object");
    const loss = gl.getExtension("WEBGL_lose_context");
    const order = [];
    const lost = new Promise(resolve => canvas.addEventListener("webglcontextlost", e => {
        order.push("lost");
        e.preventDefault();
        resolve(e.isTrusted && e instanceof WebGLContextEvent);
    }));
    const restored = new Promise(resolve => canvas.addEventListener("webglcontextrestored", resolve));
    loss.loseContext();
    check(!order.length && gl.isContextLost(), "loss before event");
    check(gl.drawingBufferWidth === 0 && gl.drawingBufferHeight === 0, "lost drawing buffer");
    check(gl.getError() === gl.CONTEXT_LOST_WEBGL && !gl.getError(), "single loss error");
    check(await lost && gl.isContextLost(), "context loss");
    loss.restoreContext();
    check(gl.isContextLost(), "deferred restore");
    await restored;
    check(!gl.isContextLost(), "context restore");
    check(gl.drawingBufferWidth === 16 && gl.drawingBufferHeight === 16, "restored drawing buffer");
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    check(gl.getError() === gl.INVALID_OPERATION, "stale buffer");

    const offLoss = gl1.getExtension("WEBGL_lose_context");
    offLoss.loseContext();
    const event = await new Promise(resolve => off.addEventListener("webglcontextlost", resolve));
    check(event.cancelable && gl1.getError() === gl1.CONTEXT_LOST_WEBGL, "offscreen loss");
    offLoss.restoreContext();
    check(gl1.getError() === gl1.INVALID_OPERATION && gl1.isContextLost(), "uncanceled loss");

    const workerUrl = URL.createObjectURL(new Blob([`onmessage = () => {
        const gl = new OffscreenCanvas(4, 4).getContext("webgl2");
        (${checkReceivers})(new OffscreenCanvas(4, 4).getContext("webgl"), gl);
        if (typeof WEBGL_debug_renderer_info !== "undefined" ||
            typeof WEBGL_lose_context !== "undefined" ||
            !gl.getExtension("WEBGL_debug_renderer_info").UNMASKED_VENDOR_WEBGL ||
            typeof gl.getExtension("WEBGL_lose_context").loseContext !== "function")
            throw Error("worker extension exposure");
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        const pixel = new Uint8Array(4);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
        postMessage([...pixel]);
    }`], {type: "text/javascript"}));
    const worker = new Worker(workerUrl);
    const workerPixel = await new Promise((resolve, reject) => {
        worker.onmessage = event => resolve(event.data);
        worker.onerror = event => reject(Error(event.message));
        worker.postMessage(null);
    });
    worker.terminate();
    URL.revokeObjectURL(workerUrl);
    check(String(workerPixel) === "0,255,0,255", "worker");
    return {passed: true};
})()
