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
async fn worker_transfers_rendered_image_bitmap_to_another_realm() {
    ensure_v8();
    let source = r#"
        const canvas = new OffscreenCanvas(256, 128);
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = 'rgb(17, 34, 51)';
        ctx.fillRect(1, 0, 1, 1);
        const bitmap = canvas.transferToImageBitmap();
        postMessage({bitmap, alias: bitmap}, [bitmap]);
        postMessage([bitmap.width, bitmap.height]);
        close();"#;
    let mut worker = spawn_worker(source.into(), "test://render_frame".into());
    let message = timeout(TIMEOUT, worker.recv()).await.unwrap().unwrap();
    let WorkerToParentMessage::Post(payload) = message else {
        panic!("expected a rendered frame, got {message:?}");
    };
    assert!(payload.base.wire_bytes.len() < 1024, "RGBA was inlined");
    assert_eq!(recv_post_json(&mut worker).await, "[0,0]");
    worker.terminate_and_join();
    let frame = inspect_payload_with_worker_interfaces(
        &payload,
        r#"(() => {
            const {bitmap, alias} = __wire;
            const ctx = new OffscreenCanvas(2, 1).getContext('2d');
            ctx.drawImage(bitmap, 0, 0);
            return [bitmap instanceof ImageBitmap, bitmap === alias, bitmap.width, bitmap.height,
                    ...ctx.getImageData(1, 0, 1, 1).data].join(',');
        })()"#,
    );
    assert_eq!(frame, "true,true,256,128,17,34,51,255");
}

#[tokio::test]
async fn worker_transfers_only_listed_image_bitmaps_when_snapshots_share_pixels() {
    ensure_v8();
    let source = r#"
        const canvas = new OffscreenCanvas(64, 64);
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = 'red';
        ctx.fillRect(0, 0, 1, 1);
        const red = canvas.transferToImageBitmap();
        ctx.fillStyle = 'blue';
        ctx.fillRect(0, 0, 1, 1);
        const blue = canvas.transferToImageBitmap();
        createImageBitmap(red).then(copy => {
            const bytes = new Uint8Array([42]);
            postMessage({red, copy, blue, bytes}, [blue, bytes.buffer, red]);
            postMessage([red.width, copy.width, blue.width, bytes.byteLength]);
            close();
        });"#;
    let mut worker = spawn_worker(source.into(), "test://bitmap_snapshots".into());
    let message = timeout(TIMEOUT, worker.recv()).await.unwrap().unwrap();
    let WorkerToParentMessage::Post(payload) = message else {
        panic!("expected bitmap snapshots, got {message:?}");
    };
    // Only the ordinary clone has inline pixels, even though it shares red's backing.
    let size = 64 * 64 * 4;
    assert!((size..size + 1024).contains(&payload.base.wire_bytes.len()));
    assert_eq!(recv_post_json(&mut worker).await, "[0,64,0,0]");
    let result = inspect_payload_with_worker_interfaces(
        &payload,
        r#"(() => {
            const {red, copy, blue, bytes} = __wire;
            const ctx = new OffscreenCanvas(1, 1).getContext('2d');
            function pixel(bitmap) {
                ctx.drawImage(bitmap, 0, 0);
                bitmap.close();
                return ctx.getImageData(0, 0, 1, 1).data.join(',');
            }
            return [pixel(red), pixel(copy), pixel(blue), bytes[0]].join(';');
        })()"#,
    );
    assert_eq!(result, "255,0,0,255;255,0,0,255;0,0,255,255;42");
}
