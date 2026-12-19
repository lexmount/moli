use super::*;
use moli_page_types::LayoutPolicy;

fn broken_image_icon(
    snapshot: &moli_layout::PaintSnapshot,
) -> Option<&moli_layout::PaintImageResource> {
    snapshot.fragments.iter().find_map(|fragment| {
        let moli_layout::PaintFragment::Image(image) = fragment else {
            return None;
        };
        snapshot.image(image.image).filter(|resource| {
            image.destination.width == 16.0
                && image.destination.height == 16.0
                && resource.dimensions() == (32, 32)
        })
    })
}

fn fallback_snapshot(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
) -> moli_layout::PaintSnapshot {
    page.sync_live_document_style_sources();
    page.screenshot_layout_snapshot(moli_layout::LayoutViewport::new(200, 1600, 1.0))
        .expect("image fallback layout")
        .expect("real layout")
}

async fn assert_image_fallback_fixture(setup: &str, check: &str, cases: u32) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    page.eval(&format!(
        "globalThis.fallbackSettled = false; ({setup}).then(() => {{ fallbackSettled = true; }})"
    ))
    .expect("fallback fixture");
    while page.eval("fallbackSettled").expect("fixture completion") != "true" {
        run_next_image_event_task(&mut page, &loader, "fallback image terminal").await;
    }
    let _ = fallback_snapshot(&mut page);
    let result = page
        .eval(&format!("JSON.stringify({check})"))
        .expect("fallback geometry");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).expect("fallback geometry JSON"),
        serde_json::json!({"cases":cases,"failures":[]}),
        "shared Chromium fixture must measure real fallback content"
    );
}

#[tokio::test]
async fn broken_image_fallback_lays_out_icon_alt_text_and_css_constraints() {
    assert_image_fallback_fixture(
        include_str!("../../../../../tests/fixtures/image-fallback-setup.js"),
        include_str!("../../../../../tests/fixtures/image-fallback-check.js"),
        44,
    )
    .await;
}

#[tokio::test]
async fn broken_image_without_alt_reports_the_broken_icon_box() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
        for alt in [None, Some(""), Some("missing")] {
            let (url, _, server) =
                spawn_image_response_server("404 Not Found", "text/html", b"missing").await;
            let mut page = new_storage_page_task_executor_test_vm_with_loader(&url, &loader);
            page.set_layout_policy(policy);
            page.eval("globalThis.image = new Image()").unwrap();
            if let Some(text) = alt {
                page.eval(&format!("image.alt = {text:?}")).unwrap();
            }
            page.eval(
                r#"
                document.body.append(image);
                image.onerror = () => {
                    globalThis.size = [image.width, image.height];
                    globalThis.state = [image.naturalWidth, image.naturalHeight, image.complete];
                    image.decode().catch(error => state.push(error.name));
                };
                image.src = "missing.png";
                "#,
            )
            .unwrap();
            wait_for_and_apply_image_completions(&mut page).await;
            run_next_image_event_task(&mut page, &loader, "broken image error").await;
            server.await.unwrap();

            assert_eq!(
                page.eval("state.join('|')").unwrap(),
                "0|0|true|EncodingError"
            );
            let size: [u32; 2] =
                serde_json::from_str(&page.eval("JSON.stringify(size)").unwrap()).unwrap();
            match alt {
                None => assert_eq!(size, [16, 16], "{policy:?}"),
                Some("") => assert_eq!(size, [0, 0], "{policy:?}"),
                Some(_) if policy.uses_real_layout() => assert!(size[0] > 16 && size[1] > 0),
                Some(_) => assert_eq!(size, [0, 0], "{policy:?}"),
            }

            page.eval("image.removeAttribute('src'); image.removeAttribute('alt')")
                .unwrap();
            if policy.uses_real_layout() {
                let _ = fallback_snapshot(&mut page);
            }
            assert_eq!(
                page.eval("[image.width, image.height].join('|')").unwrap(),
                "0|0",
                "{policy:?} {alt:?}"
            );
        }
    }
}

