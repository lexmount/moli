// Tests grouped by behavior. Shared fixtures live in the parent module.
use super::*;

#[tokio::test(flavor = "current_thread")]
async fn hidden_inline_pseudo_text_sizes_the_icon_without_painting_over_it() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/suggestions")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(
            r#"
            document.body.innerHTML = `
              <style>
                body { margin:0; font:20px/32px monospace; color:red }
                div { display:flex }
                span { background:lime }
                span::before { content:"X" }
                .hidden::before { visibility:hidden }
                .transparent::before { opacity:0 }
                .restore { visibility:hidden }
                .restore::before { visibility:visible }
              </style>
              <div><span class="hidden transparent"></span></div>
              <div><span class="hidden"></span></div>
              <div><span class="transparent"></span></div>
              <div><span class="restore"></span></div>
              <div><span></span></div>`;
        "#,
        )?;
        let snapshot = vm
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 160, 1.0))?
            .expect("suggestion icons should paint");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let (pixels, _) = image.rgba.as_chunks::<4>();
        let rows = pixels
            .chunks_exact(image.width as usize * 32)
            .collect::<Vec<_>>();
        let has_red_ink = |row: &[[u8; 4]]| row.iter().any(|p| p[0] > p[1]);
        assert!(
            has_red_ink(rows[4]),
            "the visible reference must paint text"
        );
        assert!(
            has_red_ink(rows[3]),
            "the pseudo can override inherited visibility"
        );
        for row in &rows[..3] {
            assert!(
                row.contains(&[0, 255, 0, 255]),
                "the pseudo must size its host"
            );
            assert!(!has_red_ink(row), "hidden glyphs must not cover the icon");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline pseudo text should respect visibility and opacity");
}

#[tokio::test(flavor = "current_thread")]
async fn legacy_line_clamp_keeps_flex_playlist_titles_in_their_rows() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/playlist.html")?,
        );
        page
            .vm_mut()
            .set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.ttf"
        )));
        page.vm_mut().eval(&format!(
            r#"document.head.innerHTML = `<style>
              @font-face{{font-family:Fixture;src:url(data:font/ttf;base64,{font})}}
              html,body{{margin:0}}
              body{{font:20px/31px Fixture}}
              .row{{display:flex;align-items:center;height:31px;margin-bottom:4px}}
              .title{{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:1;
                 width:80px;overflow:hidden;word-break:break-all;color:red}}
              #short{{color:green}} #marker{{color:blue}}
              #english{{width:72px;word-break:normal;color:magenta}}
              </style>`;
              document.body.innerHTML = `<div class=row><div id=long class=title>ABCDEFGHIJKLMNO</div></div>
                <div class=row><div id=short class=title>AB</div></div>
                <div id=english class=title>ABCDEF GHIJKL</div><div id=marker>…</div>`;
              'installed'"#
        ))?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(
            page.vm_mut().eval(
                "JSON.stringify([long.offsetTop, long.offsetHeight, long.scrollHeight, short.offsetTop, short.offsetHeight])"
            )?,
            "[0,31,93,35,31]"
        );
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 150, 1.0))?
            .expect("playlist paint");
        let glyph_runs = |color| {
            snapshot.fragments.iter().filter_map(move |fragment| match fragment {
                moli_layout::PaintFragment::GlyphRun(run) if run.color == color => Some(run),
                _ => None,
            })
        };
        let reference = glyph_runs(moli_layout::PaintColor::new(0., 0., 1., 1.))
            .next().expect("reference ellipsis");
        for (color, row, word_length) in [
            (moli_layout::PaintColor::new(1., 0., 0., 1.), 0.0..31.0, None),
            (moli_layout::PaintColor::new(1., 0., 1., 1.), 70.0..101.0, Some(6)),
        ] {
            let runs: Vec<_> = glyph_runs(color).collect();
            let (ellipsis, title) = runs.split_last().expect("title with ellipsis");
            assert!(!title.is_empty(), "the visible text must precede its ellipsis");
            assert!(
                runs.iter().flat_map(|run| run.glyphs_in_surface()).all(|glyph| row.contains(&glyph.y)),
                "title and ellipsis glyphs must stay inside {row:?}"
            );
            assert_eq!(ellipsis.font, reference.font);
            assert_eq!(
                ellipsis.glyphs.iter().map(|glyph| glyph.id).collect::<Vec<_>>(),
                reference.glyphs.iter().map(|glyph| glyph.id).collect::<Vec<_>>()
            );
            if let Some(word_length) = word_length {
                let painted_chars: usize = title.iter().map(|run| run.glyphs.len()).sum();
                assert!((1..word_length).contains(&painted_chars), "the English word must make room for the ellipsis");
            }
        }

        page.vm_mut().eval("long.style.setProperty('-webkit-line-clamp', '2')")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval("String(long.offsetHeight)")?, "62");
        page.vm_mut().eval("long.style.display = 'block'")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval("String(long.offsetHeight)")?, "93");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("legacy clamping should constrain playlist title layout and paint");
}

#[tokio::test(flavor = "current_thread")]
async fn legacy_line_clamp_keeps_hidden_range_geometry_out_of_hit_testing() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/clamped-hit-test.html")?,
        );
        page.vm_mut().set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        page.vm_mut().eval(r#"
            document.head.innerHTML = `<style>
                html,body { margin:0 }
                #clamp { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:1;
                         width:120px; height:72px; overflow:visible; font:16px/24px sans-serif }
            </style>`;
            document.body.innerHTML = '<div id=clamp><a id=shown href=#shown>Visible</a><br><a id=ghost href=#ghost>Hidden</a></div>';
        "#)?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        page.vm_mut().publish_layout_for_test()?;

        let hits = r#"JSON.stringify([shown, ghost].map(link => {
            const range = document.createRange();
            range.selectNodeContents(link.firstChild);
            const rect = range.getClientRects()[0];
            const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
            return [rect.width > 0 && rect.height > 0, document.elementFromPoint(x, y)?.id,
                    document.elementsFromPoint(x, y).includes(link)];
        }))"#;
        assert_eq!(page.vm_mut().eval(hits)?, r#"[[true,"shown",true],[true,"clamp",false]]"#);
        page.vm_mut().eval("clamp.style.setProperty('-webkit-line-clamp', '2')")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval(hits)?, r#"[[true,"shown",true],[true,"ghost",true]]"#);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("clamped lines should only become targets when visible");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_cjk_uses_column_geometry_for_layout_and_paint() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-cjk.html")?,
        );
        let fixture = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        ));
        let font = base64::engine::general_purpose::STANDARD.encode(fixture);
        page.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: MoliCJK; src: url(data:font/ttf;base64,{font}) format('truetype'); }}
html, body {{ margin: 0; background: white; }}
.case, .slot {{ position: absolute; top: 8px; }}
.case, .column {{ writing-mode: vertical-rl; font: 16px/16px MoliCJK; }}
.column {{ display: inline-block; height: 64px; overflow: hidden; }}
.slot {{ width: 180px; line-height: 0; }}
#tall {{ line-height: 32px; }}
#zero {{ left: 108px; width: 40px; height: 64px; line-height: 0; }}
.clamp {{ left: 156px; width: 88px; height: 96px; overflow: hidden;
          display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 1; }}
#short-clamp {{ top: 112px; height: 32px; }}
#mixed {{ left: 252px; width: 48px; height: 104px; overflow: hidden; line-height: 1; }}
#rl, #lr, #nowrap {{ width: 48px; height: 32px; }}
#rl {{ left: 308px; }}
#lr {{ left: 364px; writing-mode: vertical-lr; }}
#nowrap {{ left: 364px; top: 72px; white-space: nowrap; }}
#floated {{ height: auto; border: 1px solid red; }}
#float {{ float: left; width: 100px; height: 20px; background: lime; }}
.spaced {{ width: 16px; height: 128px; overflow: hidden; }}
#letters {{ left: 600px; letter-spacing: 32px; }}
#words {{ left: 624px; word-spacing: 32px; }}
#unspaced-words {{ left: 648px; }}
</style>`;
document.body.innerHTML = `
<div class=slot style="left:8px"><div class=column id=normal>中文中文</div></div>
<div class=slot style="left:56px"><div class=column id=tall>中文中文</div></div>
<div class=case id=zero>中文中文</div>
<div class="case clamp" id=clamp>中文中文</div>
<div class="case clamp" id=short-clamp>中文中文</div>
<div class=case id=mixed><span style="font-size:8px">中文</span><span style="font-size:32px">中文</span></div>
<div class=case id=rl>中文中文</div>
<div class=case id=lr>中文中文</div>
<div class=case id=nowrap>中文中文</div>
<div class=slot style="left:420px"><div class=column id=floated><i id=float></i>中文中文</div></div>
<div class="case spaced" id=letters>中文</div>
<div class="case spaced" id=words>中 文</div>
<div class="case spaced" id=unspaced-words>中 文</div>
`;
"#,
        ))?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(672, 152, 1.0))?
            .expect("vertical text paint");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let geometry = page.vm_mut().eval(
            r#"JSON.stringify(Object.fromEntries(
    Array.from(document.querySelectorAll('[id]'), box => {
        const rect = box.getBoundingClientRect();
        const walker = document.createTreeWalker(box, NodeFilter.SHOW_TEXT);
        const glyphs = [];
        for (let text; text = walker.nextNode();) {
            for (let i = 0; i < text.length; ++i) {
                const range = document.createRange();
                range.setStart(text, i);
                range.setEnd(text, i + 1);
                const glyph = range.getBoundingClientRect();
                glyphs.push([glyph.x - rect.x, glyph.y - rect.y, glyph.width, glyph.height]);
            }
        }
        const range = document.createRange();
        range.selectNodeContents(box);
        const columns = Array.from(range.getClientRects(),
            r => [r.x - rect.x, r.y - rect.y, r.width, r.height]);
        return [box.id, {rect: [rect.x, rect.y, rect.width, rect.height], glyphs, columns}];
    })
))"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        let rect = |id: &str| -> [f64; 4] {
            std::array::from_fn(|axis| geometry[id]["rect"][axis].as_f64().unwrap())
        };
        let rects = |id: &str, field: &str| -> Vec<[f64; 4]> {
            geometry[id][field]
                .as_array()
                .unwrap()
                .iter()
                .map(|glyph| std::array::from_fn(|axis| glyph[axis].as_f64().unwrap()))
                .collect()
        };
        let glyphs = |id: &str| rects(id, "glyphs");
        let pixel = |x: usize, y: usize| {
            let offset = (y * image.width as usize + x) * 4;
            &image.rgba[offset..offset + 4]
        };
        let has_ink = |x, y, width, height| {
            (y..y + height).any(|row| {
                (x..x + width).any(|col| pixel(col, row)[..3].iter().all(|&channel| channel < 128))
            })
        };
        for (id, advances) in [
            ("normal", [16, 16, 16, 16]),
            ("tall", [16, 16, 16, 16]),
            ("zero", [16, 16, 16, 16]),
            ("clamp", [16, 16, 16, 16]),
            ("mixed", [8, 8, 32, 32]),
            ("nowrap", [16, 16, 16, 16]),
        ] {
            let [x, y, width, _] = rect(id);
            let glyphs = glyphs(id);
            assert_eq!(glyphs.len(), 4, "{id}");
            let mut top = 0;
            for (glyph, advance) in glyphs.iter().zip(advances) {
                assert!((glyph[1] - top as f64).abs() < 0.01, "{id} {glyphs:?}");
                assert!((glyph[3] - advance as f64).abs() < 0.01, "{id} {glyphs:?}");
                assert!(
                    has_ink(x as usize, y as usize + top, width as usize, advance),
                    "{id} glyph at {top} must remain visible"
                );
                top += advance;
            }
        }
        assert_eq!(rect("normal")[2], 16.0);
        assert_eq!(rect("tall")[2], 32.0);

        let mixed = glyphs("mixed");
        let center = mixed[0][0] + mixed[0][2] * 0.5;
        for [x, _, width, _] in mixed {
            assert!((x + width * 0.5 - center).abs() < 0.01, "mixed-size Range centers");
        }
        let mixed_center_in_viewport = rect("mixed")[0] + center;
        let mixed_runs = snapshot.fragments.iter().filter_map(|fragment| match fragment {
            moli_layout::PaintFragment::GlyphRun(run) if matches!(run.font_size, 8.0 | 32.0) => {
                Some(run)
            }
            _ => None,
        });
        let mut mixed_glyph_count = 0;
        for run in mixed_runs {
            assert_eq!(snapshot.font(run.font).unwrap().font.data.as_ref(), fixture);
            for glyph in &run.glyphs {
                let center = run.transform.map_point(moli_layout::PaintPoint::new(
                    glyph.x + run.font_size * 0.5,
                    glyph.y,
                ));
                assert!((f64::from(center.x) - mixed_center_in_viewport).abs() < 0.01);
                mixed_glyph_count += 1;
            }
        }
        assert_eq!(mixed_glyph_count, 4);

        for id in ["rl", "lr"] {
            let [first, second, third, fourth] = glyphs(id).try_into().unwrap();
            assert_eq!([first[1], second[1], third[1], fourth[1]], [0.0, 16.0, 0.0, 16.0]);
            let direction = if id == "rl" { -1.0 } else { 1.0 };
            assert!(((third[0] - first[0]) * direction - 16.0).abs() < 0.01);
            assert_eq!(
                rects(id, "columns"),
                [[first[0], 0.0, first[2], 32.0], [third[0], 0.0, third[2], 32.0]],
                "{id} Range columns in content order"
            );
        }

        assert_eq!(glyphs("letters")[1][1], 48.0);
        assert_eq!(glyphs("words")[2][1], glyphs("unspaced-words")[2][1] + 32.0);
        let [normal_x, normal_y, _, _] = rect("normal").map(|value| value as usize);
        for id in ["letters", "words"] {
            let [x, y, _, _] = rect(id).map(|value| value as usize);
            let last_top = glyphs(id).last().unwrap()[1] as usize;
            for (top, reference_top) in [(0, 0), (last_top, 16)] {
                assert!(has_ink(x, y + top, 16, 16), "{id} glyph remains inside the clip");
                for row in 0..16 {
                    for col in 0..16 {
                        assert_eq!(
                            pixel(x + col, y + top + row),
                            pixel(normal_x + col, normal_y + reference_top + row),
                            "{id} glyph at {top} keeps its unspaced ink"
                        );
                    }
                }
            }
        }

        let [x, y, width, height] = rect("short-clamp").map(|value| value as usize);
        let first_column = x + width - 16;
        assert!(has_ink(first_column, y, 16, height));
        assert!(!has_ink(x, y, first_column - x, height), "columns after the clamp must not paint");

        let [x, y, width, _] = rect("float");
        assert_eq!(width, 100.0);
        assert!(rect("floated")[2] >= 102.0, "the float contributes its full width");
        assert_eq!(pixel(x as usize + 95, y as usize + 5), &[0, 255, 0, 255]);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("vertical CJK layout and paint");
}

