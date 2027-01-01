use super::*;

async fn ready_css_image_snapshot(
    pixels: moli_image::RgbaImage,
    css: &'static str,
    markup: &'static str,
) -> anyhow::Result<(moli_layout::PaintSnapshot, serde_json::Value)> {
    run_page_vm_async_test(async move {
        let encoded = moli_image::encode_png(&pixels)?;
        let image_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(encoded.bytes),
        );
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::IMAGE,
        );
        let (mut page, _, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/raster-background-repeat.html")?,
        );
        page.vm_mut()
            .set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
        let executor = page.local_executor.clone();
        executor
            .run(async move {
                let css = css.replace("__IMAGE_URL__", &image_url);
                page.vm_mut().eval(&format!(
                    "document.head.innerHTML='<style id=fixture></style>';document.getElementById('fixture').textContent={};document.body.innerHTML={};'installed'",
                    serde_json::to_string(&css)?,
                    serde_json::to_string(markup)?,
                ))?;
                page.vm_mut().sync_live_document_style_sources();
                let viewport = moli_layout::PaintViewport::new(96, 80, 1.0);
                // Establish readiness independently of the projection assertion.
                // This is an ordinary Lazy screen paint, with no Print job.
                page.vm_mut()
                    .screenshot_layout_snapshot(viewport)?
                    .expect("image fixture has a layout root");
                wait_for_css_image(&mut page, &loader, &mut wake, &image_url).await;
                let snapshot = page
                    .vm_mut()
                    .screenshot_layout_snapshot(viewport)?
                    .expect("ready image fixture has a layout root");
                let geometry = page.vm_mut().eval(
                    "JSON.stringify((()=>{const r=document.getElementById('asset').getBoundingClientRect();return [r.x,r.y,r.width,r.height]})())",
                )?;
                Ok((snapshot, serde_json::from_str(&geometry)?))
            })
            .await
    })
    .await
}

fn image_pixel(image: &moli_paint::RasterImage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * image.width + x) * 4) as usize;
    image.rgba[offset..offset + 4].try_into().unwrap()
}

fn assert_one_repeat_image(snapshot: &moli_layout::PaintSnapshot) {
    assert_eq!(
        snapshot
            .fragments
            .iter()
            .filter(
                |fragment| matches!(fragment, moli_layout::PaintFragment::Tiles(tiles)
                if matches!(tiles.source, moli_layout::PaintTileSource::Image(..)))
            )
            .count(),
        1,
        "continuous raster repetition must have bounded paint work",
    );
    assert!(snapshot.diagnostics.iter().all(|diagnostic| {
        diagnostic.code != "background-repeat-budget-exceeded"
            && diagnostic.code != "background-image-resource-unavailable"
    }));
}

#[tokio::test]
async fn raster_url_background_repeats_beyond_the_explicit_tile_budget() {
    let (snapshot, geometry) = ready_css_image_snapshot(
        moli_image::RgbaImage::try_new(1, 1, vec![17, 85, 221, 255]).unwrap(),
        r#"
html,body{margin:0;padding:0;background:white;scrollbar-width:none}
#asset{position:absolute;left:8px;top:8px;width:40px;height:20px;
background:magenta url("__IMAGE_URL__")}
"#,
        "<div id=asset></div>",
    )
    .await
    .expect("ready 1x1 background fixture");
    assert_eq!(geometry, serde_json::json!([8, 8, 40, 20]));
    let image = moli_paint::raster_snapshot(&snapshot).expect("background raster");
    for y in 8..28 {
        for x in 8..48 {
            assert_eq!(image_pixel(&image, x, y), [17, 85, 221, 255], "({x},{y})");
        }
    }
    assert_eq!(image_pixel(&image, 7, 12), [255; 4]);
    assert_eq!(image_pixel(&image, 48, 12), [255; 4]);
    assert_eq!(image_pixel(&image, 12, 28), [255; 4]);
    assert_one_repeat_image(&snapshot);
}

#[tokio::test]
async fn raster_url_background_repeat_preserves_pattern_position_transform_clip_and_alpha() {
    let (snapshot, geometry) = ready_css_image_snapshot(
        moli_image::RgbaImage::try_new(
            2,
            2,
            vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 128, 0, 0, 0, 0],
        )
        .unwrap(),
        r#"
html,body{margin:0;padding:0;background:white;scrollbar-width:none}
#clip{position:absolute;left:8px;top:8px;width:64px;height:40px;overflow:hidden}
#asset{position:absolute;left:0;top:0;width:96px;height:64px;
transform:translate(3px,5px);background-image:url("__IMAGE_URL__");
background-position:1px 1px;image-rendering:pixelated}
"#,
        "<div id=clip><div id=asset></div></div>",
    )
    .await
    .expect("ready 2x2 background fixture");
    assert_eq!(geometry, serde_json::json!([11, 13, 96, 64]));
    let image = moli_paint::raster_snapshot(&snapshot).expect("periodic background raster");
    // Tile origin is (12,14): element offset + property transform + position.
    // Sampling both near and far pixels rules out stretching one tile to fit.
    for (x, y) in [(12, 14), (26, 22), (68, 44)] {
        assert_eq!(image_pixel(&image, x, y), [255, 0, 0, 255]);
        assert_eq!(image_pixel(&image, x + 1, y), [0, 255, 0, 255]);
        let alpha = image_pixel(&image, x, y + 1);
        assert!((126..=129).contains(&alpha[0]), "{alpha:?}");
        assert!((126..=129).contains(&alpha[1]), "{alpha:?}");
        assert_eq!(&alpha[2..], &[255, 255]);
        assert_eq!(image_pixel(&image, x + 1, y + 1), [255; 4]);
    }
    for (x, y) in [(10, 20), (20, 12), (72, 20), (20, 48)] {
        assert_eq!(image_pixel(&image, x, y), [255; 4], "clip at ({x},{y})");
    }
    assert_one_repeat_image(&snapshot);
}