#[tokio::test]
async fn mock_broken_image_icon_tracks_connection_and_request_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(LayoutPolicy::Mock);
    page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    page.eval(
        r#"
        globalThis.image = new Image();
        globalThis.dimensions = () => [
            image.width, image.height, image.naturalWidth, image.naturalHeight, image.complete
        ].join('|');
        document.body.append(image);
        image.src = 'missing.png';
        "#,
    )
    .unwrap();
    let pending = page.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert_eq!(page.eval("dimensions()").unwrap(), "0|0|0|0|false");
    page.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        404,
        vec![],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(vec![]),
    )
    .unwrap();
    assert_eq!(page.eval("dimensions()").unwrap(), "0|0|0|0|false");
    run_next_image_event_task(&mut page, &loader, "missing image error").await;
    assert_eq!(page.eval("dimensions()").unwrap(), "16|16|0|0|true");
    assert_eq!(
        page.eval("image.remove(); dimensions()").unwrap(),
        "0|0|0|0|true"
    );
    assert_eq!(
        page.eval("document.body.append(image); dimensions()")
            .unwrap(),
        "16|16|0|0|true"
    );
    assert_eq!(
        page.eval("image.width = 52; image.height = 37; dimensions()")
            .unwrap(),
        "52|37|0|0|true"
    );
    page.eval(
        "image.removeAttribute('width'); image.removeAttribute('height'); image.src = 'ok.gif'",
    )
    .unwrap();
    assert_eq!(page.eval("dimensions()").unwrap(), "0|0|0|0|false");
    let retry = page.take_pending_subresource_fetch_infos();
    assert_eq!(retry.len(), 1);
    page.fulfill_pending_subresource_fetch(
        retry[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut page, &loader, "replacement image load").await;
    assert_eq!(page.eval("dimensions()").unwrap(), "1|1|1|1|true");
}

#[tokio::test]
async fn blocked_opaque_image_has_fallback_dimensions_in_error_handler() {
    for policy in [
        LayoutPolicy::Mock,
        LayoutPolicy::Lazy,
        LayoutPolicy::Realtime,
    ] {
        let (url, _, server) =
            spawn_image_response_server("200 OK", "text/html", b"<!doctype html><p>not an image")
                .await;
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "http://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        page.eval(&format!(
            r#"
            const image = new Image();
            image.onerror = () => {{
                globalThis.observedFailure = [
                    image.width, image.height, image.naturalWidth, image.naturalHeight, image.complete
                ].join('|');
            }};
            image.src = {url:?};
            document.body.append(image);
            "#,
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "String(globalThis.observedFailure !== undefined)",
            "true",
            "blocked image should dispatch its error event",
        )
        .await;
        assert_eq!(
            page.eval("globalThis.observedFailure").unwrap(),
            "16|16|0|0|true",
            "{policy:?}"
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn csp_blocked_images_show_icon_and_alt_in_realtime() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(LayoutPolicy::Realtime);
    page.set_response_content_security_policies(&["img-src 'none'".to_owned()]);
    page.eval(
        r#"
        document.body.style.cssText = 'font:16px monospace;line-height:20px';
        globalThis.blockedDimensions = {};
        for (const [id, alt] of [['icon', null], ['label', 'abc']]) {
            const image = new Image();
            if (alt !== null) image.alt = alt;
            image.onerror = () => {
                blockedDimensions[id] = [
                    image.width, image.height, image.naturalWidth, image.naturalHeight
                ];
            };
            image.src = '/blocked.png';
            document.body.append(image);
        }
        "#,
    )
    .unwrap();
    for _ in 0..2 {
        run_next_image_event_task(&mut page, &loader, "CSP-blocked image error").await;
    }

    assert_eq!(
        page.eval("blockedDimensions.icon.join('|')").unwrap(),
        "16|16|0|0"
    );
    assert_eq!(
        page.eval("blockedDimensions.label[0] > 16 && blockedDimensions.label.slice(1).join('|') === '20|0|0'")
            .unwrap(),
        "true"
    );
    let snapshot = fallback_snapshot(&mut page);
    assert!(broken_image_icon(&snapshot).is_some());
    assert!(
        snapshot
            .fragments
            .iter()
            .any(|fragment| { matches!(fragment, moli_layout::PaintFragment::GlyphRun(_)) })
    );
}

#[tokio::test]
async fn image_dimension_ratio_hint_survives_css_sizing_and_ignores_relative_attributes() {
    assert_image_fallback_fixture(
        include_str!("../../../../../tests/fixtures/image-fallback-ratio-setup.js"),
        include_str!("../../../../../tests/fixtures/image-fallback-ratio-check.js"),
        12,
    )
    .await;
}

#[tokio::test]
async fn decoded_image_uses_natural_dimensions_when_author_css_overrides_attributes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-sizing.test/", &loader);
    page.set_layout_policy(LayoutPolicy::Lazy);
    page.eval(
        r#"
        globalThis.image = new Image(80, 40);
        image.onload = () => { globalThis.imageLoaded = true; };
        image.src = 'data:image/svg+xml,' + encodeURIComponent(
            '<svg xmlns="http://www.w3.org/2000/svg" width="30" height="10"><rect width="30" height="10"/></svg>'
        );
        document.body.append(image);
        "#,
    )
    .unwrap();
    run_next_image_event_task(&mut page, &loader, "decoded image load").await;
    assert_eq!(page.eval("globalThis.imageLoaded").unwrap(), "true");

    for (css, expected) in [
        ("", "80|40|30|10"),
        ("width:auto;height:auto", "30|10|30|10"),
        ("width:60px;height:auto", "60|20|30|10"),
    ] {
        page.eval(&format!("image.style.cssText = {css:?}"))
            .unwrap();
        let _ = fallback_snapshot(&mut page);
        assert_eq!(
            page.eval("[image.offsetWidth,image.offsetHeight,image.naturalWidth,image.naturalHeight].join('|')")
                .unwrap(),
            expected,
            "{css}"
        );
    }
}

