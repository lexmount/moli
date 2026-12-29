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
async fn sideways_ink_snaps_before_css_transforms_without_rounding_layout() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/sideways-snap")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(
            r#"
            document.body.innerHTML = `<div id="label" style="position:absolute; left:10.5px; top:0;
                transform:translateX(0.25px); writing-mode:vertical-rl; text-orientation:sideways;
                font:20px/24px sans-serif">A</div>`;
        "#,
        )?;
        for scale in [1., 2.] {
            let snapshot = vm
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 240, scale))?
                .expect("sideways label should paint");
            let baseline = snapshot
                .fragments
                .iter()
                .find_map(|fragment| {
                    let moli_layout::PaintFragment::GlyphRun(run) = fragment else {
                        return None;
                    };
                    let glyph = run.glyphs.first()?;
                    Some(
                        run.transform
                            .map_point(moli_layout::LayoutPoint::new(glyph.x, glyph.y))
                            .x,
                    )
                })
                .expect("the label should produce ink");
            let device_x = (baseline - 0.25) * scale;
            assert!(
                (device_x - device_x.round()).abs() < 0.001,
                "baseline {baseline} at {scale}x"
            );
            assert_eq!(vm.eval("label.getBoundingClientRect().left")?, "10.75");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("only the raster baseline should move to the device pixel grid");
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
                <section style="width:300px">
                    <div id="autoWidth" style="max-height:52px">ABC DEF GHI</div>
                </section>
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
        for mode in ["vertical-rl", "vertical-lr"] {
            vm.eval(&format!("autoWidth.style.writingMode='{mode}'"))?;
            let widths = vm.eval(r#"(() => {
                const width = () => autoWidth.getBoundingClientRect().width;
                autoWidth.parentElement.style.justifyItems = 'stretch';
                autoWidth.style.justifySelf = 'auto';
                const stretched = width();
                autoWidth.style.justifySelf = 'normal';
                return [stretched, width()].join(',');
            })()"#)?;
            assert_eq!(widths, "300,75", "{mode}");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("vertical inline edges must follow the physical sides");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_atomic_inlines_share_text_columns_and_keep_physical_dimensions() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/vertical-atom")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.innerHTML = `
              <style>
                body { margin: 0; font: 16px/24px monospace }
                section { height: 52px; padding: 2px 4px 6px 8px; border: 1px solid }
                img, i { display: inline-block; width: 36px; height: 28px; background: red }
                i { margin: 2px 3px 4px 5px }
              </style>
              <section id="wrap"><span>AB</span><img alt=""><span>CD</span></section>
              <section id="column" style="height:110px"><span>A</span><i>xy</i><span>Z</span></section>`;
        "#)?;
        for (mode, x) in [("vertical-rl", 33), ("vertical-lr", 9)] {
            vm.eval(&format!("wrap.style.writingMode = column.style.writingMode = '{mode}'"))?;
            let wrapped = vm.eval(r#"(() => {
                const [first, img, last] = wrap.children;
                const r = img.getBoundingClientRect();
                const tail = last.getBoundingClientRect();
                return [wrap.offsetWidth, r.left, r.width, r.height,
                    Math.abs(r.top - first.getBoundingClientRect().bottom) < .02,
                    last.getClientRects().length, tail.top,
                    document.elementFromPoint(r.left+18, r.top+14) === img].join(',');
            })()"#)?;
            assert_eq!(wrapped, format!("74,{x},36,28,true,1,3,true"), "{mode}");
            let inline = vm.eval(r#"(() => {
                const [first, box, last] = column.children;
                const range = document.createRange();
                range.selectNodeContents(box);
                const sameBaseline = () => Math.abs(
                    range.getBoundingClientRect().left - first.getBoundingClientRect().left
                ) < .02;
                const measure = () => {
                    const a = first.getBoundingClientRect(), b = box.getBoundingClientRect();
                    return [column.offsetWidth, b.left, b.width, Math.round(b.top-a.bottom),
                        Math.round(last.getBoundingClientRect().top-b.bottom), sameBaseline()];
                };
                const fixed = measure();
                box.style.cssText = 'width:auto; height:auto';
                const fit = measure();
                const aligned = ['inline-flex', 'inline-grid'].every(display => {
                    box.style.cssText = 'display:' + display;
                    const initial = sameBaseline();
                    box.style.width = '58px';
                    return initial && sameBaseline();
                });
                box.style.cssText = '';
                return fixed.concat(fit, aligned).join(',');
            })()"#)?;
            assert_eq!(inline, "58,14,36,2,4,true,46,14,24,2,4,true,true", "{mode}");
            let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(180, 200, 1.0))?
                .expect("the embedded box should paint");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            let (pixels, _) = image.rgba.as_chunks::<4>();
            let row = &pixels[36 * image.width as usize..][..image.width as usize];
            // The missing-image placeholder can draw a one-pixel rim.
            assert!(row[x+1..x+35].iter().all(|p| *p == [255, 0, 0, 255]), "{mode}");
            assert_eq!(row[x-1], [255; 4], "{mode}");
            assert_eq!(row[x+36], [255; 4], "{mode}");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("atomic boxes must agree across sizing, wrapping, hit testing and paint");
}

#[tokio::test(flavor = "current_thread")]
async fn layout_containment_hides_the_baseline_without_moving_the_inner_text() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/contained-lines")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let failures = vm.eval(r#"(() => {
            document.body.innerHTML = '<div><span>A</span><i>X</i><span>Z</span></div>';
            const line = document.body.firstChild;
            const [a, box, z] = line.children;
            const range = document.createRange();
            range.selectNodeContents(box);
            const failures = [];
            for (const mode of ['vertical-rl', 'vertical-lr', 'horizontal-tb']) {
                line.style.cssText = 'font:16px/24px monospace;inline-size:120px;writing-mode:' + mode;
                const axis = mode === 'horizontal-tb' ? 'top' : 'left';
                const offset = node => node.getBoundingClientRect()[axis] - box.getBoundingClientRect()[axis];
                for (const display of ['inline-block', 'inline-flex', 'inline-grid']) {
                    box.style.cssText = 'font-style:normal;width:56px;height:32px;display:' + display;
                    const inner = offset(range);
                    const aligned = offset(a) === inner && offset(z) === inner;
                    box.style.contain = 'layout';
                    const isolated = offset(range) === inner && offset(a) === offset(z) && offset(a) !== inner;
                    box.style.contain = 'none';
                    if (!aligned || !isolated || offset(z) !== inner) failures.push(mode + '/' + display);
                }
            }
            return failures.join(',');
        })()"#)?;
        assert_eq!(failures, "");
        Ok::<_, anyhow::Error>(())
    }).await.expect("contained text must not set the surrounding line's baseline");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_baselines_follow_placed_items_before_relative_positioning() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/item-baselines")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let failures = vm.eval(
            r#"(() => {
            document.body.innerHTML = `
              <style>
                div { inline-size:190px; font:16px/24px monospace }
                i { font-style:normal; inline-size:50px; block-size:88px }
                i span { flex:none; inline-size:32px; line-height:20px }
                i span + span { line-height:32px }
              </style>
              <div><span>A</span><i><span>X</span><span>Y</span></i><span>Z</span></div>`;
            const line = document.querySelector('div');
            const [a, box, z] = line.children;
            const range = document.createRange();
            const x = node => node.getBoundingClientRect().left;
            const failures = [];
            for (const mode of ['vertical-rl', 'vertical-lr']) {
                line.style.writingMode = mode;
                for (const [style, source] of [
                    ['display:inline-flex;flex-wrap:wrap', 0],
                    ['display:inline-flex;flex-wrap:wrap-reverse', 1],
                    ['display:inline-flex;flex-direction:row-reverse', 1],
                    ['display:inline-grid', 1],
                ]) {
                    box.style.cssText = style;
                    box.firstChild.style.gridRow = '2';
                    box.lastChild.style.gridRow = '1';
                    const item = box.children[source];
                    range.selectNodeContents(item);
                    const aligned = x(a) === x(range) && x(z) === x(range);
                    item.style.position = 'relative';
                    item.style.left = '6px';
                    if (!aligned || x(range) - x(a) !== 6) failures.push(mode + '/' + style);
                    item.style.position = 'static';
                }
            }
            return failures.join(',');
        })()"#,
        )?;
        assert_eq!(failures, "");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("flex lines and occupied grid rows must determine the baseline");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_grid_places_flow_and_absolute_items_in_the_same_area() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-grid")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let data = vm.eval(
            r#"(() => {
            document.body.innerHTML = `
                <div id="grid" style="display:grid; position:relative; width:160px; height:200px;
                                      grid-template:20px 30px/40px 80px; gap:8px 6px">
                  <div style="grid-area:2/2/3/3"></div>
                  <div style="grid-area:2/2/3/3; position:absolute; inset:0"></div>
                </div>`;
            const grid = document.querySelector('#grid');
            const results = [];
            for (const mode of ['vertical-rl', 'vertical-lr']) {
                grid.style.writingMode = mode;
                for (const dir of ['ltr', 'rtl']) {
                    grid.dir = dir;
                    const origin = grid.getBoundingClientRect();
                    results.push(Array.from(grid.children, child => {
                        const r = child.getBoundingClientRect();
                        return [r.left - origin.left, r.top - origin.top, r.width, r.height];
                    }));
                }
            }
            return JSON.stringify(results);
        })()"#,
        )?;
        let areas: [[[f32; 4]; 2]; 4] = serde_json::from_str(&data)?;
        // Row two starts 28px from block-start, column two 46px from inline-start.
        let positions = [(102., 46.), (102., 74.), (28., 46.), (28., 74.)];
        assert_eq!(areas, positions.map(|(x, y)| [[x, y, 30., 80.]; 2]));
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("vertical grid areas must follow both flow directions");
}

#[tokio::test(flavor = "current_thread")]
async fn grid_baselines_follow_the_alignment_axis_and_the_containers_text_orientation() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/grid-baselines")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let data = vm.eval(
            r#"(() => {
            document.body.innerHTML = `
              <style>
                section { position:relative; display:grid; font-size:0 }
                #columns { width:0; grid-template:50px 50px / minmax(auto,75px); justify-items:baseline }
                #columns div::before { content:""; display:inline-block; width:25px; height:25px; vertical-align:top }
                #columns div + div::before { vertical-align:bottom }
                #row { width:120px; height:60px; grid-template:120px / 30px 30px; align-items:baseline }
                #row div { writing-mode:horizontal-tb; height:10px }
              </style>
              <section id="columns"><div style="padding-left:25px"></div><div style="padding-right:25px"></div></section>
              <section id="row"><div style="width:20px"></div><div style="width:60px"></div></section>`;
            const [columns, row] = document.querySelectorAll("section");
            const positions = grid => Array.from(grid.children, item => item.offsetLeft);
            const results = [];
            for (const mode of ["vertical-lr", "vertical-rl"]) {
                for (const child of columns.children) child.style.writingMode = mode;
                results.push([getComputedStyle(columns).gridTemplateColumns, ...positions(columns)]);
                row.style.writingMode = mode;
                for (const orientation of ["mixed", "sideways"]) {
                    row.style.textOrientation = orientation;
                    results.push(positions(row));
                }
            }
            row.style.cssText = "grid-template:30px 30px / 120px; justify-items:baseline";
            results.push(positions(row));
            return JSON.stringify(results);
        })()"#,
        )?;
        // The column baseline offset participates in the 75px track limit.
        // Empty boxes synthesize a central or alphabetic baseline in the row.
        let results: serde_json::Value = serde_json::from_str(&data)?;
        assert_eq!(results, serde_json::json!([
            ["75px", 0, 50], [20, 0], [0, 0],
            ["75px", -25, 25], [80, 60], [60, 60],
            [0, 0]
        ]));
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("grid items must share the baseline appropriate to their track");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_inline_block_aligns_to_its_last_line_in_block_order() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(crate::protocol_types::OptionalResourceFetchMask::FONT);
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/vertical-inline-block")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem.ttf"
        )));
        vm.eval(&format!(r#"
            document.head.innerHTML = `<style>
                @font-face {{ font-family: Fixture; src: url(data:font/ttf;base64,{font}) }}
                #row {{ font:60px/1 Fixture; inline-size:230px }}
                #row > div {{ display:inline-block; padding-left:60px; font-size:120px }}
                #row > span {{ font-size:30px }}
            </style>`;
            document.body.innerHTML = '<div id="row">A<div><div>B</div><div>C</div></div><span>O</span></div>';
        "#))?;
        vm.prime_document_lifecycle_and_publish_stylesheets();
        let data = vm.eval(r#"(() => {
            const row = document.querySelector('#row');
            const [block, small] = row.children;
            return JSON.stringify(['vertical-rl', 'vertical-lr'].map(mode => {
                row.style.writingMode = mode;
                return ['mixed', 'sideways', 'mixed'].map(orientation => {
                    row.style.textOrientation = orientation;
                    const origin = row.getBoundingClientRect().left;
                    const left = el => el.getBoundingClientRect().left - origin;
                    return [block.getBoundingClientRect().width,
                            left(block.firstChild), left(block.lastChild), left(small)];
                });
            }));
        })()"#)?;
        let rows: [[[f32; 4]; 3]; 2] = serde_json::from_str(&data)?;
        // The last line's midpoint is 60px from its left edge. Its alphabetic
        // baseline is 24px from that edge, versus 6px for the smaller text.
        for (samples, (first, last)) in rows.into_iter().zip([(180., 60.), (60., 180.)]) {
            let expected = [45., 18., 45.].map(|offset| [300., first, last, last + offset]);
            assert_eq!(samples, expected);
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("vertical blocks must share the line's dominant baseline");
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