type VerticalCaseGeometry = ([f64; 4], Vec<[f64; 3]>);

const VERTICAL_CASE_GEOMETRY: &str = r#"JSON.stringify(Array.from(document.querySelectorAll('.case'), box => {
    const rect = box.getBoundingClientRect();
    const text = box.firstChild;
    const range = document.createRange();
    const chars = Array.from(text.data, (_, i) => {
        range.setStart(text, i);
        range.setEnd(text, i + 1);
        const glyph = range.getBoundingClientRect();
        return [glyph.x + glyph.width / 2, glyph.y, glyph.height];
    });
    return [[rect.x, rect.y, rect.width, rect.height], chars];
}))"#;

#[tokio::test(flavor = "current_thread")]
async fn vertical_auto_height_constraints_wrap_and_align_columns() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-height-constraints.html")?,
        );
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        )));
        page.vm_mut().eval(&format!(r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: Fixture; src: url(data:font/ttf;base64,{font}); }}
html, body {{ margin: 0; background: white; }}
.case {{ width: 48px; writing-mode: vertical-rl; font: 16px/16px Fixture; overflow: hidden; }}
.lr {{ writing-mode: vertical-lr; }}
.max {{ box-sizing: border-box; max-height: 44px; padding: 4px 0; border: 2px solid transparent; border-width: 2px 0; }}
.max.lr {{ box-sizing: content-box; max-height: 32px; }}
.min {{ min-height: 128px; text-align: center; }}
</style>`;
document.body.innerHTML = `
<div class="case max">中文中文</div><div class="case max lr">中文中文</div>
<div class="case min">中文中文</div><div class="case min lr">中文中文</div>`;
"#))?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(72, 352, 1.0))?
            .expect("vertical height constraints paint");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let [max_rl, max_lr, min_rl, min_lr]: [VerticalCaseGeometry; 4] =
            serde_json::from_str(&page.vm_mut().eval(VERTICAL_CASE_GEOMETRY)?)?;

        for (([_, top, width, height], glyphs), step) in [(max_rl, -16.0), (max_lr, 16.0)] {
            assert_eq!([width, height], [48.0, 44.0]);
            let x = glyphs[0][0];
            assert_eq!(
                glyphs,
                [
                    [x, top + 6.0, 16.0],
                    [x, top + 22.0, 16.0],
                    [x + step, top + 6.0, 16.0],
                    [x + step, top + 22.0, 16.0],
                ]
            );
            for [center, y, _] in glyphs {
                let left = (center - 8.0) as usize;
                let top = y as usize;
                assert!(
                    (top..top + 16).any(|row| (left..left + 16)
                        .any(|col| image.rgba[(row * image.width as usize + col) * 4] < 128)),
                    "glyph must paint in its visible column at ({center}, {y})"
                );
            }
        }
        for ([_, top, width, height], glyphs) in [min_rl, min_lr] {
            assert_eq!([width, height], [48.0, 128.0]);
            let x = glyphs[0][0];
            assert_eq!(glyphs, [32.0, 48.0, 64.0, 80.0].map(|y| [x, top + y, 16.0]));
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("automatic vertical height constraints determine wrapping and alignment");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_upright_text_shapes_with_vertical_advances_and_substitutions() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/upright-vertical-shaping.html")?,
        );
        let proportional =
            base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../moli-layout/tests/fixtures/moli-upright-proportional.ttf"
            )));
        let native_bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-vertical.ttf"
        ));
        let native = base64::engine::general_purpose::STANDARD.encode(native_bytes);
        page.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: Proportional; src: url(data:font/ttf;base64,{proportional}); }}
@font-face {{ font-family: Native; src: url(data:font/ttf;base64,{native}); }}
html, body {{ margin: 0; background: white; }}
.case {{ position: absolute; top: 8px; width: 72px; height: 160px; overflow: hidden;
         writing-mode: vertical-rl; text-orientation: upright; font: 32px/32px Proportional; }}
#thin {{ left: 8px; white-space: nowrap; }}
#mixed {{ left: 88px; height: 76px; writing-mode: vertical-lr; word-break: break-all; }}
#native {{ left: 168px; font-family: Native; color: red; }}
#horizontal {{ left: 248px; writing-mode: horizontal-tb; font-family: Native; color: blue; }}
</style>`;
document.body.innerHTML = `
<div class=case id=thin>iiii</div><div class=case id=mixed>iWiW</div>
<div class=case id=native>、</div><div class=case id=horizontal>、</div>`;
"#
        ))?;
        page.vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(336, 176, 1.0))?
            .expect("upright vertical glyphs");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let [(_, thin), (_, mixed), (_, vertical), _]: [VerticalCaseGeometry; 4] =
            serde_json::from_str(&page.vm_mut().eval(VERTICAL_CASE_GEOMETRY)?)?;
        let x = thin[0][0];
        // No vmtx. The fixture has a 950-unit ascent and a 250-unit descent
        // at 1000 units/em. Blink rounds these separately to 30px and 8px.
        assert_eq!(thin, [8.0, 46.0, 84.0, 122.0].map(|y| [x, y, 38.0]));
        let x = mixed[0][0];
        assert_eq!(
            mixed,
            [
                [x, 8.0, 38.0],
                [x, 46.0, 38.0],
                [x + 32.0, 8.0, 38.0],
                [x + 32.0, 46.0, 38.0]
            ]
        );

        let ink_width = |center: f64, row: usize| {
            let left = (center - 16.0) as usize;
            (left..left + 32)
                .filter(|col| image.rgba[(row * image.width as usize + col) * 4] < 128)
                .count()
        };
        for (index, [center, y, _]) in thin.into_iter().chain(mixed).enumerate() {
            let top = y as usize;
            assert_eq!(ink_width(center, top), 0);
            assert_eq!(ink_width(center, top + 37), 0);
            let wide = matches!(index, 5 | 7);
            assert!(
                (if wide { 24..=29 } else { 4..=8 }).contains(&ink_width(center, top + 16)),
                "glyph {index} keeps its upright ink width"
            );
        }

        assert_eq!(
            [vertical[0][1], vertical[0][2]],
            [8.0, 40.0],
            "native vertical advance"
        );
        let glyph_run = |color| {
            snapshot
                .fragments
                .iter()
                .find_map(|fragment| match fragment {
                    moli_layout::PaintFragment::GlyphRun(run) if run.color == color => Some(run),
                    _ => None,
                })
                .expect("punctuation paint")
        };
        let upright = glyph_run(moli_layout::PaintColor::new(1.0, 0.0, 0.0, 1.0));
        let horizontal = glyph_run(moli_layout::PaintColor::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(upright.font, horizontal.font);
        assert_eq!(
            snapshot.font(upright.font).unwrap().font.data.as_ref(),
            native_bytes
        );
        assert_eq!(horizontal.glyphs[0].id, 4);
        assert_eq!(
            upright.glyphs[0].id, 5,
            "upright punctuation uses the vert alternate"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("upright shaping preserves proportional glyphs and uses vertical font metrics");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_justification_expands_inline_space_and_preserves_glyph_ink() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-justify.html")?,
        );
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        )));
        // Keep the last word together so the first column has one space to justify.
        page.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: MoliCJK; src: url(data:font/ttf;base64,{font}) format('truetype'); }}