#[tokio::test]
async fn image_fallback_tracks_resource_state_and_alt_mutations_at_render_checkpoints() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    page.eval(
        r#"
        document.body.style.cssText = 'font:16px monospace;line-height:20px';
        globalThis.image = new Image();
        image.src = 'missing.png';
        document.body.append(image);
    "#,
    )
    .expect("pending image");
    let pending = page.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert!(
        broken_image_icon(&fallback_snapshot(&mut page)).is_none(),
        "pending image is not broken"
    );
    assert_eq!(
        page.eval("[image.width,image.height,image.complete].join('|')")
            .unwrap(),
        "0|0|false"
    );

    page.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        404,
        vec![],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(vec![]),
    )
    .expect("missing image response");
    run_next_image_event_task(&mut page, &loader, "missing image error").await;
    assert_eq!(
        page.eval("image.width").unwrap(),
        "0",
        "resource completion must not replace published geometry synchronously"
    );
    let broken = fallback_snapshot(&mut page);
    let icon = broken_image_icon(&broken).expect("fallback has a bitmap paint resource");
    assert_eq!(page.eval("[image.width,image.height,image.naturalWidth,image.naturalHeight,image.complete].join('|')").unwrap(), "16|16|0|0|true");

    page.eval("image.alt = 'abc'").expect("alt mutation");
    assert_eq!(
        page.eval("image.width").unwrap(),
        "16",
        "alt mutation must retain the last layout until rendering"
    );
    let with_alt = fallback_snapshot(&mut page);
    assert!(icon.same_source(broken_image_icon(&with_alt).unwrap()));
    assert!(
        with_alt
            .fragments
            .iter()
            .any(|fragment| matches!(fragment, moli_layout::PaintFragment::GlyphRun(_))),
        "alt text must be shaped and painted"
    );
    assert_eq!(page.eval("image.width > 16 && image.height === 20 && image.childNodes.length === 0 && image.textContent === ''").unwrap(), "true");
    page.eval("image.alt = ''").expect("empty alt");
    assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_none());
    assert_eq!(
        page.eval("[image.width,image.height].join('|')").unwrap(),
        "0|0"
    );
    page.eval("image.removeAttribute('alt'); image.title = 'abc'")
        .expect("title fallback");
    let _ = fallback_snapshot(&mut page);
    assert_eq!(
        page.eval("image.width > 16 && image.height === 20")
            .unwrap(),
        "true"
    );

    page.eval("image.src = 'ready.png'")
        .expect("replacement source");
    let pending = page.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert!(
        broken_image_icon(&fallback_snapshot(&mut page)).is_none(),
        "a replacement in flight must not keep the old broken icon"
    );
    let pixels =
        moli_image::RgbaImage::try_new(2, 3, [0, 255, 0, 255].repeat(6)).expect("ready pixels");
    let png = moli_image::encode_png(&pixels).expect("ready PNG");
    page.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), "image/png".into())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(png.bytes),
    )
    .expect("ready image response");
    run_next_image_event_task(&mut page, &loader, "replacement image load").await;
    let ready = fallback_snapshot(&mut page);
    assert!(broken_image_icon(&ready).is_none());
    assert_eq!(
        ready.images.len(),
        1,
        "ready pixels replace generated fallback content"
    );
    assert_eq!(page.eval("[image.width,image.height,image.naturalWidth,image.naturalHeight,document.images.length].join('|')").unwrap(), "2|3|2|3|1");
    assert!(
        broken_image_icon(&broken).is_some(),
        "old paint snapshots stay immutable"
    );
}

