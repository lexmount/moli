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