html, body {{ margin: 0; background: white; }}
.case {{ position: absolute; top: 8px; width: 48px; height: 72px;
        font: 16px/16px MoliCJK; word-break: keep-all; writing-mode: vertical-rl;
        text-align: start; }}
.lr {{ writing-mode: vertical-lr; }}
.justify {{ text-align: justify; }}
</style>`;
document.body.innerHTML = `
<div class="case" style="left:8px">中 中中 中中</div>
<div class="case justify" style="left:64px">中 中中 中中</div>
<div class="case lr" style="left:120px">中 中中 中中</div>
<div class="case lr justify" style="left:176px">中 中中 中中</div>
`;
"#,
        ))?;
        page.vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(232, 88, 1.0))?
            .expect("justified vertical text paint");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let geometry = page.vm_mut().eval(
            r#"JSON.stringify(Array.from(document.querySelectorAll('.case'), box => {
    const text = box.firstChild;
    const range = document.createRange();
    return Array.from(text.data, (_, i) => {
        range.setStart(text, i);
        range.setEnd(text, i + 1);
        const rect = range.getBoundingClientRect();
        return [rect.x + rect.width / 2, rect.y, rect.height];
    });
}))"#,
        )?;
        let [rl_start, rl_justify, lr_start, lr_justify]: [[[f64; 3]; 7]; 4] =
            serde_json::from_str(&geometry)?;

        let glyph_pixels = |[center, top, height]: [f64; 3]| {
            let left = (center - 8.0) as usize;
            let top = top as usize;
            (top..top + height as usize)
                .map(|row| {
                    let offset = (row * image.width as usize + left) * 4;
                    &image.rgba[offset..offset + 16 * 4]
                })
                .collect::<Vec<_>>()
        };
        for (mode, start, justify, column_step) in [
            ("vertical-rl", rl_start, rl_justify, -16.0),
            ("vertical-lr", lr_start, lr_justify, 16.0),
        ] {
            let center = justify[0][0];
            assert_eq!(center - start[0][0], 56.0, "{mode} column center");
            assert!(justify[1][2] > start[1][2], "{mode} space expands");
            assert_eq!(justify[1], [center, 24.0, 24.0], "{mode} justified space");

            let reference = glyph_pixels(start[0]);
            assert!(
                reference
                    .iter()
                    .flat_map(|row| row.as_chunks::<4>().0)
                    .any(|pixel| pixel[0] < 128),
                "{mode} reference glyph must paint"
            );
            for (index, x, y) in [
                (0, center, 8.0),
                (2, center, 48.0),
                (3, center, 64.0),
                (5, center + column_step, 8.0),
                (6, center + column_step, 24.0),
            ] {
                let glyph = justify[index];
                assert_eq!(glyph, [x, y, 16.0], "{mode} Range for character {index}");
                assert_eq!(
                    glyph_pixels(glyph),
                    reference,
                    "{mode} character {index} paints the same ink inside its Range"
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("justified vertical columns retain their glyph geometry and ink");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_alignment_and_decorations_follow_line_relative_sides() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-line-sides.html")?,
        );
        let fixture = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        ));
        let font = base64::engine::general_purpose::STANDARD.encode(fixture);
        page.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: MoliCJK; src: url(data:font/ttf;base64,{font}); }}
html, body {{ margin: 0; background: white; }}
div {{ position: absolute; top: 0; width: 80px; height: 160px; font: 16px/16px MoliCJK; }}
.rl {{ left: 20px; writing-mode: vertical-rl; }}
.lr {{ left: 140px; writing-mode: vertical-lr; }}
.under, .over {{ text-decoration-color: red; text-decoration-thickness: 2px; }}
.under {{ top: 76px; text-decoration-line: underline; }}
.over {{ top: 124px; text-decoration-line: overline; }}
</style>`;
document.body.innerHTML = `
<div class=rl id=rl><span>中</span><span style="vertical-align:8px">中</span><span style="vertical-align:-8px">中</span></div>
<div class=lr id=lr><span>中</span><span style="vertical-align:8px">中</span><span style="vertical-align:-8px">中</span></div>
<div class="rl under" id=under-rl>中文</div>
<div class="lr under" id=under-lr>中文</div>
<div class="rl over" id=over-rl>中文</div>
<div class="lr over" id=over-lr>中文</div>
`;
"#,
        ))?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(240, 180, 1.0))?
            .expect("vertical line paint");
        assert!(snapshot.fragments.iter().any(|fragment| {
            matches!(fragment, moli_layout::PaintFragment::GlyphRun(run)
                if snapshot.font(run.font).unwrap().font.data.as_ref() == fixture)
        }));
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let geometry = page.vm_mut().eval(
            r#"JSON.stringify(['rl', 'lr'].map(mode => {
                const center = element => {
                    const range = document.createRange();
                    range.setStart(element.firstChild, 0);
                    range.setEnd(element.firstChild, 1);
                    const rect = range.getBoundingClientRect();
                    return rect.x + rect.width / 2;
                };
                const [plain, raised, lowered] =
                    Array.from(document.getElementById(mode).children, center);
                return [[raised - plain, lowered - plain],
                    ['under-', 'over-'].map(prefix => center(document.getElementById(prefix + mode)))];
            }))"#,
        )?;
        let geometry: [([f64; 2], [f64; 2]); 2] = serde_json::from_str(&geometry)?;
        for (index, mode) in ["rl", "lr"].into_iter().enumerate() {
            let (shifts, [under_center, over_center]) = geometry[index];
            assert_eq!(shifts, [8.0, -8.0], "{mode} Range baseline shifts");
            let (left, right) = [(0, 110), (110, 240)][index];
            let ink_columns = |top, height, color| {
                (left..right)
                    .filter(|&x| {
                        (top..top + height).any(|y| {
                            let offset = (y * image.width as usize + x) * 4;
                            image.rgba[offset..offset + 4] == color
                        })
                    })
                    .collect::<Vec<_>>()
            };
            let [plain, raised, lowered] =
                [0, 16, 32].map(|top| ink_columns(top, 16, [0, 0, 0, 255])[0] as i32);
            assert_eq!([raised - plain, lowered - plain], [8, -8], "{mode} painted shifts");
            let underline = ink_columns(76, 32, [255, 0, 0, 255]);
            let overline = ink_columns(124, 32, [255, 0, 0, 255]);
            assert!((*underline.last().expect("underline ink") as f64) < under_center, "{mode}");
            assert!((*overline.first().expect("overline ink") as f64) > over_center, "{mode}");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("vertical line-relative alignment and decoration paint");
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_text_effects_reaching_the_viewport_survive_culling() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/vertical-text-effects-culling.html")?,
        );
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        )));
        page.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: MoliCJK; src: url(data:font/ttf;base64,{font}); }}
html, body {{ margin: 0; background: white; scrollbar-width: none; }}
div {{ position: absolute; width: 16px; height: 64px; font: 16px/16px MoliCJK; }}
#underline {{ left: 200px; top: 20px; writing-mode: vertical-rl;
    text-decoration: underline red; text-decoration-thickness: 2px; text-underline-offset: 150px; }}