#[tokio::test]
async fn image_without_a_source_loses_its_outline_while_loading_and_shows_failure_on_error() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        page.eval("globalThis.image = new Image(88, 53); image.dataset.src = 'slow.png'; document.body.append(image)").unwrap();
        let has_border = |paint: &moli_layout::PaintSnapshot| {
            paint.fragments.iter().any(|fragment| matches!(fragment,
                moli_layout::PaintFragment::Border { rect, .. } if rect.width == 88. && rect.height == 53.))
        };
        let empty = fallback_snapshot(&mut page);
        assert!(empty.images.is_empty() && has_border(&empty));
        page.eval("image.removeAttribute('src')").unwrap();
        assert!(fallback_snapshot(&mut page).images.is_empty());
        page.eval("image.src = image.dataset.src").unwrap();
        let pending = page.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        let loading = fallback_snapshot(&mut page);
        assert!(loading.images.is_empty() && !has_border(&loading));
        assert_eq!(page.eval("image.complete").unwrap(), "false");
        page.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            404,
            vec![],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(vec![]),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "missing image error").await;
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        page.eval("image.removeAttribute('src')").unwrap();
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        assert!(page.take_pending_subresource_fetch_infos().is_empty());
        page.eval("image.src = 'retry.png'").unwrap();
        let retry = fallback_snapshot(&mut page);
        assert!(retry.images.is_empty() && !has_border(&retry));
        page.eval("image.removeAttributeNS(null, 'src')").unwrap();
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        page.eval("image.src = ''").unwrap();
        run_next_image_event_task(&mut page, &loader, "empty image source").await;
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
    }
}

#[tokio::test]
async fn image_selection_without_a_candidate_enters_fallback_without_a_fetch() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        for mutation in ["image.srcset = ''", "image.sizes = '100vw'"] {
            page.eval("globalThis.image = new Image(88, 53); image.crossOrigin = 'anonymous'; document.body.replaceChildren(image)").unwrap();
            assert!(fallback_snapshot(&mut page).images.is_empty());
            page.eval(mutation).unwrap();
            assert!(
                broken_image_icon(&fallback_snapshot(&mut page)).is_some(),
                "{policy:?} {mutation}"
            );
            assert!(page.take_pending_subresource_fetch_infos().is_empty());
        }
        page.eval("document.body.innerHTML = '<picture><source srcset=first.gif><img width=88 height=53></picture>'").unwrap();
        let pending = page.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        page.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "picture source").await;
        assert_eq!(fallback_snapshot(&mut page).images[0].dimensions().0, 1);
        page.eval("document.querySelector('source').remove()")
            .unwrap();
        assert!(
            broken_image_icon(&fallback_snapshot(&mut page)).is_some(),
            "{policy:?} removed source"
        );
        assert!(page.take_pending_subresource_fetch_infos().is_empty());
    }
}

#[tokio::test]
async fn unsourced_image_keeps_its_presentation_when_fallback_text_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        for (attr, mutation) in [
            ("alt", "image.alt = ''"),
            ("alt", "image.removeAttribute('alt')"),
            ("title", "image.removeAttribute('title')"),
        ] {
            page.eval(&format!("globalThis.image = new Image(88, 53); image.{attr} = 'caption'; document.body.replaceChildren(image)")).unwrap();
            assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
            page.eval(mutation).unwrap();
            let paint = fallback_snapshot(&mut page);
            assert!(broken_image_icon(&paint).is_some(), "{policy:?} {mutation}");
            assert!(
                !paint
                    .fragments
                    .iter()
                    .any(|fragment| matches!(fragment, moli_layout::PaintFragment::GlyphRun(_)))
            );
        }
        page.eval("globalThis.image = new Image(88, 53); document.body.replaceChildren(image)")
            .unwrap();
        assert!(fallback_snapshot(&mut page).images.is_empty());
        page.eval("image.alt = 'late'").unwrap();
        assert!(fallback_snapshot(&mut page).images.is_empty());
        page.eval("image.removeAttribute('alt'); image.toggleAttribute('src', true)")
            .unwrap();
        run_next_image_event_task(&mut page, &loader, "toggled empty src").await;
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        page.eval("image.toggleAttribute('src', false)").unwrap();
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
    }
}

