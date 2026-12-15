use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn replacing_an_image_reclaims_its_exclusive_decode_at_the_byte_limit() {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://image-budget.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    let budget = vm._context_host.borrow().image_decode_budget_for_test();
    let occupied = budget
        .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
        .unwrap();
    vm.eval(
        "globalThis.image = new Image(); document.body.append(image);
        globalThis.events = []; image.onload = image.onerror = e => events.push(e.type)",
    )
    .unwrap();
    for (name, color) in [("red", [255, 0, 0, 255]), ("green", [0, 255, 0, 255])] {
        vm.eval(&format!("image.src = '{name}.png'")).unwrap();
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        let pixels = moli_image::RgbaImage::try_new(1, 1, color.to_vec()).unwrap();
        vm.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/png".to_vec())],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(
                moli_image::encode_png(&pixels).unwrap().bytes,
            ),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, name).await;
        assert_eq!(vm.eval("events.join()").unwrap(), "load", "{name}");
        vm.eval("events.length = 0").unwrap();
        assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        let snapshot = vm
            .screenshot_layout_snapshot(moli_layout::LayoutViewport::new(200, 200, 1.0))
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.images[0].image.rgba, color);
    }
    drop(occupied);
    vm.eval("image.removeAttribute('src')").unwrap();
    assert_eq!(budget.counters().2, 0);
}

#[tokio::test]
async fn frame_reuses_only_the_decoded_content_of_a_fresh_image_response() {
    check_frame_image("max-age=600", true).await;
}

#[tokio::test]
async fn frame_fetches_new_pixels_for_a_no_store_image_response() {
    check_frame_image("no-store", false).await;
}

#[tokio::test]
async fn frames_defer_unmatched_variants_to_the_http_cache() {
    check_frame_image("max-age=600\r\nVary: *", false).await;
    check_frame_image("max-age=600\r\nVary: Accept, Referer", false).await;
    check_frame_image("max-age=600\r\nVary: Accept", true).await;
}

async fn check_frame_image(cache_headers: &'static str, shared: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /shared.png "));
            let color = match observed.fetch_add(1, Ordering::SeqCst) {
                0 => [255, 0, 0, 255],
                1 => [0, 0, 255, 255],
                _ => [0, 255, 0, 255],
            };
            let pixels = moli_image::RgbaImage::try_new(1, 1, color.to_vec()).unwrap();
            let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: {cache_headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&bytes).await.unwrap();
        }
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &format!("{origin}/parent.html"),
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe id="first"></iframe><iframe id="second"></iframe>';
        globalThis.loads = [];
        globalThis.timingCounts = [];
        globalThis.start = (doc, id) => {
            const img = doc.createElement('img');
            img.id = id;
            img.onload = () => {
                const entries = doc.defaultView.performance.getEntriesByType('resource');
                timingCounts.push(entries.filter(e => e.name === img.src && e.initiatorType === 'img').length);
                loads.push(id);
            };
            img.onerror = () => loads.push('error');
            img.src = new URL('/shared.png', location.href).href;
            (doc.body || doc.documentElement).appendChild(img);
        };
        start(document, 'parent-image');
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "loads.join()",
        "parent-image",
        "parent load",
    )
    .await;
    for (frame, expected) in [
        ("first", "parent-image,first-image"),
        ("second", "parent-image,first-image,second-image"),
    ] {
        vm.eval(&format!(
            "start(document.getElementById('{frame}').contentDocument, '{frame}-image')"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "loads.join()",
            expected,
            "frame load",
        )
        .await;
    }
    server.abort();
    assert_eq!(
        vm.eval("timingCounts.join()").unwrap(),
        "1,1,1",
        "{cache_headers}"
    );
    let host = vm._context_host.borrow();
    let frame_document = |id| {
        let frame = vm.document_runtime.get_element_by_id(id).unwrap();
        host.child_browsing_context_document_handle(frame).unwrap()
    };
    let pixels = |root, selector| {
        let handle = vm
            .document_runtime
            .query_selector(root, selector)
            .unwrap()
            .unwrap();
        let LayoutImageContent::Raster(pixels) =
            host.ready_image_for_layout(handle).unwrap().content
        else {
            panic!("expected raster content")
        };
        pixels
    };
    let parent_pixels = pixels(None, "#parent-image");
    let first = pixels(Some(frame_document("first")), "#first-image");
    let second = pixels(Some(frame_document("second")), "#second-image");
    // The top document and its about:blank children have distinct network
    // partitions. The two sibling documents share one partition.
    assert_eq!(
        requests.load(Ordering::SeqCst),
        if shared { 2 } else { 3 },
        "{cache_headers}"
    );
    assert_eq!(parent_pixels.rgba, [255, 0, 0, 255]);
    assert_eq!(first.rgba, [0, 0, 255, 255]);
    assert!(!Arc::ptr_eq(&parent_pixels, &first));
    assert_eq!(
        second.rgba,
        if shared {
            [0, 0, 255, 255]
        } else {
            [0, 255, 0, 255]
        }
    );
    assert_eq!(Arc::ptr_eq(&first, &second), shared, "{cache_headers}");
}
