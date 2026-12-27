use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn srcset_reuses_an_available_higher_density_without_fetching_the_dpr_match() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://responsive-images.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        document.head.innerHTML = '<base href="/pictures/">';
        const original = new Image();
        original.src = '/pictures/large.png';
    "#,
    )
    .unwrap();
    let initial = vm.take_pending_subresource_fetch_infos();
    assert_eq!(initial.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        initial[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/png".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(solid_png(8, 42, false)),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "prime the image list").await;

    vm.eval(
        r#"
        const photo = new Image();
        photo.sizes = '100px';
        photo.srcset = 'other.png 300w, small.png 100w, large.png 200w';
    "#,
    )
    .unwrap();
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    run_next_image_event_task(&mut vm, &loader, "reuse the 2x candidate").await;
    assert_eq!(
        vm.eval("[photo.currentSrc === original.currentSrc, photo.naturalWidth, original.naturalWidth].join()").unwrap(),
        "true,4,8"
    );

    vm.eval(
        r#"
        const duplicate = new Image();
        duplicate.srcset = 'small.png 1x, other.png 2x, large.png 2x';
    "#,
    )
    .unwrap();
    let requests = vm.take_pending_subresource_fetch_infos();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/pictures/small.png");
}

#[tokio::test]
async fn a_burst_of_128_data_images_loads_without_broken_images() {
    use base64::Engine;
    use moli_page_types::LayoutPolicy;

    // Distinct pixels prevent decode sharing. Set every src in one script turn
    // so the page cannot consume completions halfway through the burst.
    let urls: Vec<_> = (0..128)
        .map(|i| {
            let pixel = moli_image::RgbaImage::try_new(1, 1, vec![i, 0, 0, 255]).unwrap();
            let png = moli_image::encode_png(&pixel).unwrap();
            let encoded = base64::engine::general_purpose::STANDARD.encode(png.bytes);
            format!("data:image/png;base64,{encoded}")
        })
        .collect();
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-burst.test/",
            &loader,
        );
        vm.set_layout_policy(policy);
        vm.eval(&format!(
            r#"
            globalThis.loaded = 0;
            globalThis.failed = 0;
            for (const url of {urls:?}) {{
                const img = document.createElement('img');
                img.onload = () => ++loaded;
                img.onerror = () => ++failed;
                document.body.appendChild(img);
                img.src = url;
            }}
            "#
        ))
        .unwrap();
        for _ in &urls {
            run_next_image_event_task(&mut vm, &loader, "burst image event").await;
        }
        assert_eq!(
            vm.eval("[loaded, failed, [...document.images].filter(i => i.complete && i.naturalWidth === 1).length].join()")
                .unwrap(),
            "128,0,128",
            "{policy:?}"
        );
    }
}

#[tokio::test]
async fn replacing_an_image_reclaims_its_exclusive_decode_at_the_byte_limit() {
    use moli_page_types::LayoutPolicy;
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        for embedded in [false, true] {
            check_replacement_at_limit(policy, embedded, false).await;
        }
    }
}

#[tokio::test]
async fn foreign_object_capture_can_restore_the_old_source_after_eviction() {
    use moli_page_types::LayoutPolicy;
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        check_replacement_at_limit(policy, true, true).await;
    }
}