#[tokio::test]
async fn unsourced_image_can_enter_fallback_on_reinsertion() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        for attr in ["alt", "title"] {
            page.eval("globalThis.image = new Image(88, 53); document.body.replaceChildren(image)")
                .unwrap();
            assert!(fallback_snapshot(&mut page).images.is_empty());
            page.eval(&format!(
                "image.remove(); image.{attr} = 'caption'; document.body.append(image)"
            ))
            .unwrap();
            let paint = fallback_snapshot(&mut page);
            assert!(broken_image_icon(&paint).is_some(), "{policy:?} {attr}");
            assert!(
                paint
                    .fragments
                    .iter()
                    .any(|fragment| matches!(fragment, moli_layout::PaintFragment::GlyphRun(_)))
            );
            page.eval(&format!("image.removeAttribute('{attr}')"))
                .unwrap();
            assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        }
    }
}

#[tokio::test]
async fn srcset_only_failure_does_not_add_intrinsic_icon_dimensions() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [
        LayoutPolicy::Mock,
        LayoutPolicy::Lazy,
        LayoutPolicy::Realtime,
    ] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        page.eval(
            "globalThis.image = new Image(); image.srcset = 'missing.png 1x'; document.body.append(image)",
        ).unwrap();
        let pending = page.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        let dimensions = "[image.width, image.height].join('|')";
        if policy.uses_real_layout() {
            let _ = fallback_snapshot(&mut page);
        }
        assert_eq!(page.eval(dimensions).unwrap(), "0|0");
        page.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            404,
            vec![],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(vec![]),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "srcset image error").await;
        if policy.uses_real_layout() {
            assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_none());
        }
        assert_eq!(page.eval(dimensions).unwrap(), "0|0", "{policy:?}");
        page.eval("image.width = 88; image.height = 53").unwrap();
        if policy.uses_real_layout() {
            assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
        }
        assert_eq!(page.eval(dimensions).unwrap(), "88|53", "{policy:?}");
    }
}

#[tokio::test]
async fn first_layout_during_replacement_does_not_show_an_undisplayed_decode() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        for (setup, was_visible) in [
            ("", false),
            (
                "image.style.display = 'none'; document.body.append(image)",
                false,
            ),
            ("document.body.append(image)", true),
        ] {
            let mut page = new_storage_page_task_executor_test_vm_with_loader(
                "https://image-fallback.test/",
                &loader,
            );
            page.set_layout_policy(policy);
            page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
            let cache = page
                ._context_host
                .borrow_mut()
                .isolate_image_cache_for_test();
            page.eval(&format!(
                "globalThis.image = new Image(); {setup}; image.src = 'first.gif'; image.decode()"
            ))
            .unwrap();
            let first = page.take_pending_subresource_fetch_infos();
            page.fulfill_pending_subresource_fetch(
                first[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut page, &loader, "preloaded image").await;
            assert_eq!(page.eval("image.naturalWidth").unwrap(), "1");
            assert!(cache.resident_source_bytes() > 0);
            assert_eq!(cache.budget.counters().2, 4);
            page.publish_layout_for_test().unwrap();
            assert_eq!(
                page.eval("image.getClientRects().length > 0").unwrap(),
                was_visible.to_string()
            );
            if was_visible {
                page.eval("image.remove()").unwrap();
            }
            page.eval("image.src = 'slow.png'").unwrap();
            assert_eq!(cache.resident_source_bytes(), 0, "{policy:?} {setup}");
            assert_eq!(page.take_pending_subresource_fetch_infos().len(), 1);
            page.eval("image.style.display = 'block'; document.body.append(image)")
                .unwrap();
            assert!(
                fallback_snapshot(&mut page).images.is_empty(),
                "{policy:?} {setup}"
            );
            assert_eq!(
                page.eval("[image.width,image.height,image.naturalWidth,image.complete].join('|')")
                    .unwrap(),
                "0|0|0|false"
            );
        }
    }
}