#[tokio::test]
async fn raster_url_background_spaces_tiles_along_one_axis() {
    let (snapshot, _) = ready_css_image_snapshot(
        moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 255, 255]).unwrap(),
        r#"
html,body{margin:0;background:white;scrollbar-width:none}
#asset{position:absolute;left:8px;top:8px;width:14px;height:12px;
background: url('__IMAGE_URL__') 0 2px / 4px 2px space no-repeat}
"#,
        "<div id=asset></div>",
    )
    .await
    .expect("spaced background fixture");
    let result = moli_paint::raster_snapshot(&snapshot).unwrap();
    for x in 8..22 {
        let expected = if [12, 17].contains(&x) {
            [255; 4]
        } else {
            [0, 0, 255, 255]
        };
        assert_eq!(
            image_pixel(&result, x, 10),
            expected,
            "background tile at {x}"
        );
    }
    assert_eq!(image_pixel(&result, 9, 9), [255; 4]);
    assert_eq!(image_pixel(&result, 9, 12), [255; 4]);
    assert_one_repeat_image(&snapshot);
}

#[tokio::test]
async fn dense_border_image_repeats_keep_the_original_raster_and_one_grid_per_slice() {
    use moli_layout::{PaintFragment, PaintTileSource};

    let scanline = [[255, 0, 0, 255], [0, 0, 255, 255], [255, 0, 0, 255]];
    let pixels = moli_image::RgbaImage::try_new(
        3,
        129,
        scanline
            .into_iter()
            .flatten()
            .cycle()
            .take(3 * 129 * 4)
            .collect(),
    )
    .unwrap();
    let (snapshot, _) = ready_css_image_snapshot(
        pixels,
        r#"
html,body{margin:0;background:white;scrollbar-width:none}
#asset{position:absolute;left:8px;top:8px;width:80px;height:20px;
border:1px solid lime; border-image:url('__IMAGE_URL__') 64 1 / 1px repeat}
"#,
        "<div id=asset></div>",
    )
    .await
    .expect("dense border image fixture");
    assert_eq!(
        snapshot.images.len(),
        1,
        "all slices reference the original resource"
    );
    assert_eq!(snapshot.images[0].dimensions(), (3, 129));
    let grids: Vec<_> = snapshot
        .fragments
        .iter()
        .filter_map(|fragment| match fragment {
            PaintFragment::Tiles(tiles) if matches!(tiles.source, PaintTileSource::Image(..)) => {
                Some(tiles.grid)
            }
            _ => None,
        })
        .collect();
    assert_eq!(grids.len(), 8);
    assert!(grids.iter().any(|grid| grid.x.count > 4096));
    let result = moli_paint::raster_snapshot(&snapshot).unwrap();
    for x in 9..89 {
        assert_eq!(image_pixel(&result, x, 8), [0, 0, 255, 255]);
    }
    assert_eq!(image_pixel(&result, 8, 8), [255, 0, 0, 255]);
    assert_eq!(image_pixel(&result, 40, 9), [255; 4]);
}

#[tokio::test]
async fn css_decode_stays_pending_until_the_renderer_accepts_the_exact_document() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(crate::protocol_types::OptionalResourceFetchMask::IMAGE);
        let image_url = format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2"/></svg>"#,
            )
        );
        for replace in [false, true] {
            let (mut page, _, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader, Url::parse("https://example.com/paint.html")?,
            );
            page.vm_mut().set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
            page.vm_mut().eval(&format!(
                "document.body.style.backgroundImage = 'url({image_url})'; 'ok'"
            ))?;
            page.vm_mut().screenshot_layout_snapshot(
                moli_layout::PaintViewport::new(32, 32, 1.0),
            )?.expect("fixture has a layout root");

            let claimed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    if let Some(task) = page.claim_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::ResourceCompletion,
                    ) {
                        break task;
                    }
                    assert!(wake.recv().await.is_some());
                }
            }).await?;
            // At this point the actual decoder has finished, but even a new
            // paint must still see the pending version.
            assert_eq!(page.vm().css_image_resource_observability_for_test().1, 1);
            assert!(!page.vm().css_image_resource_is_ready_for_test(&image_url));
            if replace {
                page.vm_mut().eval("document.open(); document.write('<body>new</body>'); document.close(); 'ok'")?;
            }
            page.run_claimed_selected_page_task_for_test(claimed, &loader).await?;
            assert_eq!(page.vm().css_image_resource_is_ready_for_test(&image_url), !replace);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await.expect("CSS decoding is admitted only by the owning renderer task");
}
