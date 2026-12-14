use super::*;

#[tokio::test]
async fn worker_offscreen_canvas_transfers_a_bitmap_and_clears_the_canvas() {
    ensure_v8();
    let source = r#"
        const canvas = new OffscreenCanvas(4, 3);
        const ctx = canvas.getContext('2d');
        ctx.fillRect(0, 0, 4, 3);
        const before = ctx.getImageData(1, 1, 1, 1).data[3];
        const bitmap = canvas.transferToImageBitmap();
        postMessage([before, ctx.getImageData(1, 1, 1, 1).data[3], bitmap instanceof ImageBitmap,
            bitmap.width, bitmap.height]);
        close();"#
        .to_string();
    let mut worker = spawn_worker(source, "test://canvas_transfer_to_image_bitmap".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    assert_eq!(expect_post_json(message), "[255,0,true,4,3]");
}

#[tokio::test]
async fn worker_create_image_bitmap_crops_and_resizes_existing_bitmaps() {
    ensure_v8();
    let source = r#"
        (async () => {
            const canvas = new OffscreenCanvas(4, 3);
            canvas.getContext('2d');
            const bitmap = canvas.transferToImageBitmap();
            const cropped = await createImageBitmap(bitmap, 1, 1, 2, 1);
            const resized = await createImageBitmap(bitmap, {resizeWidth: 2, resizeHeight: 1});
            const combined = await createImageBitmap(bitmap, 1, 1, 2, 1, {resizeWidth: 4});
            bitmap.close();
            const closed = await createImageBitmap(bitmap).then(() => 'resolved', error => error.name);
            postMessage([cropped.width, cropped.height, resized.width, resized.height,
                combined.width, combined.height, closed]);
            close();
        })();
        "#
        .to_string();
    let mut worker = spawn_worker(source, "test://worker_image_bitmap_transforms".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    assert_eq!(
        expect_post_json(message),
        r#"[2,1,2,1,4,2,"InvalidStateError"]"#
    );
}

#[tokio::test]
async fn worker_create_image_bitmap_resizes_transparent_pixels_with_premultiplied_alpha() {
    ensure_v8();
    let source = r#"
        (async () => {
            const canvas = new OffscreenCanvas(2, 1);
            const ctx = canvas.getContext('2d');
            const bytes = new Uint8ClampedArray([255, 0, 0, 255, 0, 0, 255, 0]);
            ctx.putImageData(new ImageData(bytes, 2, 1), 0, 0);
            const source = canvas.transferToImageBitmap();
            const cleared = Array.from(ctx.getImageData(0, 0, 1, 1).data);
            ctx.fillStyle = '#00ff00';
            ctx.fillRect(0, 0, 2, 1);

            const readBitmap = bitmap => {
                const {width, height} = bitmap;
                const target = new OffscreenCanvas(width, height).getContext('2d');
                target.drawImage(bitmap, 0, 0);
                return Array.from(target.getImageData(0, 0, width, height).data);
            };
            const resized = await createImageBitmap(source, {resizeWidth: 1, resizeHeight: 1});
            const straight = await createImageBitmap(source, {
                resizeWidth: 1, resizeHeight: 1, premultiplyAlpha: 'none'
            });
            const padded = await createImageBitmap(source, 0, -1, 2, 2, {
                resizeWidth: 1, resizeHeight: 2
            });
            const errorName = promise => promise.then(() => 'resolved', error => error.name);
            const closed = await createImageBitmap(source);
            closed.close();
            postMessage([
                cleared, readBitmap(resized), readBitmap(straight), readBitmap(padded),
                await errorName(createImageBitmap(source, {premultiplyAlpha: 'invalid'})),
                await errorName(createImageBitmap(source, {colorSpaceConversion: 'invalid'})),
                await errorName(createImageBitmap(closed, 0, 0, 0, 1))
            ]);
            close();
        })();
        "#
    .to_string();
    let mut worker = spawn_worker(source, "test://worker_image_bitmap_alpha".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    assert_eq!(
        expect_post_json(message),
        r#"[[0,0,0,0],[255,0,0,128],[128,0,0,128],[0,0,0,0,255,0,0,128],"TypeError","TypeError","RangeError"]"#
    );
}