#[tokio::test]
async fn retained_numeric_layout_reports_only_changed_image_boxes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(LayoutPolicy::Realtime);
    page.eval(r#"
        document.body.innerHTML = '<div id="box"></div><div>' + '<img width=2 height=2>'.repeat(256) + '</div>';
        globalThis.box = document.getElementById('box');
        globalThis.image = document.querySelector('img');
    "#).unwrap();
    page.publish_layout_for_test().unwrap();
    let publications = page.layout_pass_observability_for_test().1;
    for (mutation, delta) in [
        ("box.style.width = '101px'", (0, 0)),
        ("image.style.display = 'none'", (0, 1)),
        ("image.style.display = 'block'", (1, 0)),
        ("box.style.width = '102px'", (0, 0)),
    ] {
        page.eval(mutation).unwrap();
        let host = page._context_host.borrow();
        host.accept_numeric_layout_for_test();
        assert_eq!(host.numeric_image_delta_for_test(), delta, "{mutation}");
    }
    assert_eq!(page.layout_pass_observability_for_test().1, publications);
}

#[tokio::test]
async fn numeric_layout_can_attach_and_detach_an_image_before_geometry_publication() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(LayoutPolicy::Realtime);
    page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    let cache = page
        ._context_host
        .borrow_mut()
        .isolate_image_cache_for_test();
    page.eval("globalThis.image = new Image(); image.src = 'first.gif'")
        .unwrap();
    let first = page.take_pending_subresource_fetch_infos();
    page.fulfill_pending_subresource_fetch(
        first[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut page, &loader, "preloaded").await;
    page.eval("image.decode()").unwrap();
    let publications = page.layout_pass_observability_for_test().1;
    page.eval("document.body.append(image)").unwrap();
    page._context_host.borrow().accept_numeric_layout_for_test();
    // Removal breaks presentation even if construction can reuse the box.
    page.eval("image.remove(); document.body.append(image)")
        .unwrap();
    page._context_host.borrow().accept_numeric_layout_for_test();
    page.eval("image.src = 'second.gif'").unwrap();
    assert!(cache.resident_source_bytes() > 0);
    assert_eq!(cache.budget.counters().2, 4);
    page.eval("image.style.display = 'none'").unwrap();
    page._context_host.borrow().accept_numeric_layout_for_test();
    assert_eq!(page.layout_pass_observability_for_test().1, publications);
    assert_eq!(cache.resident_source_bytes(), 0);
    page.eval("image.style.display = 'block'").unwrap();
    assert!(fallback_snapshot(&mut page).images.is_empty());
    assert_eq!(page.take_pending_subresource_fetch_infos().len(), 1);
}

#[tokio::test]
async fn numeric_layout_preserves_foreign_object_image_until_embedded_layout_updates() {
    for first_layout in ["paint", "geometry"] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(LayoutPolicy::Realtime);
        page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        page.eval(FOREIGN_OBJECT_IMAGE).unwrap();
        page.eval("image.src = 'first.gif'").unwrap();
        let first = page.take_pending_subresource_fetch_infos();
        page.fulfill_pending_subresource_fetch(
            first[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "first image").await;
        if first_layout == "paint" {
            page.publish_layout_for_test().unwrap();
        } else {
            assert_eq!(
                page.eval("image.getBoundingClientRect().width").unwrap(),
                "1"
            );
        }
        let element = page
            ._context_host
            .borrow()
            .dom_host()
            .element_handle_by_id("embedded")
            .unwrap();
        page.eval("image.src = 'pending.gif'; document.body.style.width = '801px'")
            .unwrap();
        let publications = page.layout_pass_observability_for_test().1;
        {
            let host = page._context_host.borrow();
            assert!(host.ready_image_for_layout(element).is_some());
            host.accept_numeric_layout_for_test();
            assert_eq!(host.image_resource_intrinsic_size(element), Some((1., 1.)));
            assert!(host.ready_image_for_layout(element).is_some());
        }
        assert_eq!(page.layout_pass_observability_for_test().1, publications);
        page.publish_layout_for_test().unwrap();
        assert!(
            page._context_host
                .borrow()
                .ready_image_for_layout(element)
                .is_some()
        );
        // A same-size replacement changes only the pixels captured by SVG.
        let pending = page.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        let green = [0, 255, 0, 255];
        let pixel = moli_image::RgbaImage::try_new(1, 1, green.to_vec()).unwrap();
        page.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/png".to_vec())],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(
                moli_image::encode_png(&pixel).unwrap().bytes,
            ),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "same-size replacement").await;
        let viewport = {
            let host = page._context_host.borrow();
            host.layout_viewport_for_document(host.document_handle())
        };
        let snapshot = page.screenshot_layout_snapshot(viewport).unwrap().unwrap();
        let painted = moli_paint::raster_snapshot(&snapshot).unwrap();
        assert!(painted.rgba.as_chunks::<4>().0.contains(&green));

        page.eval("image.src = 'last.gif'").unwrap();
        if first_layout == "paint" {
            page.eval("document.querySelector('svg').style.display = 'none'")
                .unwrap();
            page._context_host.borrow().accept_numeric_layout_for_test();
        } else {
            page.eval("image.style.display = 'none'").unwrap();
            page.publish_layout_for_test().unwrap();
        }
        assert!(
            page._context_host
                .borrow()
                .ready_image_for_layout(element)
                .is_none()
        );
        assert_eq!(page.take_pending_subresource_fetch_infos().len(), 1);
    }
}