async fn check_replacement_at_limit(
    policy: moli_page_types::LayoutPolicy,
    embedded: bool,
    keep_capture: bool,
) {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://image-budget.test/", &loader);
    vm.set_layout_policy(policy);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    let budget = vm._context_host.borrow().image_decode_budget_for_test();
    let occupied = budget
        .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
        .unwrap();
    if embedded {
        vm.eval(FOREIGN_OBJECT_IMAGE).unwrap();
    } else {
        vm.eval("globalThis.image = new Image(); document.body.append(image)")
            .unwrap();
    }
    vm.eval(
        "image.style.cssText = 'display:block;width:16px;height:16px';
         globalThis.events = []; image.onload = image.onerror = e => events.push(e.type)",
    )
    .unwrap();
    let viewport = {
        let host = vm._context_host.borrow();
        host.layout_viewport_for_document(host.document_handle())
    };
    let mut capture = None;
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
        assert_eq!(
            vm.eval("events.join()").unwrap(),
            "load",
            "{policy:?}, embedded={embedded}, {name}"
        );
        vm.eval("events.length = 0").unwrap();
        let snapshot = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
        if name == "red" {
            assert_eq!(budget.raster_stats().0, 0);
        }
        let painted = moli_paint::raster_snapshot(&snapshot).unwrap();
        assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        assert!(
            painted.rgba.as_chunks::<4>().0.contains(&color),
            "{policy:?}, embedded={embedded}, {name}"
        );
        if let Some(old) = capture.take() {
            let painted = moli_paint::raster_snapshot(&old).unwrap();
            assert!(painted.rgba.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
            assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
            let current = moli_paint::raster_snapshot(&snapshot).unwrap();
            assert!(current.rgba.as_chunks::<4>().0.contains(&color));
            assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        } else if keep_capture {
            capture = Some(snapshot);
        }
    }
    drop(occupied);
    vm.eval("image.removeAttribute('src')").unwrap();
    if embedded {
        vm.publish_layout_for_test().unwrap();
    }
    assert_eq!(budget.counters().2, 0);
}

#[tokio::test]
async fn superseding_an_image_with_a_queued_completion_cannot_reclaim_its_successors_display() {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-budget.test/",
            &loader,
        );
        vm.set_layout_policy(policy);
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
        let viewport = {
            let host = vm._context_host.borrow();
            host.layout_viewport_for_document(host.document_handle())
        };
        for (name, color) in [("a", [255, 0, 0, 255]), ("b", [0, 255, 0, 255])] {
            vm.eval(&format!("image.src = '{name}.png'")).unwrap();
            let pending = vm.take_pending_subresource_fetch_infos();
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
            if name == "a" {
                run_next_image_event_task(&mut vm, &loader, "first load").await;
                vm.publish_layout_for_test().unwrap();
            }
        }
        // B is ready but the page has not committed its source yet.
        wait_for_image_event_task(&mut vm, "B awaiting commit").await;
        vm.eval("image.src = 'c.gif'").unwrap();
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        run_next_image_event_task(&mut vm, &loader, "stale B completion").await;
        assert_eq!(
            vm.eval("[events.join(),image.complete,image.naturalWidth].join('|')")
                .unwrap(),
            "load|false|0"
        );
        assert_eq!(
            vm.screenshot_layout_snapshot(viewport)
                .unwrap()
                .unwrap()
                .images[0]
                .pixels()
                .unwrap()
                .unwrap()
                .rgba,
            [255, 0, 0, 255]
        );
        assert_eq!(vm.eval("image.width").unwrap(), "1");
        assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        drop(occupied);
        vm.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "C load").await;
        assert_eq!(vm.eval("events.join()").unwrap(), "load,load");
        assert_eq!(budget.counters().2, 0);
        vm.eval("image.decode()").unwrap();
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(budget.counters().2, 4);
    }
}

#[tokio::test]
async fn svg_replacement_queues_the_measured_tree_while_waiting_for_the_old_display() {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://image-budget.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    let budget = vm._context_host.borrow().image_decode_budget_for_test();
    vm.eval(
        "globalThis.image = new Image(); document.body.append(image);
             globalThis.events = []; image.onload = image.onerror = e => events.push(e.type);
             image.src='old.png'",
    )
    .unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    let pixels = moli_image::RgbaImage::try_new(64, 64, vec![255; 64 * 64 * 4]).unwrap();
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/png".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(
            moli_image::encode_png(&pixels).unwrap().bytes,
        ),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "old raster").await;
    vm.publish_layout_for_test().unwrap();
    vm.eval("image.decode()").unwrap();
    finish_image_decodes(&mut vm, &loader).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="17" height="8"><g/><g/><g/><g/><g/><g/><g/><g/><g/><g/><g/><g/><rect width="17" height="8"/></svg>"#;
    let before = budget.counters().2;
    let measured = moli_svg_dom::SvgImageDocument::parse(
        svg,
        url::Url::parse("https://image-budget.test/new.svg").unwrap(),
    )
    .unwrap()
    .retained_byte_estimate(svg.len());
    assert!(before > 0 && measured > svg.len());
    let occupied = budget
        .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - before - (measured - 1))
        .unwrap();
    vm.eval("image.src='new.svg'").unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/svg+xml".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(svg.to_vec()),
    )
    .unwrap();
    // The parsed tree replaces the input in the queue until the page can
    // verify the replacement. No blocking worker or new parse is needed.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while budget.counters().1 != measured {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queued SVG tree should have a measured byte charge");
    run_next_image_event_task(&mut vm, &loader, "measured SVG reservation").await;
    assert_eq!(
        vm.eval("[events.join(),image.width,image.complete].join('|')")
            .unwrap(),
        "load|64|false"
    );
    run_next_image_event_task(&mut vm, &loader, "SVG load").await;
    drop(occupied);
    assert_eq!(
        vm.eval("[events.join(),image.naturalWidth].join('|')")
            .unwrap(),
        "load,load|17"
    );
    let (jobs, encoded, retained) = budget.counters();
    assert_eq!((jobs, encoded), (0, 0));
    assert_eq!(retained, measured);
}

