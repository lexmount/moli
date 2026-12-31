function createImageUrl() {
    const bytes = atob('R0lGODlhAQABAIAAAP8AAAAAACwAAAAAAQABAAACAkQBADs=');
    return URL.createObjectURL(
        new Blob([Uint8Array.from(bytes, byte => byte.charCodeAt(0))], { type: 'image/gif' }));
}

function readImage(url, report, cors = false) {
    const image = new Image();
    if (cors) image.crossOrigin = 'anonymous';
    image.onerror = () => report('image load failed');
    image.onload = () => checkCanvas(image).then(report, error => report(String(error)));
    image.src = url;
}

async function checkCanvas(image) {
    function draw(source, pattern = false) {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 1;
        const ctx = canvas.getContext('2d');
        if (pattern) {
            ctx.fillStyle = ctx.createPattern(source, 'repeat');
            ctx.fillRect(0, 0, 1, 1);
        } else {
            ctx.drawImage(source, 0, 0);
        }
        try {
            return ctx.getImageData(0, 0, 1, 1).data.join();
        } catch (error) {
            if (error.name !== 'SecurityError') throw error;
            for (const read of [() => canvas.toDataURL(), () => canvas.toBlob(() => {})]) {
                try { read(); return 'unexpected export'; }
                catch (e) { if (e.name !== 'SecurityError') throw e; }
            }
            return error.name;
        }
    }

    const strip = new OffscreenCanvas(1, 1);
    const ctx = strip.getContext('2d');
    ctx.drawImage(image, 0, 0);
    const bitmap = await createImageBitmap(image);
    const copy = await createImageBitmap(bitmap);
    bitmap.close();
    const results = {
        direct: draw(image),
        pattern: draw(image, true),
        offscreen: draw(strip),
        bitmap: draw(copy),
        bitmapPattern: draw(copy, true),
        snapshot: draw(await createImageBitmap(strip)),
        transfer: draw(strip.transferToImageBitmap()),
    };
    if (results.direct === 'SecurityError') {
        for (const transfer of [[], [copy]]) {
            try { structuredClone(copy, { transfer }); return 'unexpected bitmap export'; }
            catch (error) { if (error.name !== 'DataCloneError') throw error; }
        }
    } else {
        results.clone = draw(structuredClone(copy));
    }
    results.afterClone = draw(copy);
    if (results.direct !== 'SecurityError' && ctx.getImageData(0, 0, 1, 1).data[3] !== 0) return 'uncleared canvas';
    return Object.values(results).every(value => value === results.direct)
        ? results.direct : JSON.stringify(results);
}