#[tokio::test]
async fn losing_the_image_box_drops_only_the_old_display_during_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        for (target, detach, attach, publish_hidden) in [
            ("wrapper", "image.remove()", "wrapper.append(image)", false),
            (
                "wrapper",
                "wrapper.remove()",
                "document.body.append(wrapper)",
                false,
            ),
            (
                "wrapper.attachShadow({mode:'closed'})",
                "document.body.replaceChildren()",
                "document.body.append(wrapper)",
                false,
            ),
            (
                "wrapper",
                "document.body.moveBefore(image, null)",
                "",
                false,
            ),
            ("wrapper", "document.body.append(image)", "", false),
            (
                "wrapper",
                "wrapper.style.display = 'none'",
                "wrapper.style.display = 'block'",
                true,
            ),
        ] {
            let mut page = new_storage_page_task_executor_test_vm_with_loader(
                "https://image-fallback.test/",
                &loader,
            );
            page.set_layout_policy(policy);
            page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
            let cache = page
                ._context_host
                .borrow_mut()
                .isolate_image_cache_for_test();
            page.eval(&format!(
                "globalThis.wrapper = document.createElement('div');
                 globalThis.image = new Image(); document.body.append(document.createElement('div'), wrapper);
                 {target}.append(image); image.src = 'first.gif'"
            ))
            .unwrap();
            let first = page.take_pending_subresource_fetch_infos();
            page.fulfill_pending_subresource_fetch(
                first[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut page, &loader, "first image").await;
            page.eval("image.decode()").unwrap();
            page.publish_layout_for_test().unwrap();
            page.eval(
                "globalThis.events = []; image.onload = image.onerror = e => events.push(e.type);
                 image.src = 'replacement.gif';
                 wrapper.style.display = 'none'; wrapper.style.display = 'block'",
            )
            .unwrap();
            let pending = page.take_pending_subresource_fetch_infos();
            assert_eq!(pending.len(), 1);
            // Toggling display without a layout in between keeps the existing box.
            page.publish_layout_for_test().unwrap();
            assert!(cache.resident_source_bytes() > 0);
            assert_eq!(cache.budget.counters().2, 4);
            page.eval(detach).unwrap();
            // Removing and reinserting can happen without any intervening layout.
            if publish_hidden {
                page.publish_layout_for_test().unwrap();
            }
            assert_eq!(cache.resident_source_bytes(), 0, "{policy:?} {detach}");
            page.eval(attach).unwrap();
            assert!(fallback_snapshot(&mut page).images.is_empty());
            assert_eq!(
                page.eval("[image.width,image.height,image.naturalWidth,image.complete].join('|')")
                    .unwrap(),
                "0|0|0|false"
            );
            assert!(page.take_pending_subresource_fetch_infos().is_empty());
            page.fulfill_pending_subresource_fetch(
                pending[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut page, &loader, "replacement image").await;
            assert_eq!(page.eval("events.join(',')").unwrap(), "load");
            assert_eq!(fallback_snapshot(&mut page).images.len(), 1);
        }
    }
}