#[tokio::test]
async fn simultaneous_replacements_can_reclaim_their_shared_display_decode() {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for (width, second) in [(2, "blue.png"), (1, "green.png")] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-budget.test/",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        let budget = vm._context_host.borrow().image_decode_budget_for_test();
        let occupied = budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - width * 4)
            .unwrap();
        vm.eval(
            "globalThis.a = new Image(); globalThis.b = new Image();
            document.body.append(a,b); a.src = 'red.png'",
        )
        .unwrap();
        let first = vm.take_pending_subresource_fetch_infos();
        let png = |width: usize, color: [u8; 4]| {
            let pixels =
                moli_image::RgbaImage::try_new(width as u32, 1, color.repeat(width)).unwrap();
            crate::runtime::RendererSyntheticResponseBody::from_bytes(
                moli_image::encode_png(&pixels).unwrap().bytes,
            )
        };
        let headers = || vec![("Content-Type".into(), b"image/png".to_vec())];
        vm.fulfill_pending_subresource_fetch(
            first[0].internal_id,
            200,
            headers(),
            png(width, [255, 0, 0, 255]),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "first image").await;
        vm.eval("b.src = a.src").unwrap();
        run_next_image_event_task(&mut vm, &loader, "shared image").await;
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        assert_eq!(
            vm.eval("a.naturalWidth + b.naturalWidth").unwrap(),
            (width * 2).to_string()
        );
        assert_eq!(budget.raster_stats().0, 0);
        vm.eval("a.decode(); b.decode()").unwrap();
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(budget.raster_stats().0, 1);
        assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        // A transient capture at a different viewport cannot establish a
        // displayed image. Publish the actual screen layout before swapping.
        vm.publish_layout_for_test().unwrap();
        vm.eval(&format!(
            "globalThis.events = [];
            a.onload = b.onload = a.onerror = b.onerror = e => events.push(e.type);
            a.src = 'green.png'; b.src = '{second}'"
        ))
        .unwrap();
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 2);
        assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        assert_eq!(
            vm.eval("a.width + b.width").unwrap(),
            (width * 2).to_string()
        );
        for request in pending {
            let color = if request.url.path().ends_with("blue.png") {
                [0, 0, 255, 255]
            } else {
                [0, 255, 0, 255]
            };
            vm.fulfill_pending_subresource_fetch(
                request.internal_id,
                200,
                headers(),
                png(1, color),
            )
            .unwrap();
        }
        for _ in 0..2 {
            run_next_image_event_task(&mut vm, &loader, "replacement").await;
            if vm.eval("events.length").unwrap() == "2" {
                break;
            }
        }
        assert_eq!(vm.eval("events.join()").unwrap(), "load,load", "{second}");
        vm.eval("a.decode(); b.decode()").unwrap();
        finish_image_decodes(&mut vm, &loader).await;
        drop(occupied);
        assert_eq!(budget.counters().2, width * 4);
    }
}