#shadow {{ left: 12px; top: 200px; writing-mode: vertical-lr; text-shadow: 0 -150px blue; }}
</style>`;
document.body.innerHTML = '<div id=underline>中文</div><div id=shadow>中文</div>';
"#,
        ))?;
        page.vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let mut capture = |size| -> anyhow::Result<_> {
            let snapshot = page
                .vm_mut()
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(size, size, 1.0))?
                .expect("vertical text effects");
            Ok(moli_paint::raster_snapshot(&snapshot)?)
        };
        let large = capture(320)?;
        let small = capture(100)?;
        let reference = large
            .rgba
            .chunks_exact(large.width as usize * 4)
            .take(small.height as usize)
            .flat_map(|row| &row[..small.width as usize * 4])
            .copied()
            .collect::<Vec<_>>();
        let pixels = reference.as_chunks::<4>().0;
        assert!(pixels.contains(&[255, 0, 0, 255]));
        assert!(pixels.contains(&[0, 0, 255, 255]));
        assert!(
            small.rgba == reference,
            "underline and shadow must match the large capture"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("vertical text effects viewport culling");
}

#[tokio::test(flavor = "current_thread")]
async fn floated_min_width_text_aligns_in_the_constrained_content_box() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/float-min-width-alignment.html")?,
        );
        let markup = include_str!("float_min_width_alignment.html");
        page.vm_mut().eval(&format!(
            "document.documentElement.innerHTML={}",
            serde_json::to_string(markup)?
        ))?;
        page.vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        page.vm_mut().publish_layout_for_test()?;
        let geometry = page.vm_mut().eval(
            r#"JSON.stringify([...document.querySelectorAll('a')].map(a=>{
const box=a.getBoundingClientRect(),style=getComputedStyle(a),range=document.createRange();
range.selectNodeContents(a.querySelector('span'));
const left=box.left+parseFloat(style.borderLeftWidth)+parseFloat(style.paddingLeft);
const right=box.right-parseFloat(style.borderRightWidth)-parseFloat(style.paddingRight);
return {id:a.id,width:box.width,expectedWidth:Number(a.dataset.width),align:a.dataset.align,left,right,
  rect:[box.x,box.y,box.width,box.height],
  text:[...range.getClientRects()].filter(r=>r.width>0).map(r=>[r.left,r.right])};
}))"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        let rows = geometry.as_array().expect("alignment rows");
        assert_eq!(rows.len(), 13);
        for row in rows {
            let number = |key: &str| row[key].as_f64().expect("numeric geometry");
            assert!(
                (number("width") - number("expectedWidth")).abs() < 0.05,
                "minimum width must retain the expected box model: {row}"
            );
            let lines = row["text"].as_array().expect("text rectangles");
            assert!(!lines.is_empty(), "text must produce geometry: {row}");
            for line in lines {
                let left = line[0].as_f64().expect("text left");
                let right = line[1].as_f64().expect("text right");
                let delta = match row["align"].as_str().unwrap() {
                    "left" => left - number("left"),
                    "right" => right - number("right"),
                    "center" => (left + right - number("left") - number("right")) / 2.0,
                    alignment => panic!("unexpected alignment {alignment}"),
                };
                assert!(
                    delta.abs() < 0.05,
                    "text must align within the constrained content box; delta={delta}: {row}"
                );
            }
        }

        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(240, 960, 1.0))?
            .expect("alignment paint");
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let minimum = &rows[0]["rect"];
        let fixed = &rows[12]["rect"];
        let pixel = |x: usize, y: usize| {
            let offset = (y * image.width as usize + x) * 4;
            &image.rgba[offset..offset + 4]
        };
        let mut white_glyph_pixels = 0;
        for y in 0..40 {
            for x in 0..85 {
                let actual = pixel(
                    minimum[0].as_f64().unwrap() as usize + x,
                    minimum[1].as_f64().unwrap() as usize + y,
                );
                let expected = pixel(
                    fixed[0].as_f64().unwrap() as usize + x,
                    fixed[1].as_f64().unwrap() as usize + y,
                );
                assert_eq!(actual, expected, "button paint differs at ({x}, {y})");
                if (12..73).contains(&x)
                    && (10..28).contains(&y)
                    && expected[..3].iter().all(|channel| *channel > 220)
                {
                    white_glyph_pixels += 1;
                }
            }
        }
        assert!(white_glyph_pixels > 0, "reference must paint its text");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("floated minimum-width text alignment fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn baseline_atomic_inline_keeps_parent_strut_descent_in_flex_header() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/baseline-atomic-strut.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0}
#bar{display:flex;align-items:center;box-sizing:border-box;width:200px;height:60px;padding:6px}
#header{display:flex;align-items:center}
/* A zero-size font makes the 3px half-leading below the baseline deterministic. */
#wrapper{display:block;font-size:0;line-height:6px}
#atomic{display:inline-block;width:48px;height:48px;background:blue}
</style>`;
document.body.innerHTML = `<div id=bar><header id=header><div id=wrapper><span id=atomic></span></div></header></div>`;
'installed'
"#,
        )?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();

        page_vm.vm_mut().publish_layout_for_test()?;
        let geometry = page_vm.vm_mut().eval(
            r#"JSON.stringify(Object.fromEntries(['bar','header','wrapper','atomic'].map(id=>{const r=document.getElementById(id).getBoundingClientRect();return [id,[r.x,r.y,r.width,r.height]]})))"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        for (id, expected) in [
            ("bar", [0.0, 0.0, 200.0, 60.0]),
            ("header", [6.0, 4.5, 48.0, 51.0]),
            ("wrapper", [6.0, 4.5, 48.0, 51.0]),
            ("atomic", [6.0, 4.5, 48.0, 48.0]),
        ] {
            let actual = geometry[id]
                .as_array()
                .unwrap_or_else(|| panic!("missing geometry for {id}: {geometry}"));
            for (index, expected) in expected.into_iter().enumerate() {
                let actual = actual[index].as_f64().expect("numeric geometry") as f32;
                assert!(
                    (actual - expected).abs() <= 0.05,
                    "{id}[{index}]: expected {expected}, got {actual}; geometry={geometry}"
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("baseline atomic strut fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn atomic_inline_location_uses_the_global_layout_unit_grid() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/atomic-inline-layout-unit.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0}
#line{margin:0;white-space:nowrap;font:16px/75px sans-serif}
#atomic{display:inline-block;position:relative;left:.1px}
</style>`;
document.body.innerHTML = `<p id=line>All the <span id=atomic>words</span> after</p>`;
'installed'
"#,
        )?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();

        page_vm.vm_mut().publish_layout_for_test()?;
        let geometry = page_vm.vm_mut().eval(
            r#"JSON.stringify((()=>{const line=document.getElementById('line');const atomic=document.getElementById('atomic');const rect=node=>{const range=document.createRange();range.selectNodeContents(node);const value=range.getBoundingClientRect();return [value.x,value.right]};const box=atomic.getBoundingClientRect();return {preceding:rect(line.firstChild),atomic:[box.x,box.right],text:rect(atomic)}})())"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        let number = |group: &str, index: usize| {
            geometry[group][index]
                .as_f64()
                .unwrap_or_else(|| panic!("missing {group}[{index}] in {geometry}"))
                as f32
        };
        let preceding_right = number("preceding", 1);
        let atomic_x = number("atomic", 0);
        let text_x = number("text", 0);
        let geometry_epsilon = 0.0001;
        let unrounded_atomic_x = preceding_right + 0.1;
        let expected_atomic_x = (unrounded_atomic_x * 64.0).round() / 64.0;

        assert!(
            (unrounded_atomic_x * 64.0 - (unrounded_atomic_x * 64.0).round()).abs() > 0.05,
            "fixture must place the unrounded atomic origin away from the 1/64 grid: {geometry}"
        );
        assert!(
            (atomic_x - expected_atomic_x).abs() <= geometry_epsilon,
            "the atomic outer placement must use the global 1/64 layout grid; expected {expected_atomic_x}: {geometry}"
        );
        assert!(
            (text_x - atomic_x).abs() <= geometry_epsilon,
            "the atomic IFC must paint its first glyph at the rounded box origin: {geometry}"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("atomic inline layout-unit fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn rounded_flex_max_content_width_does_not_rewrap_its_text() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/flex-intrinsic-rounding.html")?,
        );
        let encoded_font = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.woff2"
        ));
        let encoded = base64::engine::general_purpose::STANDARD.encode(encoded_font);
        page_vm.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family:MoliAhem; src:url(data:font/woff2;base64,{encoded}) format('woff2') }}
* {{ box-sizing:border-box }}
html,body {{ margin:0 }}
.row {{ display:flex; justify-content:center; gap:8px; padding-top:20px }}
.item {{ display:inline-flex; align-items:center; gap:8px; padding:10px 14px; border:1px solid; border-radius:24px }}
.icon {{ width:20px; height:20px; flex:0 0 auto }}
.text,#constrained {{ font-family:MoliAhem; font-size:9px }}
#constrained {{ width:80px }}
</style>`;
document.body.innerHTML = `<div class=row><div class=item id=ask><i class=icon></i><span class=text id=ask-text>Ask about files</span></div></div><div id=constrained>Ask about files</div>`;
'installed'
"#
        ))?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();

        page_vm.vm_mut().publish_layout_for_test()?;
        let geometry = page_vm.vm_mut().eval(
            r#"JSON.stringify(Object.fromEntries(['ask','ask-text','constrained'].map(id=>{const r=document.getElementById(id).getBoundingClientRect();return [id,[r.width,r.height]]})))"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        // Chromium's Ahem `normal` line-height follows the font metrics: 9px
        // for one line and 18px after wrapping. The icon and padding, rather
        // than an inflated synthetic line-height, establish the 42px pill.
        for (id, expected) in [
            ("ask", [139.015625, 42.0]),
            ("ask-text", [81.015625, 9.0]),
            ("constrained", [80.0, 18.0]),
        ] {
            let actual = geometry[id]
                .as_array()
                .unwrap_or_else(|| panic!("missing geometry for {id}: {geometry}"));
            for (index, expected) in expected.into_iter().enumerate() {
                let actual = actual[index].as_f64().expect("numeric geometry");
                assert!(
                    (actual - expected).abs() <= 0.05,
                    "{id}[{index}]: expected {expected}, got {actual}; geometry={geometry}"
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("rounded flex max-content fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn block_in_inline_cssom_uses_structural_ancestors() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/block-in-inline-ancestry.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0;font-size:0}
#parent{position:relative}
#block{height:20px}
#absolute{position:absolute;height:10px}
#fixture{margin-left:40px}
#split-parent{position:relative}
#split-block{height:20px;margin-left:20px;padding:4px}
#prefix,#before,#after{display:inline-block;height:1px}
#prefix{width:10px}
#before{width:30px}
#after{width:80px}
#percentage,#continued-percentage{position:absolute;left:50%;width:50%;height:10px}
#static-position{position:absolute;width:10px;height:10px}
</style>`;
document.body.innerHTML = `<span id=parent><div id=block><div id=absolute></div></div></span>
<div id=fixture><i id=prefix></i><span id=split-parent><i id=before></i><div id=split-block>
<div id=percentage></div><div id=static-position></div></div><i id=after></i>
<div id=continued-percentage></div></span></div>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let viewport = moli_layout::PaintViewport::new(200, 100, 1.0);
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .expect("block-in-inline fixture must retain a layout root");

        assert_eq!(
            page_vm.vm_mut().eval(
                r#"[
document.getElementById('block').offsetParent === document.getElementById('parent'),
document.getElementById('absolute').offsetParent === document.getElementById('parent')
].join('|')"#,
            )?,
            "true|true",
            "formatting promotion must preserve LayoutObject ancestry for CSSOM",
        );
        assert_eq!(
            page_vm.vm_mut().eval(
                r#"
globalThis.splitInlineGeometry = () => {
    const fixture = document.getElementById('fixture');
    const parent = document.getElementById('split-parent');
    const block = document.getElementById('split-block');
    const positioned = document.getElementById('static-position');
    const percentageGeometry = id => {
        const node = document.getElementById(id);
        const box = node.getBoundingClientRect();
        return [node.offsetParent === parent, box.x - fixture.getBoundingClientRect().x, box.width];
    };
    return JSON.stringify([
        percentageGeometry('percentage'),
        percentageGeometry('continued-percentage'),
        positioned.offsetParent === parent,
        positioned.getBoundingClientRect().x - block.getBoundingClientRect().x,
    ]);
};
splitInlineGeometry()
"#,
            )?,
            "[[true,45,35],[true,45,35],true,4]",
            "the continuations supply percentage sizing while the block supplies the static position",
        );
        page_vm
            .vm_mut()
            .eval("document.getElementById('after').style.width = '100px'")?;
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .expect("block-in-inline fixture must publish the updated layout");
        assert_eq!(
            page_vm.vm_mut().eval("splitInlineGeometry()")?,
            "[[true,55,45],[true,55,45],true,4]",
            "changing the trailing run must update the containing block",
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("block-in-inline CSSOM ancestry fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn block_in_inline_percent_width_ignores_phantom_tail() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/block-in-inline-phantom-tail.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
body { margin: 0; font: 16px/20px sans-serif; }
.host { width: 500px; }
.parent { position: relative; }
.before, #after { display: inline-block; width: 100px; height: 10px; }
#after { width: 160px; }
.block { display: block; height: 50px; }
.abs { position: absolute; inset: 0; width: 100%; }
</style>`;
document.body.innerHTML = `
<div class="host"><span class="parent"><span class="before"></span><span class="abs"></span><span class="block"></span></span></div>
<div class="host"><span id="with-tail" class="parent"><span class="before"></span><span class="block"></span><span class="abs"></span><span id="after"></span></span></div>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let viewport = moli_layout::PaintViewport::new(500, 300, 1.0);
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .expect("initial block-in-inline layout");
        let widths = "Array.from(document.querySelectorAll('.abs'), box => box.offsetWidth).join('|')";
        let initial = page_vm.vm_mut().eval(widths)?;

        page_vm.vm_mut().eval("document.getElementById('after').remove()")?;
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .expect("updated block-in-inline layout");
        let updated = page_vm.vm_mut().eval(widths)?;
        assert_eq!(
            [initial.as_str(), updated.as_str()],
            ["100|160", "100|100"],
            "an empty continuation must leave the preceding line's end edge in effect",
        );

        page_vm
            .vm_mut()
            .eval("document.getElementById('with-tail').append(document.createElement('br'))")?;
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .expect("block-in-inline layout with a line break");
        assert_eq!(
            page_vm.vm_mut().eval(widths)?,
            "100|0",
            "an explicit line break can supply a zero-width end edge",
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("block-in-inline phantom tail fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn elements_from_point_filters_html_text_hits_from_the_penetrating_list() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/elements-from-point-negative-margin.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = '<style>html,body{margin:0}</style>';
document.body.innerHTML = `<div id=outer style="background:yellow">
  <div id=inner style="width:100px;height:100px;margin-bottom:-100px;background:lime"></div>
  Hello
</div>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(200, 120, 1.0))?
            .expect("negative-margin hit-test fixture must retain a layout root");

        assert_eq!(
            page_vm.vm_mut().eval(
                r#"const rect = document.getElementById('outer').getBoundingClientRect();
const x = rect.left + 1;
const y = rect.top + 1;
[
  document.elementFromPoint(x, y)?.id,
  document.elementsFromPoint(x, y).map(element => element.id || element.localName).join(',')
].join('|')"#,
            )?,
            "outer|inner,outer,body,html",
            "single and penetrating hit tests must apply their distinct text-node policies",
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("negative-margin elementsFromPoint fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_offset_metrics_keep_empty_trailing_space_anchor_after_bordered_inline() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/inline-offset-fragments.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body { margin:0 }
.container { position:relative; width:80px; height:70px; padding:10px; font:10px/10px sans-serif }
.reference { border:1px solid transparent; padding:0 6px }
</style>`;
document.body.innerHTML = `
<div class=container><br><span class=reference></span><span class=target> </span></div>`;
'installed'
"#,
        )?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 90, 1.0))?
            .expect("inline offset fixture must retain a layout root");

        let geometry = page_vm.vm_mut().eval(
            r#"(()=>{const target=document.querySelector('.target');const reference=target.previousSibling;return JSON.stringify({reference:[reference.offsetLeft,reference.offsetTop,reference.offsetWidth,reference.offsetHeight],target:[target.offsetLeft,target.offsetTop,target.offsetWidth,target.offsetHeight]})})()"#,
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        let reference = geometry["reference"]
            .as_array()
            .unwrap_or_else(|| panic!("missing reference metrics: {geometry}"));
        let target = geometry["target"]
            .as_array()
            .unwrap_or_else(|| panic!("missing target metrics: {geometry}"));
        let number = |values: &[serde_json::Value], axis: usize| {
            values[axis].as_f64().expect("numeric offset geometry")
        };
        assert_eq!(number(reference, 2), 14.0, "reference width: {geometry}");
        assert_eq!(
            number(target, 0),
            number(reference, 0) + number(reference, 2),
            "the empty inline starts after the reference fragment: {geometry}"
        );
        assert_eq!(
            number(target, 2),
            0.0,
            "the empty inline remains zero-width: {geometry}"
        );
        assert!(
            number(target, 3) > 0.0,
            "a zero-width inline still contributes its non-zero height: {geometry}"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline offset fragment fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn stylesheet_lifecycle_registers_only_the_current_documents_data_web_fonts() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/layout-web-font.html")?,
        );
        let encoded_font = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.woff2"
        ));
        let encoded = base64::engine::general_purpose::STANDARD.encode(encoded_font);
        let install_font = |family: &str| {
            format!(
                r#"
(() => {{
const style = document.createElement('style');
style.id = 'layout-web-font';
style.textContent = `
  @font-face {{
    font-family: {family};
    src: url(data:font/woff2;base64,{encoded}) format('woff2');
  }}
  body {{ font: 20px {family}; }}
`;
document.head.append(style);
document.body.textContent = 'AAAA';
return 'installed';
}})()
"#
            )
        };

        page_vm.vm_mut().eval(&install_font("FirstDocumentFace"))?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (1, 1, 1),
            "the stylesheet lifecycle should discover, decode, and register the current @font-face before layout"
        );
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(320, 200, 1.0))?
            .expect("current Document should have a layout root");
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (1, 1, 1),
            "layout should reuse the font registered by the stylesheet lifecycle"
        );
        let expected_ttf = wuff::decompress_woff2(encoded_font).expect("valid WOFF2 fixture");
        assert!(
            snapshot
                .fonts
                .iter()
                .any(|resource| resource.font.data.as_ref() == expected_ttf),
            "the snapshot must shape text with the decoded deterministic web font"
        );
        let first_document_cache = page_vm.vm().layout_snapshot_cache_observability_for_test();
        assert!(
            first_document_cache.3.is_some(),
            "a successful screenshot layout must publish geometry"
        );

        page_vm.vm_mut().eval(
            r#"
document.open();
document.write('<!doctype html><html><head></head><body></body></html>');
document.close();
'replaced'
"#,
        )?;
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (0, 0, 0),
            "document.open() must replace the document-owned font sidecar"
        );
        let replacement_cache = page_vm.vm().layout_snapshot_cache_observability_for_test();
        assert!(
            replacement_cache.3.is_none(),
            "the main Document owner transition must clear its old layout snapshot"
        );
        assert_eq!(replacement_cache.2, first_document_cache.2);

        page_vm
            .vm_mut()
            .eval(&install_font("ReplacementDocumentFace"))?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (1, 1, 1),
            "the replacement document should register only its own @font-face before layout"
        );
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(320, 200, 1.0))?
            .expect("replacement Document should have a layout root");
        let replacement_cache_after_layout =
            page_vm.vm().layout_snapshot_cache_observability_for_test();
        assert!(replacement_cache_after_layout.3.is_some());
        assert_eq!(replacement_cache_after_layout.2, first_document_cache.2 + 1);
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (1, 1, 1)
        );
        page_vm
            .vm_mut()
            .eval("document.querySelector('#layout-web-font').remove(); 'removed'")?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(320, 200, 1.0))?
            .expect("replacement Document should remain layoutable");
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (0, 0, 0),
            "resource processing must revoke a removed @font-face before the next layout"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("document-owned data web-font layout test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn same_family_unicode_range_faces_shape_mixed_text_with_both_subsets() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/segmented-web-font.html")?,
        );
        let latin = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.ttf"
        ));
        let cjk = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        ));
        let latin = base64::engine::general_purpose::STANDARD.encode(latin);
        let cjk = base64::engine::general_purpose::STANDARD.encode(cjk);
        page_vm.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{
  font-family: MoliSegmented;
  src: url(data:font/ttf;base64,{latin}) format('truetype');
  font-weight: 400;
  unicode-range: U+0000-00FF;
}}
@font-face {{
  font-family: MoliSegmented;
  src: url(data:font/ttf;base64,{cjk}) format('truetype');
  font-weight: 400;
  unicode-range: U+4E00-9FFF;
}}
body {{ margin: 0; font: 32px/40px MoliSegmented, sans-serif; }}
</style>`;
document.body.textContent = 'R中';
'installed'
"#
        ))?;

        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 80, 1.0))?
            .expect("segmented web-font fixture should have a layout root");
        let used_fonts = snapshot
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                moli_layout::PaintFragment::GlyphRun(run) => snapshot.font(run.font),
                _ => None,
            })
            .map(|font| font.font.data.as_ref())
            .collect::<Vec<_>>();
        assert!(
            used_fonts.iter().any(|font| *font
                == include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-ahem.ttf"
                ))),
            "the Latin character must use the Latin subset"
        );
        assert!(
            used_fonts.iter().any(|font| *font
                == include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-cjk.ttf"
                ))),
            "the CJK character must use the CJK subset"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("segmented web-font layout test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn cjk_regular_face_uses_chromium_synthetic_bold_threshold() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/cjk-synthetic-bold.html")?,
        );
        let cjk = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        ));
        let encoded = base64::engine::general_purpose::STANDARD.encode(cjk);
        page_vm.vm_mut().eval(&format!(
            r#"
document.head.innerHTML = `<style>
@font-face {{ font-family: MoliCJKRegular; src: url(data:font/ttf;base64,{encoded}) format('truetype'); font-weight: 400; }}
html, body {{ margin: 0; padding: 0; background: white; }}
.case {{ font-family: MoliCJKRegular; font-size: 32px; line-height: 40px; height: 40px; color: black; }}
#normal {{ font-weight: 400; }}
#medium {{ font-weight: 500; }}
#semibold {{ font-weight: 600; }}
#disabled {{ font-weight: 600; font-synthesis-weight: none; }}
</style>`;
document.body.innerHTML = '<div id=normal class=case>中</div><div id=medium class=case>中</div><div id=semibold class=case>中</div><div id=disabled class=case>中</div>';
'installed'
"#
        ))?;
        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 160, 1.0))?
            .expect("CJK fixture should have a layout root");
        let runs = snapshot
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                moli_layout::PaintFragment::GlyphRun(run) => Some(run),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(runs.len(), 4, "the fixture should shape one run per line");
        assert_eq!(runs[0].glyph_embolden, moli_layout::PaintPoint::ZERO);
        assert_eq!(
            runs[1].glyph_embolden,
            moli_layout::PaintPoint::ZERO,
            "CSS weight 500 must remain below Chromium's synthetic-bold threshold"
        );
        assert!(
            runs[2].glyph_embolden.x > 0.0 && runs[2].glyph_embolden.y > 0.0,
            "the unavailable CJK 600 face should preserve Parley's faux-bold request"
        );
        assert_eq!(
            runs[3].glyph_embolden,
            moli_layout::PaintPoint::ZERO,
            "font-synthesis-weight:none must suppress faux bold"
        );
        for run in &runs {
            assert_eq!(snapshot.font(run.font).expect("run font").font.data.as_ref(), cjk);
        }

        let image = moli_paint::raster_snapshot(&snapshot)?;
        let ink = |top: u32| {
            (top..top + 40)
                .flat_map(|y| (0..40).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let offset = ((y * image.width + x) * 4) as usize;
                    let pixel = &image.rgba[offset..offset + 4];
                    u64::from(255 - pixel[0])
                        + u64::from(255 - pixel[1])
                        + u64::from(255 - pixel[2])
                })
                .sum::<u64>()
        };
        let normal_ink = ink(0);
        let medium_ink = ink(40);
        let semibold_ink = ink(80);
        let disabled_ink = ink(120);
        assert_eq!(
            medium_ink, normal_ink,
            "CSS weight 500 must raster exactly the regular CJK face"
        );
        assert!(
            semibold_ink > normal_ink,
            "Vello CPU must raster faux bold with more ink: normal={normal_ink}, semibold={semibold_ink}"
        );
        assert_eq!(
            disabled_ink, normal_ink,
            "disabling synthesis must raster exactly the regular CJK face"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("CJK synthetic-bold rendering test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn form_control_ua_styles_match_the_chromium_headless_contract() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/form-control-ua.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.body.innerHTML = `
  <input id=text-input>
  <input id=checkbox type=checkbox>
  <input id=radio type=radio>
  <input id=range type=range>
  <input id=color type=color>
  <input id=disabled-text disabled>
  <textarea id=textarea></textarea>
  <select id=select><option>A</option></select>
  <select id=disabled-select disabled><option>A</option></select>
  <output id=output></output>
  <meter id=meter></meter>
  <progress id=progress></progress>
