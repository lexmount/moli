(() => {
    const gl = document.createElement("canvas").getContext("webgl2", {alpha: false});
    const w = 257, h = 256;
    function check(ok, message) {
        if (!ok) throw Error(message);
    }
    function paint(canvas) {
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext("2d");
        ctx.fillStyle = "rgba(28,43,187,0.21)";
        ctx.fillRect(0, 0, 60, 180);
        for (let i = 0; i < 680; i++) {
            const x = (i * 7) % w, y = (i * 23) % h;
            ctx.beginPath();
            ctx.moveTo(x - 13.5, y + 3);
            ctx.quadraticCurveTo(x + 7, y - 8.5, x + 23, y + 5);
            ctx.strokeStyle = i % 2 ? "rgba(178,40,83,0.7)" : "blue";
            ctx.lineWidth = 1.25;
            ctx.stroke();
            if (i % 5 === 0) {
                ctx.fillStyle = "rgba(10,240,37,0.4)";
                ctx.fill();
            }
        }
        return ctx;
    }
    const reference = paint(new OffscreenCanvas(w, h)).getImageData(0, 0, w, h).data;
    check(reference.some(v => v !== 0), "empty reference");
    gl.activeTexture(gl.TEXTURE2);
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    const fb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.viewport(7, 11, 13, 17);
    gl.enable(gl.SCISSOR_TEST);
    gl.colorMask(false, false, true, false);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 8);
    gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 320);
    gl.pixelStorei(gl.PACK_ALIGNMENT, 1);
    for (const transform of [false, true]) {
        const source = transform ? new OffscreenCanvas(w, h) : document.createElement("canvas");
        paint(source);
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, transform);
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, transform);
        if (transform) {
            gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, source);
        } else {
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source);
        }
        source.width = 1;
        check(gl.getError() === gl.NO_ERROR, "upload");
        check(gl.getParameter(gl.PIXEL_UNPACK_BUFFER_BINDING) === null, "unpack buffer");
        check(gl.getParameter(gl.UNPACK_ROW_LENGTH) === 320, "row length");
        check(gl.getParameter(gl.UNPACK_ALIGNMENT) === 8, "alignment");
        check(gl.getParameter(gl.TEXTURE_BINDING_2D) === texture, "texture");
        check(gl.getParameter(gl.ACTIVE_TEXTURE) === gl.TEXTURE2, "active texture");
        check(gl.getParameter(gl.FRAMEBUFFER_BINDING) === fb, "framebuffer");
        check(String(gl.getParameter(gl.VIEWPORT)) === "7,11,13,17", "viewport");
        check(gl.isEnabled(gl.SCISSOR_TEST), "scissor");
        check(String(gl.getParameter(gl.COLOR_WRITEMASK)) === "false,false,true,false", "mask");
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        check(gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE, "framebuffer status");
        const actual = new Uint8Array(reference.length);
        gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, actual);
        check(gl.getError() === gl.NO_ERROR, "read");
        for (let i = 0; i < actual.length; i++) {
            const y = Math.floor(i / (w * 4));
            const j = transform ? i + (h - 1 - 2 * y) * w * 4 : i;
            const expected = transform && i % 4 !== 3
                ? Math.floor((reference[j] * reference[j | 3] + 127) / 255) : reference[j];
            if (actual[i] !== expected) throw Error("mismatch at " + i + " " + actual[i] + " vs " + expected);
        }
    }
    const source = new OffscreenCanvas(w, h);
    paint(source);
    gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 1);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, source);
    check(gl.getError() === gl.INVALID_VALUE, "source bounds");
    gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0);
    const unpack = gl.createBuffer();
    gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, unpack);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, source);
    check(gl.getError() === gl.INVALID_OPERATION, "conflicting unpack buffer");
    check(gl.getParameter(gl.PIXEL_UNPACK_BUFFER_BINDING) === unpack, "user buffer lost");
    return {passed: true};
})()
