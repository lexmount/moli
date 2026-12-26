// A worker owns the drawing buffer. The window should see each completed
// frame on the original canvas, even when the second draw doesn't resize it.
(async () => {
    const source = `
        let gl;
        onmessage = ({data}) => {
            if (data.canvas) {
                gl = data.canvas.getContext(data.api, {preserveDrawingBuffer: data.preserve});
                data.canvas.width = 4;
            }
            const before = new Uint8Array(4);
            gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, before);
            gl.clearColor(...data.color);
            gl.clear(gl.COLOR_BUFFER_BIT);
            postMessage([...before]);
        }`;
    const url = URL.createObjectURL(new Blob([source], {type: "text/javascript"}));
    const worker = new Worker(url);
    const ctx = new OffscreenCanvas(1, 1).getContext("2d");
    try {
        for (const [api, preserve] of [["webgl2", false], ["webgl", true]]) {
            const canvas = document.body.appendChild(document.createElement("canvas"));
            canvas.width = canvas.height = 2;
            const offscreen = canvas.transferControlToOffscreen();
            async function draw(data, transfers = []) {
                const before = await new Promise((resolve, reject) => {
                    worker.onmessage = e => resolve(e.data);
                    worker.onerror = e => reject(Error(e.message));
                    worker.postMessage(data, transfers);
                });
                // The worker reply and the placeholder update use different task queues.
                for (let i = 0; i < 60; i++) {
                    await new Promise(requestAnimationFrame);
                    ctx.clearRect(0, 0, 1, 1);
                    ctx.drawImage(canvas, 0, 0);
                    const pixel = ctx.getImageData(0, 0, 1, 1).data;
                    if (canvas.width === 4 && data.color.every((c, j) => pixel[j] === 255 * c))
                        return before;
                }
                throw Error(api + " missing placeholder frame " + data.color);
            }
            await draw({canvas: offscreen, api, preserve, color: [1, 0, 0, 1]}, [offscreen]);
            const previous = await draw({color: [0, 0, 1, 1]});
            if (String(previous) !== (preserve ? "255,0,0,255" : "0,0,0,0"))
                throw Error(api + " unexpected drawing buffer " + previous);
            canvas.remove();
        }
        return {passed: true};
    } finally {
        worker.terminate();
        URL.revokeObjectURL(url);
    }
})()