#[tokio::test]
async fn overlapping_no_store_fetches_for_one_url_keep_their_own_response_pixels() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader("https://image.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    vm.eval(
        "globalThis.samples = [];
        for (let i=0; i<2; ++i) {
            const img = new Image();
            img.onload = () => {
                const ctx = document.createElement('canvas').getContext('2d');
                ctx.drawImage(img, 0, 0);
                samples.push(Array.from(ctx.getImageData(0,0,1,1).data).join(','));
            };
            document.body.append(img);
            img.src = '/same.png';
        }",
    )
    .unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 2);
    // Finish the first decode before delivering the second response.
    for (request, color) in pending
        .into_iter()
        .zip([[255, 0, 0, 255], [0, 255, 0, 255]])
    {
        let pixels = moli_image::RgbaImage::try_new(1, 1, color.to_vec()).unwrap();
        vm.fulfill_pending_subresource_fetch(
            request.internal_id,
            200,
            vec![
                ("Content-Type".into(), b"image/png".to_vec()),
                ("Cache-Control".into(), b"no-store".to_vec()),
            ],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(
                moli_image::encode_png(&pixels).unwrap().bytes,
            ),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "independent response").await;
    }
    assert_eq!(
        vm.eval("samples.join('|')").unwrap(),
        "255,0,0,255|0,255,0,255"
    );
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
        pixels.pixels().unwrap().unwrap()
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

fn solid_png(size: u32, red: u8, corrupt: bool) -> Vec<u8> {
    let image = moli_image::RgbaImage::try_new(
        size,
        size,
        [red, 30, 40, 255].repeat((size * size) as usize),
    )
    .unwrap();
    let mut bytes = moli_image::encode_png(&image).unwrap().bytes;
    if corrupt {
        let start = bytes.windows(4).position(|part| part == b"IDAT").unwrap();
        bytes[start + 4] ^= 0xff;
        assert!(moli_image::probe_raster_image(&bytes).is_ok());
    }
    bytes
}

fn solid_image_url(size: u32, red: u8, corrupt: bool) -> String {
    use base64::Engine;
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(solid_png(size, red, corrupt))
    )
}

#[tokio::test]
async fn draw_image_never_bypasses_the_pixel_budget_for_inline_images() {
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
    use moli_page_types::LayoutPolicy;
    for (policy, fetch) in [
        (LayoutPolicy::Mock, true),
        (LayoutPolicy::Lazy, false),
        (LayoutPolicy::Lazy, true),
        (LayoutPolicy::Realtime, true),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(fetch);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader("https://draw-image.test/", &loader);
        vm.set_layout_policy(policy);
        let budget = vm._context_host.borrow().image_decode_budget_for_test();
        let url = solid_image_url(16, 23, false);
        vm.eval(&format!("globalThis.image = new Image(); image.src='{url}'; globalThis.ctx = document.createElement('canvas').getContext('2d')")).unwrap();
        run_next_image_event_task(&mut vm, &loader, "data image ready").await;
        let occupied = budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES)
            .unwrap();
        let draw = "(() => { try { ctx.drawImage(image, 0, 0); return ctx.getImageData(0,0,1,1).data.join(); } catch(e) { return e.name; } })()";
        assert_eq!(vm.eval(draw).unwrap(), "InvalidStateError", "{policy:?}");
        assert_eq!(budget.raster_stats().0, 0);
        drop(occupied);
        assert_eq!(vm.eval(draw).unwrap(), "23,30,40,255");
        assert_eq!(vm.eval(draw).unwrap(), "23,30,40,255");
        assert_eq!(budget.raster_stats().0, 1);
    }
}

#[tokio::test]
async fn metadata_and_geometry_do_not_decode_hidden_images_or_offscreen_fragments() {
    use moli_page_types::LayoutPolicy;
    let urls = (0..66)
        .map(|red| solid_image_url(16, red, false))
        .collect::<Vec<_>>();
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-demand.test/",
            &loader,
        );
        vm.set_layout_policy(policy);
        let budget = vm._context_host.borrow().image_decode_budget_for_test();
        vm.eval(&format!(
            r#"
            globalThis.loaded = 0;
            globalThis.failed = 0;
            for (const [i,url] of {urls:?}.entries()) {{
                const img = new Image();
                if (i<64) img.style.display = 'none';
                if (i===64) img.style.cssText = 'position:absolute;top:2000px';
                img.onload = () => ++loaded;
                img.onerror = () => ++failed;
                document.body.appendChild(img);
                img.src = url;
            }}
        "#
        ))
        .unwrap();
        for _ in &urls {
            run_next_image_event_task(&mut vm, &loader, "metadata").await;
        }
        assert_eq!(vm.eval("[loaded,failed,document.images[65].getBoundingClientRect().width,document.images[0].naturalWidth].join()").unwrap(),"66,0,16,16");
        let snapshot = vm
            .screenshot_layout_snapshot(moli_layout::LayoutViewport::new(240, 160, 1.))
            .unwrap()
            .unwrap();
        assert_eq!(budget.raster_stats(), (0, 0, 0));
        drop(vm);
        for _ in 0..2 {
            let paint = moli_paint::raster_snapshot(&snapshot).unwrap();
            assert!(paint.rgba.as_chunks::<4>().0.contains(&[65, 30, 40, 255]));
            assert_eq!(budget.raster_stats(), (1, 1024, 1024));
        }
    }
}