#[tokio::test]
async fn pending_image_replacements_keep_the_last_painted_pixels_until_ready_or_failed() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut page = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-fallback.test/",
            &loader,
        );
        page.set_layout_policy(policy);
        page.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        page.eval(
            "globalThis.image = new Image(); document.body.append(image); image.src = 'first.gif'",
        )
        .unwrap();
        let first = page.take_pending_subresource_fetch_infos();
        page.fulfill_pending_subresource_fetch(
            first[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "first image").await;
        let original = fallback_snapshot(&mut page);
        let dimensions =
            "[image.width, image.height, image.naturalWidth, image.complete].join('|')";
        assert_eq!(page.eval(dimensions).unwrap(), "1|1|1|true");
        for src in ["superseded.png", "new.png"] {
            page.eval(&format!("image.src = '{src}'")).unwrap();
            let loading = fallback_snapshot(&mut page);
            assert!(original.images[0].same_source(&loading.images[0]));
            assert_eq!(page.eval(dimensions).unwrap(), "1|1|0|false");
        }
        let requests = page.take_pending_subresource_fetch_infos();
        let pixels = moli_image::RgbaImage::try_new(2, 3, [0, 255, 0, 255].repeat(6)).unwrap();
        let png = moli_image::encode_png(&pixels).unwrap();
        page.fulfill_pending_subresource_fetch(
            requests.last().unwrap().internal_id,
            200,
            vec![("Content-Type".into(), b"image/png".to_vec())],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(png.bytes),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "new image").await;
        let new = fallback_snapshot(&mut page);
        assert_eq!(new.images[0].dimensions().0, 2);
        assert_eq!(page.eval(dimensions).unwrap(), "2|3|2|true");
        page.eval("image.src = 'missing.png'").unwrap();
        let pending = page.take_pending_subresource_fetch_infos();
        assert_eq!(fallback_snapshot(&mut page).images[0].dimensions().0, 2);
        page.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            404,
            vec![],
            crate::runtime::RendererSyntheticResponseBody::from_bytes(vec![]),
        )
        .unwrap();
        run_next_image_event_task(&mut page, &loader, "replacement image error").await;
        assert!(broken_image_icon(&fallback_snapshot(&mut page)).is_some());
    }
}

#[tokio::test]
async fn image_size_hints_follow_cascade_and_mutation_without_overriding_css_auto() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut page =
        new_storage_page_task_executor_test_vm_with_loader("https://image-fallback.test/", &loader);
    page.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    page.eval(r#"
        document.body.innerHTML = '<style>.auto {width:auto;height:auto}</style><img id="image" width="40" height="30">';
        globalThis.image = document.getElementById('image');
    "#).expect("dimension hints");
    let _ = fallback_snapshot(&mut page);
    assert_eq!(
        page.eval("[image.width,image.height].join('|')").unwrap(),
        "40|30"
    );
    page.eval("image.width = 50").expect("width mutation");
    let _ = fallback_snapshot(&mut page);
    assert_eq!(
        page.eval("[image.width,image.height].join('|')").unwrap(),
        "50|30"
    );
    assert_eq!(
        page.eval("getComputedStyle(image).aspectRatio").unwrap(),
        "auto 50 / 30",
        "dimension mutations must update the ratio hint, not only used width"
    );
    page.eval("image.className = 'auto'").expect("CSS auto");
    let _ = fallback_snapshot(&mut page);
    assert_eq!(
        page.eval("[image.width,image.height].join('|')").unwrap(),
        "0|0",
        "author auto must override the dimension attributes"
    );
    page.eval("image.className = ''").expect("restore hints");
    let _ = fallback_snapshot(&mut page);
    assert_eq!(
        page.eval("[image.width,image.height].join('|')").unwrap(),
        "50|30"
    );
}

#[test]
fn image_fallback_keeps_the_document_quirks_dimension_rules() {
    for (doctype, compat_mode, expected) in [
        ("<!doctype html>", "CSS1Compat", "0|0"),
        ("", "BackCompat", "40|40"),
    ] {
        let mut page = new_parsed_test_vm(
            "https://image-fallback.test/",
            &format!(
                "{doctype}<html><body><img id='image' src='' width='40'><img id='empty' width='40'></body></html>"
            ),
        );
        page.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
        assert_eq!(page.eval("document.compatMode").unwrap(), compat_mode);
        page.sync_live_document_style_sources();
        page.screenshot_layout_snapshot(moli_layout::LayoutViewport::new(200, 100, 1.0))
            .expect("quirks image layout")
            .expect("real layout");
        assert_eq!(
            page.eval(
                "const image=document.getElementById('image');[image.width,image.height].join('|')"
            )
            .unwrap(),
            expected
        );
        assert_eq!(
            page.eval(
                "const empty=document.getElementById('empty');[empty.width,empty.height].join('|')"
            )
            .unwrap(),
            "40|0"
        );
    }
}
