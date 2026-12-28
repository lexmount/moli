use super::*;

#[tokio::test(flavor = "current_thread")]
async fn vertical_mixed_latin_uses_the_shaped_advance_and_rotates_the_ink() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/vertical")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
        vm.eval(r#"
            document.body.innerHTML = `
              <style>
                body { margin: 0; font: 20px/28px sans-serif }
                div { display: inline-block; vertical-align: top; border: 1px solid black }
                #label { writing-mode: vertical-rl; color: red }
              </style>
              <div id="label">Hello vertical world</div><div id="reference">Hello vertical world</div>`;
        "#)?;
        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(500, 400, 1.0))?
            .expect("the labels should paint");
        assert_eq!(vm.eval(r#"(() => {
            const v = label.getBoundingClientRect(), h = reference.getBoundingClientRect();
            return [getComputedStyle(label).writingMode, getComputedStyle(label).textOrientation,
                    v.width, Math.abs(v.height - h.width) < 0.02, v.height > 4*v.width].join(',');
        })()"#)?, "vertical-rl,mixed,30,true,true");

        let image = moli_paint::raster_snapshot(&snapshot)?;
        let (pixels, _) = image.rgba.as_chunks::<4>();
        let mut rows = Vec::new();
        for (y, row) in pixels.chunks_exact(image.width as usize).enumerate() {
            for (x, pixel) in row.iter().enumerate() {
                if pixel[0] > pixel[1] {
                    assert!((1..29).contains(&x), "ink escaped the column at {x}, {y}");
                    rows.push(y);
                }
            }
        }
        assert!(rows.first().is_some_and(|&y| y < 12));
        assert!(rows.last().is_some_and(|&y| y > 120));
        Ok::<_, anyhow::Error>(())
    }).await.expect("mixed Latin should read down the column");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_text_ranges_and_carets_follow_the_column_direction() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/columns")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.innerHTML = '<div id="label" style="display:inline-block; font:16px/25px monospace; height:52px; padding:4px 6px"><span>ABC DEF GHI</span></div>';
        "#)?;
        for mode in ["vertical-rl", "vertical-lr"] {
            vm.eval(&format!("label.style.writingMode='{mode}'"))?;
            let result = vm.eval(r#"(() => {
                const text = label.firstChild.firstChild, range = document.createRange();
                range.selectNodeContents(text);
                const columns = [...range.getClientRects()];
                const box = label.getBoundingClientRect();
                const step = getComputedStyle(label).writingMode === 'vertical-rl' ? -25 : 25;
                range.setEnd(text, 1);
                const r = range.getBoundingClientRect();
                const caret = f => document.caretPositionFromPoint(r.x + r.width/2, r.y + r.height*f);
                const start = caret(.15), end = caret(.85);
                range.collapse(false);
                const collapsed = range.getBoundingClientRect();
                return JSON.stringify([box.width, box.height, columns.length,
                    columns.every((c, i) => Math.abs(c.x - columns[0].x - i*step) < .02),
                    Math.abs(r.y - box.y - 4) < .02,
                    start?.offsetNode === text, start?.offset, end?.offset,
                    collapsed.width > 0 && collapsed.height === 0,
                    Math.abs(collapsed.y - r.bottom) < .02]);
            })()"#)?;
            assert_eq!(result, "[87,60,3,true,true,true,0,1,true,true]", "{mode}");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("vertical text geometry must agree across layout reads");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_mixed_orientation_keeps_upright_glyphs_between_sideways_runs() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/mixed")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.innerHTML = '<div style="writing-mode:vertical-lr;font:20px/28px sans-serif">A中Б「D<span style="text-orientation:upright">F</span><span style="text-orientation:sideways">文</span></div>';
        "#)?;
        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 240, 1.0))?
            .expect("mixed text should paint");
        let transforms = snapshot.fragments.iter().filter_map(|fragment| match fragment {
            moli_layout::PaintFragment::GlyphRun(run) => Some(&run.transform.coefficients[..4]),
            _ => None,
        }).collect::<Vec<_>>();
        let clockwise = &[0., 1., -1., 0.][..];
        let upright = &[1., 0., 0., 1.][..];
        // The opening bracket has Vertical_Orientation=Tr and uses the same
        // vertical shaping axis as 中, even between two sideways letters.
        assert_eq!(transforms, [clockwise, upright, clockwise, upright, clockwise, upright, clockwise]);
        Ok::<_, anyhow::Error>(())
    }).await.expect("direction follows Unicode and explicit overrides");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_block_auto_width_and_inline_edges_follow_the_columns() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/orthogonal")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let geometry = vm.eval(r#"(() => {
            document.body.innerHTML = `
                <style>
                    body { margin: 0; font: 16px/25px monospace }
                    div { writing-mode: vertical-rl }
                    span { padding: 3px 5px 7px 6px; border: 1px solid }
                </style>
                <div id="autoWidth" style="max-height:52px">ABC DEF GHI</div>
                <div id="fixedWidth" style="width:120px;max-height:52px">ABC DEF GHI</div>
                <div id="column"><span id="innerTextBox">AB</span></div>`;
            const auto = autoWidth.getBoundingClientRect();
            const range = document.createRange();
            range.selectNodeContents(innerTextBox);
            const span = innerTextBox.getBoundingClientRect(), text = range.getBoundingClientRect();
            return [auto.width, auto.height, fixedWidth.getBoundingClientRect().width,
                column.getBoundingClientRect().width, text.top - span.top, span.bottom - text.bottom,
                text.left - span.left, span.right - text.right].map(Math.round).join(',');
        })()"#)?;
        assert_eq!(geometry, "75,52,120,25,4,8,7,6");
        Ok::<_, anyhow::Error>(())
    }).await.expect("vertical inline edges must follow the physical sides");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_mixed_text_reshapes_only_the_upright_runs() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-runs")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-vertical.ttf"
        )));
        vm.eval(&format!(
            r#"
            document.head.innerHTML = `<style>
              @font-face {{ font-family: Fixture; src: url(data:font/ttf;base64,{font}) }}
              #label {{ display:inline-block; font:32px/32px Fixture; white-space:nowrap }}
            </style>`;
            document.body.innerHTML = '<div id="label">i、W</div>';
        "#
        ))?;
        vm.prime_document_lifecycle_and_publish_stylesheets();
        // Only the punctuation uses the vertical alternate with 1250 units of
        // advance. The Latin letters keep their 220 and 940 unit advances.
        let data = vm.eval(
            r#"JSON.stringify(['vertical-rl', 'vertical-lr'].map(mode => {
            label.style.writingMode = mode;
            function measure(orientation, features = 'normal') {
                label.style.textOrientation = orientation;
                label.style.fontFeatureSettings = features;
                return label.getBoundingClientRect().height;
            }
            return [measure('mixed'), measure('upright'), measure('sideways'),
                    measure('mixed', '"vert" 0'), measure('mixed')];
        }))"#,
        )?;
        let columns: [[f32; 5]; 2] = serde_json::from_str(&data)?;
        for column in columns {
            for (actual, expected) in column.into_iter().zip([77.12, 104.0, 69.12, 69.12, 77.12]) {
                assert!((actual - expected).abs() < 0.02, "{column:?}");
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("mixed text must use the current orientation and vertical feature");
}