#[tokio::test]
async fn pixel_stream_failure_rejects_decode_without_refiring_load_or_error() {
    use moli_page_types::LayoutPolicy::{Lazy, Mock, Realtime};
    for policy in [Mock, Lazy, Realtime] {
        for fetch in [false, true] {
            let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
            loader.set_image_fetch_enabled(fetch);
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://late-error.test/",
                &loader,
            );
            vm.set_layout_policy(policy);
            let url = solid_image_url(16, 23, true);
            vm.eval(&format!(
                r#"
                globalThis.image = new Image();
                globalThis.events = [];
                image.onload = image.onerror = e => events.push(e.type);
                image.src = '{url}';
            "#
            ))
            .unwrap();
            run_next_image_event_task(&mut vm, &loader, "valid metadata").await;
            vm.eval("image.decode().then(() => events.push('decoded'), e => events.push(e.name))")
                .unwrap();
            finish_image_decodes(&mut vm, &loader).await;
            assert_eq!(
                vm.eval("[...events,image.complete,image.naturalWidth].join()")
                    .unwrap(),
                "load,EncodingError,true,16",
                "{policy:?}, fetch={fetch}"
            );
        }
    }
}

#[tokio::test]
async fn explicit_decode_validates_the_accepted_http_body_without_enabling_paint() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader("https://image.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    for (id, broken, expected) in [("valid", false, "ok"), ("broken", true, "EncodingError")] {
        vm.eval(&format!(
            r#"
            globalThis.image = document.body.appendChild(new Image());
            image.id = '{id}';
            image.src = '/{id}.png';
        "#
        ))
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1);
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![
                ("Content-Type".into(), b"image/png".to_vec()),
                ("Cache-Control".into(), b"no-store".to_vec()),
            ],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(solid_png(1, 23, broken)),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "intercepted image").await;
        vm.eval("globalThis.result = 'pending'; image.decode().then(() => result = 'ok', e => result = e.name)").unwrap();
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(vm.eval("result").unwrap(), expected);
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        let handle = vm.document_runtime.get_element_by_id(id).unwrap();
        assert!(
            vm._context_host
                .borrow()
                .ready_image_for_layout(handle)
                .is_none()
        );
    }
}

#[tokio::test]
async fn mock_load_requires_recoverable_raster_input_when_residency_is_exhausted() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader("https://image.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm._context_host
        .borrow_mut()
        .set_image_source_limit_for_test(0);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    // The small PNG is below the manager's parking threshold. The larger
    // one can load from disk even with no resident bytes available.
    for (size, event, decode) in [(1, "error", "EncodingError"), (512, "load", "ok")] {
        vm.eval(&format!(
            r#"
            globalThis.image = document.body.appendChild(new Image());
            image.id = 'img{size}';
            globalThis.events = [];
            image.onload = image.onerror = e => events.push(e.type);
            image.src = '/{size}.png';
        "#
        ))
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1);
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/png".to_vec())],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(solid_png(size, 23, false)),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "raster admission").await;
        assert_eq!(vm.eval("events.join()").unwrap(), event);
        vm.eval("image.decode().then(() => events.push('ok'), e => events.push(e.name))")
            .unwrap();
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("events.join()").unwrap(),
            format!("{event},{decode}")
        );
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        let handle = vm
            .document_runtime
            .get_element_by_id(&format!("img{size}"))
            .unwrap();
        assert!(
            vm._context_host
                .borrow()
                .ready_image_for_layout(handle)
                .is_none()
        );
    }
}

