use super::*;

#[test]
fn responsive_images_use_the_frame_viewport_at_source_selection() {
    for (hidden, expected) in [
        (false, "data:,wide|data:,only|350|350"),
        (true, "data:,fallback||0|0"),
    ] {
        let mut vm =
            new_parsed_test_vm("https://image-source-sizes.test/", "<!doctype html><body>");
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(&format!(
            r#"
            const frame = document.createElement('iframe');
            frame.width = 200;
            frame.hidden = {hidden};
            document.body.append(frame);
            const doc = frame.contentDocument;
            const picture = doc.createElement('picture');
            picture.innerHTML = '<source media="(min-width:300px)" srcset="data:,wide"><img src="data:,fallback">';
            const only = doc.createElement('picture');
            only.innerHTML = '<source media="(min-width:300px)" srcset="data:,only"><img>';
            const image = doc.createElement('img');
            image.srcset = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7 1w";
            doc.body.append(image);
            frame.width = 350;
            queueMicrotask(() => globalThis.selected = [
                picture.lastChild.currentSrc, only.lastChild.currentSrc,
                image.naturalWidth, image.naturalHeight
            ].join('|'));
            "#,
        )).unwrap();
        assert_eq!(vm.eval("selected").unwrap(), expected, "hidden={hidden}");
    }
}

#[tokio::test]
async fn responsive_image_sizes_preserve_decoding_and_canonical_zero_requests() {
    const BASE: &str = "https://image-source-sizes.test/";
    for (sizes, expected, natural_width) in [
        ("-0e-0px", "small.gif", Some(0)),
        ("calc(1px)", "small.gif", Some(1)),
        ("min(1px, calc(100vw + 20px)), 100vw", "small.gif", Some(1)),
        ("not (width: 0px) 1px, 100vw", "small.gif", Some(1)),
        ("1/**/px, 1px", "small.gif", Some(1)),
        ("all 1px, 100vw", "large.gif", None),
        ("10%, 100vw", "large.gif", None),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(BASE, &loader);
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(&format!(
            r#"
            var image = document.createElement('img');
            var loads = 0, errors = 0, decodes = [];
            image.onload = () => loads++; image.onerror = () => errors++;
            image.sizes = {};
            image.srcset = 'small.gif 1w, large.gif 2w';
            document.body.append(image);
            image.decode().then(() => decodes.push('fulfilled'), error => decodes.push(error.name));
        "#,
            serde_json::to_string(sizes).unwrap()
        ))
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1, "{sizes}");
        let expected = format!("{BASE}{expected}");
        assert_eq!(requests[0].url.as_str(), expected, "{sizes}");
        if sizes == "-0e-0px" {
            vm.eval("image.sizes = '0px'; image.sizes = 'calc(-0px)'")
                .unwrap();
            assert!(vm.take_pending_subresource_fetch_infos().is_empty());
            assert_eq!(vm.eval("decodes.length").unwrap(), "0");
        }
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "responsive image sizes").await;
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("[loads, errors, image.complete, decodes.join(':')].join('|')")
                .unwrap(),
            "1|0|true|fulfilled",
            "{sizes}"
        );
        assert_eq!(vm.eval("image.currentSrc").unwrap(), expected, "{sizes}");
        if let Some(width) = natural_width {
            assert_eq!(
                vm.eval("image.naturalWidth").unwrap(),
                width.to_string(),
                "{sizes}"
            );
        }
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    }
}

#[test]
fn responsive_image_auto_sizes_use_cascaded_width_without_layout() {
    use crate::native_bridge::element::image_selected_source;

    let mut vm = new_parsed_test_vm(
        "https://image-source-sizes.test/",
        r#"<!doctype html>
        <style>
          .card { --thumb: 16px; width: 80px }
          .card > div { width: 50% }
          .small { inline-size: calc(var(--thumb) - 4px) }
          .large { width: 240px !important }
          .vertical { writing-mode: vertical-rl; block-size: 16px }
          .ratio { height: 12px; aspect-ratio: 2 / 1 }
        </style>
        <div class="card"><div>
          <img id="hint" class="small" width="240">
          <img id="priority" class="large" width="10" style="width:12px">
          <img id="minimum" class="small" style="min-width: 200px">
          <img id="maximum" class="large" style="max-width: 40px">
          <img id="logical" class="vertical">
          <img id="ratio" class="ratio">
          <picture><source><img id="percent" width="100%"></picture>
        </div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        for (const img of document.images) {
            img.loading = 'lazy';
            img.sizes = 'auto';
            const source = img.previousElementSibling?.localName === 'source'
                ? img.previousElementSibling : img;
            source.srcset = 'small.png 50w, large.png 300w';
            // Layout can query source availability before the selection microtask.
            img.getBoundingClientRect();
        }
        "#,
    )
    .unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    for (id, expected) in [
        ("hint", "small.png"),
        ("priority", "large.png"),
        ("minimum", "large.png"),
        ("maximum", "small.png"),
        ("logical", "small.png"),
        ("ratio", "small.png"),
        ("percent", "small.png"),
    ] {
        let handle = vm.element_handle_by_id_for_test(id).unwrap();
        assert_eq!(
            image_selected_source(&vm._context_host.borrow(), handle).as_deref(),
            Some(expected),
            "{id}",
        );
    }
    vm.eval("document.querySelector('.card').style.width = '400px'")
        .unwrap();
    let image = vm.element_handle_by_id_for_test("percent").unwrap();
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), image).as_deref(),
        Some("large.png"),
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
}