`;
'installed'
"#,
        )?;

        let computed = page_vm.vm_mut().eval(
            r#"
(() => {
  const read = id => {
    const style = getComputedStyle(document.getElementById(id));
    return {
      appearance: style.appearance,
      backgroundColor: style.backgroundColor,
      borderTopColor: style.borderTopColor,
      borderTopStyle: style.borderTopStyle,
      borderTopWidth: style.borderTopWidth,
      boxSizing: style.boxSizing,
      color: style.color,
      cursor: style.cursor,
      display: style.display,
      fontFamily: style.fontFamily,
      fontSize: style.fontSize,
      height: style.height,
      margin: style.margin,
      opacity: style.opacity,
      overflow: style.overflow,
      overflowClipMargin: style.getPropertyValue('overflow-clip-margin'),
      overflowWrap: style.getPropertyValue('overflow-wrap'),
      padding: style.padding,
      textAlign: style.textAlign,
      whiteSpace: style.whiteSpace,
      width: style.width
    };
  };
  return JSON.stringify({
    textInput: read('text-input'),
    checkbox: read('checkbox'),
    radio: read('radio'),
    range: read('range'),
    color: read('color'),
    disabledText: read('disabled-text'),
    textarea: read('textarea'),
    select: read('select'),
    disabledSelect: read('disabled-select'),
    output: read('output'),
    meter: read('meter'),
    progress: read('progress')
  });
})()
"#,
        )?;
        let computed: serde_json::Value = serde_json::from_str(&computed)?;

        for control in [
            "textInput",
            "checkbox",
            "radio",
            "range",
            "color",
            "disabledText",
            "textarea",
            "select",
            "disabledSelect",
        ] {
            assert_eq!(computed[control]["display"], "inline-block", "{control}");
            assert_eq!(computed[control]["appearance"], "auto", "{control}");
        }
        assert_eq!(computed["textInput"]["fontFamily"], "Arial, sans-serif");
        let control_font_size = computed["textInput"]["fontSize"]
            .as_str()
            .expect("computed control font-size")
            .trim_end_matches("px")
            .parse::<f32>()?;
        assert!((control_font_size - 13.3333).abs() <= 0.01);
        assert_eq!(computed["textInput"]["boxSizing"], "content-box");
        assert_eq!(computed["textInput"]["padding"], "1px 2px");
        assert_eq!(computed["textInput"]["borderTopWidth"], "2px");
        assert_eq!(computed["textInput"]["borderTopStyle"], "inset");
        assert_eq!(
            computed["textInput"]["borderTopColor"],
            "rgb(118, 118, 118)"
        );
        assert_eq!(
            computed["textInput"]["backgroundColor"],
            "rgb(255, 255, 255)"
        );
        assert_eq!(computed["textInput"]["color"], "rgb(0, 0, 0)");
        assert_eq!(computed["textInput"]["cursor"], "text");
        assert_eq!(computed["textInput"]["overflow"], "clip");
        assert_eq!(computed["textInput"]["overflowClipMargin"], "0px");
        assert_eq!(computed["textInput"]["textAlign"], "start");

        assert_eq!(computed["checkbox"]["boxSizing"], "border-box");
        assert_eq!(computed["checkbox"]["margin"], "3px 3px 3px 4px");
        assert_eq!(computed["checkbox"]["padding"], "0px");
        assert_eq!(computed["checkbox"]["borderTopWidth"], "0px");
        assert_eq!(computed["checkbox"]["backgroundColor"], "rgba(0, 0, 0, 0)");
        assert_eq!(computed["checkbox"]["cursor"], "default");
        assert_eq!(computed["radio"]["boxSizing"], "border-box");
        assert_eq!(computed["radio"]["margin"], "3px 3px 0px 5px");

        assert_eq!(computed["range"]["margin"], "2px");
        assert_eq!(computed["range"]["padding"], "0px");
        assert_eq!(computed["range"]["borderTopWidth"], "0px");
        assert_eq!(computed["range"]["cursor"], "default");
        assert_eq!(computed["range"]["overflow"], "visible");

        assert_eq!(computed["color"]["boxSizing"], "border-box");
        assert_eq!(computed["color"]["width"], "50px");
        assert_eq!(computed["color"]["height"], "27px");
        assert_eq!(computed["color"]["padding"], "1px 2px");
        assert_eq!(computed["color"]["borderTopWidth"], "1px");

        assert_eq!(computed["disabledText"]["cursor"], "default");
        assert_eq!(
            computed["disabledText"]["backgroundColor"],
            "rgba(239, 239, 239, 0.3)"
        );
        assert_eq!(
            computed["disabledText"]["borderTopColor"],
            "rgba(118, 118, 118, 0.3)"
        );
        assert_eq!(computed["disabledText"]["color"], "rgb(84, 84, 84)");

        assert_eq!(computed["textarea"]["fontFamily"], "monospace");
        assert_eq!(computed["textarea"]["padding"], "2px");
        assert_eq!(computed["textarea"]["borderTopWidth"], "1px");
        assert_eq!(computed["textarea"]["borderTopStyle"], "solid");
        assert_eq!(computed["textarea"]["whiteSpace"], "pre-wrap");
        assert_eq!(computed["textarea"]["overflow"], "auto");
        assert_eq!(computed["textarea"]["overflowWrap"], "break-word");

        assert_eq!(computed["select"]["boxSizing"], "border-box");
        assert_eq!(computed["select"]["borderTopWidth"], "1px");
        assert_eq!(computed["select"]["borderTopStyle"], "solid");
        assert_eq!(computed["select"]["whiteSpace"], "pre");
        assert_eq!(computed["select"]["cursor"], "default");
        assert_eq!(computed["disabledSelect"]["opacity"], "0.7");
        assert_eq!(
            computed["disabledSelect"]["borderTopColor"],
            "rgba(118, 118, 118, 0.3)"
        );
        assert_eq!(computed["disabledSelect"]["color"], "rgb(109, 109, 109)");

        assert_eq!(computed["output"]["display"], "inline");
        assert_eq!(computed["meter"]["display"], "inline-block");
        assert_eq!(computed["meter"]["boxSizing"], "border-box");
        assert_eq!(computed["meter"]["width"], "80px");
        assert_eq!(computed["meter"]["height"], "16px");
        assert_eq!(computed["progress"]["display"], "inline-block");
        assert_eq!(computed["progress"]["boxSizing"], "border-box");
        assert_eq!(computed["progress"]["width"], "160px");
        assert_eq!(computed["progress"]["height"], "16px");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("form-control UA stylesheet fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn button_ua_defaults_and_flow_content_alignment_match_chromium() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/button-ua-layout.html")?,
        );
        let font = base64::engine::general_purpose::STANDARD.encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.ttf"
        )));
        let css = format!(
            r#"
@font-face{{font-family:MoliAhem;src:url(data:font/ttf;base64,{font}) format('truetype')}}
html,body{{margin:0;padding:0}}
.control{{display:block;width:108px;height:44px;padding:0;border:0;font-family:MoliAhem;font-size:20px;line-height:20px;font-weight:400}}
#button{{background:rgb(1,2,3);color:rgb(11,12,13)}}
#input{{background:rgb(4,5,6);color:rgb(21,22,23)}}
#defaults,#disabled{{visibility:hidden}}
"#
        );
        page_vm.vm_mut().eval(&format!(
            "document.head.innerHTML='<style id=fixture></style>';document.getElementById('fixture').textContent={};document.body.innerHTML={};'installed'",
            serde_json::to_string(&css)?,
            serde_json::to_string(
                "<button id=button class=control>BBBB</button><input id=input class=control type=submit value=BBBB><button id=defaults>Default</button><button id=disabled disabled>Disabled</button>"
            )?,
        ))?;

        let computed = page_vm.vm_mut().eval(
            r#"
(() => {
  const read = id => {
    const style = getComputedStyle(document.getElementById(id));
    return {
      display: style.display,
      boxSizing: style.boxSizing,
      textAlign: style.textAlign,
      appearance: style.appearance,
      margin: style.margin,
      padding: style.padding,
      borderTopWidth: style.borderTopWidth,
      borderTopStyle: style.borderTopStyle,
      backgroundColor: style.backgroundColor,
      borderTopColor: style.borderTopColor,
      color: style.color,
      cursor: style.cursor,
      overflow: style.overflow,
      whiteSpace: style.whiteSpace,
      userSelect: style.userSelect,
      fontFamily: style.fontFamily,
      fontSize: style.fontSize,
      fontWeight: style.fontWeight,
      lineHeight: style.lineHeight
    };
  };
  return JSON.stringify({
    button: read('button'),
    input: read('input'),
    defaults: read('defaults'),
    disabled: read('disabled')
  });
})()
"#,
        )?;
        let computed: serde_json::Value = serde_json::from_str(&computed)?;
        assert_eq!(computed["button"]["display"], "block");
        assert_eq!(computed["button"]["boxSizing"], "border-box");
        assert_eq!(computed["button"]["textAlign"], "center");
        assert_eq!(computed["button"]["overflow"], "visible");
        assert_eq!(computed["button"]["whiteSpace"], "normal");
        assert_eq!(computed["input"]["display"], "block");
        assert_eq!(computed["input"]["boxSizing"], "border-box");
        assert_eq!(computed["input"]["textAlign"], "center");
        assert_eq!(computed["input"]["overflow"], "clip");
        assert_eq!(computed["input"]["whiteSpace"], "pre");
        assert_eq!(computed["input"]["userSelect"], "none");
        assert_eq!(computed["defaults"]["display"], "inline-block");
        assert_eq!(computed["defaults"]["boxSizing"], "border-box");
        assert_eq!(computed["defaults"]["textAlign"], "center");
        assert_eq!(computed["defaults"]["appearance"], "auto");
        assert_eq!(computed["defaults"]["margin"], "0px");
        assert_eq!(computed["defaults"]["padding"], "1px 6px");
        assert_eq!(computed["defaults"]["borderTopWidth"], "2px");
        assert_eq!(computed["defaults"]["borderTopStyle"], "outset");
        assert_eq!(computed["defaults"]["cursor"], "default");
        assert_eq!(computed["defaults"]["fontFamily"], "Arial, sans-serif");
        let default_font_size = computed["defaults"]["fontSize"]
            .as_str()
            .expect("computed font-size string")
            .trim_end_matches("px")
            .parse::<f32>()?;
        assert!((default_font_size - 13.3333).abs() <= 0.01);
        assert_eq!(computed["defaults"]["fontWeight"], "400");
        assert_eq!(computed["defaults"]["lineHeight"], "normal");
        assert_eq!(
            computed["disabled"]["backgroundColor"],
            "rgba(239, 239, 239, 0.3)"
        );
        assert_eq!(
            computed["disabled"]["borderTopColor"],
            "rgba(118, 118, 118, 0.3)"
        );
        assert_eq!(computed["disabled"]["color"], "rgba(16, 16, 16, 0.3)");

        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(180, 120, 1.0))?
            .ok_or_else(|| anyhow::anyhow!("button fixture lost its layout root"))?;
        let rgb = |red: u8, green: u8, blue: u8| {
            moli_layout::PaintColor::new(
                f32::from(red) / 255.0,
                f32::from(green) / 255.0,
                f32::from(blue) / 255.0,
                1.0,
            )
        };
        let glyphs = |color| {
            snapshot
                .fragments
                .iter()
                .filter_map(|fragment| match fragment {
                    moli_layout::PaintFragment::GlyphRun(run) if run.color == color => {
                        Some(run.glyphs_in_surface())
                    }
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>()
        };
        let assert_label = |label: &str,
                            actual: &[moli_layout::PaintGlyph],
                            expected_y: f32| {
            assert_eq!(actual.len(), 4, "{label}: {actual:?}");
            for (index, glyph) in actual.iter().enumerate() {
                let expected_x = 30.0 + index as f32 * 12.0;
                assert!(
                    (glyph.x - expected_x).abs() <= 0.05
                        && (glyph.y - expected_y).abs() <= 0.05,
                    "{label}[{index}]: actual={glyph:?}, expected=({expected_x}, {expected_y})"
                );
            }
        };
        assert_label("button label", &glyphs(rgb(11, 12, 13)), 28.0);
        assert_label("input label", &glyphs(rgb(21, 22, 23)), 72.0);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("button UA/layout fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn color_emoji_web_font_rasterizes_cbdt_png() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/color-emoji.html")?,
        );
        let color_emoji = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/noto-color-emoji-cbdt-subset.ttf.b64"
        ))
        .split_ascii_whitespace()
        .collect::<String>();
        let css = format!(
            r#"
@font-face{{font-family:MoliColorEmoji;src:url(data:font/ttf;base64,{color_emoji}) format('truetype')}}
html,body{{margin:0;padding:0;background:white}}
#emoji{{font-family:MoliColorEmoji;font-size:64px;line-height:80px;color:rgb(1,2,3);font-synthesis:none}}
"#
        );
        page_vm.vm_mut().eval(&format!(
            "document.head.innerHTML='<style id=fixture></style>';document.getElementById('fixture').textContent={};document.body.innerHTML={};'installed'",
            serde_json::to_string(&css)?,
            serde_json::to_string("<div id=emoji>®️⁉️8️⃣</div>")?,
        ))?;

        page_vm
            .vm_mut()
            .prime_document_lifecycle_and_publish_stylesheets();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(240, 100, 1.0))?
            .ok_or_else(|| anyhow::anyhow!("color emoji fixture lost its layout root"))?;
        let decoded_font = base64::engine::general_purpose::STANDARD.decode(&color_emoji)?;
        assert!(
            snapshot
                .fonts
                .iter()
                .any(|font| font.font.data.as_ref() == decoded_font),
            "the emoji run must retain the downloaded CBDT font in the owned snapshot"
        );

        let image = moli_paint::raster_snapshot(&snapshot)?;
        let saturated_pixels = image
            .rgba
            .as_chunks::<4>().0.iter()
            .filter(|pixel| {
                let [red, green, blue, alpha] = **pixel;
                let max = red.max(green).max(blue);
                let min = red.min(green).min(blue);
                alpha > 0 && max > 100 && max.saturating_sub(min) > 40
            })
            .count();
        assert!(
            saturated_pixels > 50,
            "CBDT glyphs must retain their embedded colors instead of using the near-black CSS text color; saturated_pixels={saturated_pixels}"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("color emoji fixture should shape and rasterize");
}

#[tokio::test(flavor = "current_thread")]
async fn layout_demand_matches_the_fixed_font_inline_corpus() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::FONT,
        );
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/layout-inline-corpus.html")?,
        );
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let latin = encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem.ttf"
        )));
        let hebrew_emoji = encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-hebrew-emoji.ttf"
        )));
        let cjk = encode(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-cjk.ttf"
        )));
        let fixed_css = format!(
            r#"
@font-face{{font-family:MoliAhem;src:url(data:font/ttf;base64,{latin}) format('truetype')}}
@font-face{{font-family:MoliHebrewEmoji;src:url(data:font/ttf;base64,{hebrew_emoji}) format('truetype')}}
@font-face{{font-family:MoliCJK;src:url(data:font/ttf;base64,{cjk}) format('truetype')}}
html,body{{margin:0;padding:0}}
.fixed{{font-family:MoliAhem,MoliHebrewEmoji,MoliCJK;font-size:20px;line-height:20px}}
"#
        );
        let render = |page_vm: &mut PageVm,
                      case_css: &str,
                      body: &str|
         -> anyhow::Result<moli_layout::PaintSnapshot> {
            page_vm.vm_mut().eval(&format!(
                "document.documentElement.lang='en';document.head.innerHTML='<style id=fixture></style>';document.getElementById('fixture').textContent={};document.body.innerHTML={};'installed'",
                serde_json::to_string(&(fixed_css.clone() + case_css))?,
                serde_json::to_string(body)?,
            ))?;
            page_vm
                .vm_mut()
                .prime_document_lifecycle_and_publish_stylesheets();
            page_vm
                .vm_mut()
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(180, 200, 1.0))?
                .ok_or_else(|| anyhow::anyhow!("inline fixture lost its layout root"))
        };
        let shared = render(
            &mut page_vm,
            r#"
#stream{width:80px}
#stream::before{content:'X';color:rgb(1,2,3)}
#a{color:rgb(11,12,13)}
#nested{color:rgb(21,22,23);margin:0 2px;padding:0 3px;border-left:1px solid;border-right:1px solid;background:rgb(4,5,6)}
#c{color:rgb(31,32,33)}#d{color:rgb(41,42,43)}#e{color:rgb(51,52,53)}
#trailing{color:rgb(61,62,63)}#after-trailing{width:10px;height:5px;background:rgb(71,72,73)}
"#,
            r#"<div id=stream class=fixed><span id=a>A</span><span id=nested>B</span><span id=c>C</span><br><span id=d>D</span><span id=e>E</span></div><div id=trailing class=fixed>A<br></div><div id=after-trailing></div>"#,
        )?;
        let whitespace = render(
            &mut page_vm,
            r#"
#collapse{width:60px}#upper{text-transform:uppercase;color:rgb(11,12,13)}
#ca{color:rgb(21,22,23)}#cb{color:rgb(31,32,33)}
#cjk{width:41px;font-family:MoliCJK,MoliHebrewEmoji;color:rgb(41,42,43)}
#preserve{white-space-collapse:preserve-breaks;width:60px;color:rgb(51,52,53)}
#breakspaces{white-space-collapse:break-spaces;width:36px;color:rgb(61,62,63)}
#nowrap{white-space:nowrap;width:24px;color:rgb(71,72,73)}
"#,
            "<div id=collapse class=fixed><span id=ca>A</span>  <span id=upper>ab</span>   <span id=cb>B</span></div><div id=cjk class=fixed>中\n文😀</div><div id=preserve class=fixed>A   B\nC</div><div id=breakspaces class=fixed>A   B</div><div id=nowrap class=fixed>ABC</div>",
        )?;
        let bidi = render(
            &mut page_vm,
            r#"
#bidi{direction:rtl;width:120px}#hebrew{font-family:MoliHebrewEmoji;color:rgb(11,12,13)}
#latin{direction:ltr;unicode-bidi:isolate;color:rgb(21,22,23)}
#emoji{font-family:MoliHebrewEmoji;color:rgb(31,32,33)}
#spacing{width:120px;letter-spacing:2px;word-spacing:4px;text-indent:12px;font-weight:625;font-stretch:87.5%;font-style:italic;color:rgb(41,42,43)}
"#,
            "<div id=bidi class=fixed><span id=hebrew>אב</span><span id=latin>AB</span><span id=emoji>😀</span></div><div id=spacing class=fixed>A A</div>",
        )?;
        let vertical = render(
            &mut page_vm,
            r#"
#align{width:140px}.atomic{display:inline-block}
#top{width:10px;height:30px;vertical-align:top;background:rgb(41,42,43)}
#bottom{width:10px;height:10px;vertical-align:bottom;background:rgb(51,52,53)}
#middle{width:10px;height:8px;vertical-align:middle;background:rgb(61,62,63)}
#raised{vertical-align:10px;color:rgb(71,72,73);background:rgb(1,2,3)}
#after{width:10px;height:5px;background:rgb(81,82,83)}
"#,
            "<div id=align class=fixed><span id=strut>A</span><span id=top class=atomic></span><span id=bottom class=atomic></span><span id=middle class=atomic></span><span id=raised>R</span></div><div id=after></div>",
        )?;
        let continuation = render(
            &mut page_vm,
            r#"#wrap-root{width:40px;word-break:break-all}#wrap{padding:0 1px;border-left:1px solid;border-right:1px solid;background:rgb(91,92,93);color:rgb(101,102,103)}"#,
            "<div id=wrap-root class=fixed><span id=wrap>ABCDE</span></div>",
        )?;
        let preserved_break_baseline = render(
            &mut page_vm,
            r#"
#baseline-wrapper{width:200px;font-size:0;line-height:0;background:rgb(111,112,113)}
#baseline-text,#baseline-break{display:inline-block;width:100px;height:200px}
#baseline-text{background:rgb(121,122,123)}
#baseline-break{white-space:pre;background:rgb(131,132,133)}
"#,
            "<div id=baseline-wrapper><div id=baseline-text>text</div><div id=baseline-break>\n</div></div>",
        )?;
        let rgb = |red: u8, green: u8, blue: u8| {
            moli_layout::PaintColor::new(
                f32::from(red) / 255.0,
                f32::from(green) / 255.0,
                f32::from(blue) / 255.0,
                1.0,
            )
        };
        let glyph_runs =
            |snapshot: &moli_layout::PaintSnapshot,
             color: moli_layout::PaintColor| {
                snapshot
                    .fragments
                    .iter()
                    .filter_map(|fragment| match fragment {
                        moli_layout::PaintFragment::GlyphRun(run)
                            if run.color == color =>
                        {
                            Some(run.clone())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
        let glyphs =
            |snapshot: &moli_layout::PaintSnapshot,
             color: moli_layout::PaintColor| {
                glyph_runs(snapshot, color)
                    .into_iter()
                    .flat_map(|run| run.glyphs_in_surface())
                    .collect::<Vec<_>>()
            };
        let solid_rects =
            |snapshot: &moli_layout::PaintSnapshot,
             color: moli_layout::PaintColor| {
                snapshot
                    .fragments
                    .iter()
                    .filter_map(|fragment| {
                        fragment
                            .solid_fill_in_surface()
                            .filter(|(_, actual)| *actual == color)
                            .map(|(rect, _)| rect)
                    })
                    .collect::<Vec<_>>()
            };
        let assert_points = |label: &str,
                             actual: &[moli_layout::PaintGlyph],
                             expected: &[(f32, f32)]| {
            assert_eq!(actual.len(), expected.len(), "{label}: {actual:?}");
            for (index, (glyph, (x, y))) in actual.iter().zip(expected).enumerate() {
                assert!(
                    (glyph.x - x).abs() <= 0.05 && (glyph.y - y).abs() <= 0.05,
                    "{label}[{index}]: actual={glyph:?}, expected=({x}, {y})"
                );
            }
        };
        let assert_rects = |label: &str,
                            actual: &[moli_layout::PaintRect],
                            expected: &[(f32, f32, f32, f32)]| {
            assert_eq!(actual.len(), expected.len(), "{label}: {actual:?}");
            for (index, (rect, (x, y, width, height))) in
                actual.iter().zip(expected).enumerate()
            {
                assert!(
                    (rect.x - x).abs() <= 0.05
                        && (rect.y - y).abs() <= 0.05
                        && (rect.width - width).abs() <= 0.05
                        && (rect.height - height).abs() <= 0.05,
                    "{label}[{index}]: actual={rect:?}, expected=({x}, {y}, {width}, {height})"
                );
            }
        };
        assert_rects(
            "shared nested inline fragment",
            &solid_rects(&shared, rgb(4, 5, 6)),
            &[(26.0, 0.0, 20.0, 20.0)],
        );
        for (label, color, expected) in [
            ("pseudo", rgb(1, 2, 3), vec![(0.0, 16.0)]),
            ("first span", rgb(11, 12, 13), vec![(12.0, 16.0)]),
            ("nested span", rgb(21, 22, 23), vec![(30.0, 16.0)]),
            ("third span", rgb(31, 32, 33), vec![(48.0, 16.0)]),
            ("post-br first", rgb(41, 42, 43), vec![(0.0, 36.0)]),
            ("post-br second", rgb(51, 52, 53), vec![(12.0, 36.0)]),
        ] {
            assert_points(label, &glyphs(&shared, color), &expected);
        }
        assert_points(
            "trailing br keeps exactly one line box",
            &glyphs(&shared, rgb(61, 62, 63)),
            &[(0.0, 56.0)],
        );
        assert_rects(
            "block following trailing br",
            &solid_rects(&shared, rgb(71, 72, 73)),
            &[(0.0, 60.0, 10.0, 5.0)],
        );

        assert_points(
            "collapsed and transformed text",
            &[
                glyphs(&whitespace, rgb(21, 22, 23))[0],
                glyphs(&whitespace, rgb(11, 12, 13))[0],
                glyphs(&whitespace, rgb(11, 12, 13))[1],
                glyphs(&whitespace, rgb(31, 32, 33))[0],
            ],
            &[(0.0, 16.0), (24.0, 16.0), (36.0, 16.0), (0.0, 36.0)],
        );
        assert_points(
            "cjk segment break and emoji fallback",
            &glyphs(&whitespace, rgb(41, 42, 43)),
            &[(0.0, 58.0), (20.0, 58.0), (0.0, 78.0), (20.0, 78.0)],
        );
        assert_points(
            "preserve-breaks",
            &glyphs(&whitespace, rgb(51, 52, 53)),
            &[(0.0, 96.0), (12.0, 96.0), (24.0, 96.0), (0.0, 116.0)],
        );
        assert_points(
            "break-spaces",
            &glyphs(&whitespace, rgb(61, 62, 63)),
            &[
                (0.0, 136.0),
                (12.0, 136.0),
                (24.0, 136.0),
                (0.0, 156.0),
                (12.0, 156.0),
            ],
        );
        assert_points(
            "nowrap",
            &glyphs(&whitespace, rgb(71, 72, 73)),
            &[(0.0, 176.0), (12.0, 176.0), (24.0, 176.0)],
        );
        let cjk_runs = glyph_runs(&whitespace, rgb(41, 42, 43));
        assert_eq!(cjk_runs.len(), 3, "CJK and emoji must select separate faces");
        assert_eq!(
            whitespace.fonts[cjk_runs[0].font.index()]
                .font
                .data
                .as_ref(),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../moli-layout/tests/fixtures/moli-cjk.ttf"
            ))
        );
        assert_eq!(
            whitespace.fonts[cjk_runs[2].font.index()]
                .font
                .data
                .as_ref(),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../moli-layout/tests/fixtures/moli-hebrew-emoji.ttf"
            ))
        );

        assert_points(
            "rtl emoji",
            &glyphs(&bidi, rgb(31, 32, 33)),
            &[(50.218_75, 17.0)],
        );
        assert_points(
            "isolated latin run",
            &glyphs(&bidi, rgb(21, 22, 23)),
            &[(71.068_36, 17.0), (83.068_36, 17.0)],
        );
        assert_points(
            "visual hebrew run",
            &glyphs(&bidi, rgb(11, 12, 13)),
            &[(95.068_36, 17.0), (106.630_86, 17.0)],
        );
        let spacing_runs = glyph_runs(&bidi, rgb(41, 42, 43));
        assert_eq!(spacing_runs.len(), 1, "spacing fixture must remain one line");
        assert_points(
            "indent letter and word spacing",
            &spacing_runs[0].glyphs_in_surface(),
            &[(12.0, 37.0), (26.0, 37.0), (44.0, 37.0)],
        );
        assert!(
            spacing_runs[0]
                .glyph_skew_radians
                .is_some_and(|skew| (skew - 0.244_346_1).abs() <= 0.000_1),
            "font-style synthesis must survive snapshot projection: {spacing_runs:?}"
        );

        for (label, color, expected) in [
            ("raised inline background", rgb(1, 2, 3), (42.0, 0.0, 12.0, 20.0)),
            ("top atomic", rgb(41, 42, 43), (12.0, 0.0, 10.0, 30.0)),
            ("bottom atomic", rgb(51, 52, 53), (22.0, 20.0, 10.0, 10.0)),
            ("middle atomic", rgb(61, 62, 63), (32.0, 14.0, 10.0, 8.0)),
            ("following block", rgb(81, 82, 83), (0.0, 30.0, 10.0, 5.0)),
        ] {
            assert_rects(label, &solid_rects(&vertical, color), &[expected]);
        }
        assert_points(
            "baseline strut",
            &glyphs(&vertical, moli_layout::PaintColor::BLACK),
            &[(0.0, 26.0)],
        );
        assert_points(
            "raised baseline shift",
            &glyphs(&vertical, rgb(71, 72, 73)),
            &[(42.0, 16.0)],
        );

        assert_rects(
            "inline continuation backgrounds",
            &solid_rects(&continuation, rgb(91, 92, 93)),
            &[(0.0, 0.0, 38.0, 20.0), (0.0, 20.0, 26.0, 20.0)],
        );
        let continuation_borders = continuation
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                moli_layout::PaintFragment::Border { rect, widths, .. } => {
                    Some((*rect, *widths))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(continuation_borders.len(), 2);
        assert_eq!(continuation_borders[0].1.left, 1.0);
        assert_eq!(continuation_borders[0].1.right, 0.0);
        assert_eq!(continuation_borders[1].1.left, 0.0);
        assert_eq!(continuation_borders[1].1.right, 1.0);
        assert_points(
            "inline continuation glyphs",
            &glyphs(&continuation, rgb(101, 102, 103)),
            &[
                (2.0, 16.0),
                (14.0, 16.0),
                (26.0, 16.0),
                (0.0, 36.0),
                (12.0, 36.0),
            ],
        );
        assert_rects(
            "zero-sized text inline-block baseline",
            &solid_rects(&preserved_break_baseline, rgb(121, 122, 123)),
            &[(0.0, 0.0, 100.0, 200.0)],
        );
        assert_rects(
            "preserved-break inline-block baseline",
            &solid_rects(&preserved_break_baseline, rgb(131, 132, 133)),
            &[(100.0, 0.0, 100.0, 200.0)],
        );
        assert_eq!(
            page_vm.vm_mut().document_web_font_counts_for_test(),
            (3, 3, 3),
            "repeated one-shot mutation/layout demands must retain exactly the current faces"
        );

        assert!(
            shared.fonts.iter().any(|resource| {
                resource.font.data.as_ref()
                    == include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../moli-layout/tests/fixtures/moli-ahem.ttf"
                    ))
                    .as_slice()
            }),
            "snapshot must own the selected fixed Latin face"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("fixed-font inline corpus should run");
}

#[tokio::test(flavor = "current_thread")]
async fn nowrap_keeps_a_rank_and_its_label_together_after_inline_boxes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/nowrap.html")?,
        );
        page.vm_mut().set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        page.vm_mut().eval(r#"
            document.head.innerHTML = `<style>
              body { margin:0; font:16px/32px monospace }
              .row { width:110px; white-space:nowrap; overflow:hidden }
              .index { display:inline-block; width:24px }
              i { display:inline-block; width:65px; height:8px }
            </style>`;
            document.body.innerHTML = `<div class=row id=ranked><span class=index>5</span><span id=labelText>long search result</span></div>
              <div class=row id=boxes><i></i><i></i><i></i></div>
              <div class=row id=forced><span class=index>5</span>A<br>B</div>`;
            'installed'
        "#)?;
        page.vm_mut().prime_document_lifecycle_and_publish_stylesheets();
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval(r#"
            const range = document.createRange();
            range.selectNodeContents(labelText);
            JSON.stringify([ranked.scrollHeight, ranked.scrollWidth > ranked.clientWidth,
                range.getClientRects().length, range.getBoundingClientRect().left,
                range.getBoundingClientRect().right > ranked.clientWidth,
                boxes.scrollWidth, boxes.scrollHeight, forced.scrollHeight])
        "#)?, "[32,true,1,24,true,195,32,64]");
        page.vm_mut().eval("labelText.style.whiteSpace='normal'")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval("String(ranked.scrollHeight > 32)")?, "true");
        Ok::<_, anyhow::Error>(())
    }).await.expect("leading boxes must not create a soft break in nowrap text");
}