#[tokio::test]
async fn cold_image_decode_fulfills_and_rechecks_the_request_before_publishing() {
    use PageDomManipulationTestFamily::ImageDecode;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for (size, replace) in [(1, false), (1, true), (256, false), (256, true)] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://decode-worker.test/",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
        let url = solid_image_url(size, 13, false);
        vm.eval(&format!(
            "globalThis.image = new Image(); image.src = '{url}'"
        ))
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "decode source").await;
        vm.eval("globalThis.result = 'pending'; image.decode().then(()=> result = 'done', e=>result=e.name)").unwrap();
        assert_eq!(vm.eval("result").unwrap(), "pending");
        wait_for_image_task(&mut vm, ImageDecode, "cold image decode").await;
        if replace {
            vm.eval("image.removeAttribute('src')").unwrap();
        }
        assert!(
            vm.run_one_dom_manipulation_task_executor_turn(ImageDecode, &loader)
                .await
                .unwrap()
        );
        assert_eq!(
            vm.eval("result").unwrap(),
            if replace { "EncodingError" } else { "done" }
        );
    }
}

#[tokio::test]
async fn thumbnail_wall_only_decodes_the_requested_level_and_canvas_can_upgrade_one_image() {
    use base64::Engine;

    // One bit per source pixel keeps the fixture small. The contrasting top
    // left texel is deliberately too small to survive the thumbnail filter.
    let mut bits = vec![0_u8; 1024 * 1024 / 8];
    bits[0] = 0x80;
    let urls = (0..80_u8)
        .map(|red| {
            let mut bytes = vec![];
            let mut encoder = png::Encoder::new(&mut bytes, 1024, 1024);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::One);
            encoder.set_palette(vec![red, 30, 40, 255, 255, 255]);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&bits)
                .unwrap();
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        })
        .collect::<Vec<_>>();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://thumbnail.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let budget = vm._context_host.borrow().image_decode_budget_for_test();
    vm.eval(&format!(r#"
        globalThis.loaded = 0;
        globalThis.failed = 0;
        for (const [i,url] of {urls:?}.entries()) {{
            const img = new Image(32,32);
            img.style.cssText = "position:absolute;left:"+(i%10)*32+"px;top:"+Math.floor(i/10)*32+"px;width:32px;height:32px";
            img.onload = () => ++loaded;
            img.onerror = () => ++failed;
            document.body.appendChild(img);
            img.src = url;
        }}
    "#)).unwrap();
    for _ in &urls {
        run_next_image_event_task(&mut vm, &loader, "thumbnail source").await;
    }
    assert_eq!(vm.eval("[loaded,failed,Array.from(document.images).every(i => i.complete && i.naturalWidth===1024 && i.naturalHeight===1024)].join()").unwrap(),"80,0,true");

    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::LayoutViewport::new(320, 256, 2.))
        .unwrap()
        .unwrap();
    assert_eq!(budget.raster_stats(), (0, 0, 0));
    const WALL: usize = 80 * 64 * 64 * 4;
    const ORIGINAL: usize = 1024 * 1024 * 4;
    for _ in 0..2 {
        let paint = moli_paint::raster_snapshot(&snapshot).unwrap();
        assert_eq!((paint.width, paint.height), (640, 512));
        let rgba = paint.rgba.as_chunks::<4>().0;
        for i in 0..80 {
            let (x, y) = (i % 10 * 64 + 32, i / 10 * 64 + 32);
            assert_eq!(rgba[y * 640 + x], [i as u8, 30, 40, 255]);
        }
        assert_eq!(budget.counters().2, WALL);
        // One row of accumulators is live alongside the thumbnail wall.
        assert_eq!(budget.raster_stats(), (80, WALL as u64, WALL + 64 * 16));
    }

    assert_eq!(
        vm.eval(
            r#"(() => {
        const ctx = document.createElement('canvas').getContext('2d');
        ctx.drawImage(document.images[0],0,0,1,1,0,0,1,1);
        return ctx.getImageData(0,0,1,1).data.join();
    })()"#
        )
        .unwrap(),
        "255,255,255,255"
    );
    assert_eq!(budget.raster_stats().0, 81);
    assert_eq!(budget.counters().2, WALL + ORIGINAL);
}
