use super::{
    clean_output,
    subprocess::{PROCESS_WATCHDOG, run_command_with_process_timeout},
    timing::TIMEOUT_MS,
};
use anyhow::{Context, Result, ensure};
use axum::{Router, http::StatusCode, response::Html, routing::get};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{process::Command, time::Duration};
use tokio::net::TcpListener;

const VISUAL_EXPORT_STYLE: &str = "<!doctype html><style>body{margin:0;background:white} \
    .tile{display:block;width:12px;height:12px}</style>";

fn run_visual_export(url: &str, dump: &str) -> Result<Vec<u8>> {
    run_visual_export_with_args(url, dump, &["--layout", "--image", "--wait", "load"])
}

fn run_visual_export_with_args(url: &str, dump: &str, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    command
        .args([
            "fetch",
            "--http-no-proxy",
            "*",
            "--timeout",
            "60000",
            "--http-timeout",
            "60000",
            "--dump",
            dump,
        ])
        .args(args)
        .arg(url);
    let output = run_command_with_process_timeout(command, Duration::from_secs(15))
        .with_context(|| format!("{dump} failed to complete for {url}"))?;
    ensure!(
        output.status.success(),
        "{dump} failed: {}",
        clean_output(&output.stderr),
    );
    Ok(output.stdout)
}

const RED_SWATCH: &str = "iVBORw0KGgoAAAANSUhEUgAAAAwAAAAMCAIAAADZF8uwAAAAFUlEQVR4nGP4z8BAEBFWMapoABQBAPuQj3FCf3VbAAAAAElFTkSuQmCC";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_screenshots_paint_network_images_revealed_by_first_layout() -> Result<()> {
    let images = TcpListener::bind("127.0.0.1:0").await?;
    let cdn = format!("http://{}", images.local_addr()?);
    let pixels = Router::new().route(
        "/tile.png",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(40)).await;
            (
                [("content-type", "image/png")],
                STANDARD.decode(RED_SWATCH).unwrap(),
            )
        }),
    );
    let image_server = tokio::spawn(async move { axum::serve(images, pixels).await });

    let markup = format!(
        r#"{VISUAL_EXPORT_STYLE}
        <img class="tile" src="{cdn}/tile.png?eager">
        <img class="tile" loading="lazy" src="{cdn}/tile.png?lazy">
        <img class="tile" id="cover" data-src="{cdn}/tile.png?observed"
             src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7">
        <script>
        const cover = document.getElementById("cover");
        new IntersectionObserver(([entry], observer) => {{
            if (!entry.isIntersecting) return;
            observer.disconnect();
            cover.src = cover.dataset.src;
        }}).observe(cover);
        setInterval(() => {{}}, 100);
        </script>"#
    );
    let pages = Router::new()
        .route("/", get(move || async { Html(markup) }))
        .route("/control", get(|| async {
            Html(format!(r#"{VISUAL_EXPORT_STYLE}<div style="width:12px;height:36px;background:red"></div>"#))
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, pages).await });
    for (layout, dump, resources) in [
        ("--layout", "screenshot", "--image"),
        ("--realtime", "screenshot_full", "--resource"),
    ] {
        let args = [layout, resources, "--viewport", "60x60"];
        let expected = run_visual_export_with_args(&format!("{url}/control"), dump, &args)?;
        let actual = run_visual_export_with_args(&url, dump, &args)?;
        assert!(
            actual == expected,
            "{layout} {dump} must paint all three images"
        );
    }
    // A user-supplied predicate must be able to observe the real URL
    // before capture. The placeholder is already complete and 1x1.
    let args = ["--layout", "--image", "--viewport", "60x60"];
    let expected = run_visual_export_with_args(&format!("{url}/control"), "screenshot", &args)?;
    let mut args = args.to_vec();
    args.extend([
        "--wait-script",
        "document.getElementById('cover').naturalWidth === 12",
    ]);
    assert!(run_visual_export_with_args(&url, "screenshot", &args)? == expected);
    server.abort();
    image_server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_inline_svg_image_paints_the_ready_resource_with_aspect_ratio() -> Result<()> {
    let png = STANDARD.decode(RED_SWATCH)?;
    let app = Router::new()
        .route("/", get(|| async {
            Html(format!(r#"{VISUAL_EXPORT_STYLE}<svg width="48" height="24" style="display:block">
                <image href="/swatch.svg" x="0" width="24" height="24"/>
                <image href="/swatch.png" x="24" width="24" height="24"/>
            </svg>"#))
        }))
        .route("/control", get(|| async {
            Html(format!(r#"{VISUAL_EXPORT_STYLE}<svg width="48" height="24" style="display:block">
                <rect x="0" y="6" width="24" height="12" fill="blue"/>
                <rect x="24" width="24" height="24" fill="red"/>
            </svg>"#))
        }))
        .route("/swatch.svg", get(|| async {
            ([("content-type", "image/svg+xml")],
             r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="6"><rect width="12" height="6" fill="blue"/></svg>"#)
        }))
        .route("/swatch.png", get(move || {
             let png = png.clone();
             async move { ([("content-type", "image/png")], png) }
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let actual = run_visual_export(&base_url, "screenshot")?;
    let expected = run_visual_export(&format!("{base_url}/control"), "screenshot")?;
    assert!(
        actual == expected,
        "ready SVG and raster image resources should paint at the used SVG size"
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_svg_images_resolve_the_viewport_for_each_consumer() -> Result<()> {
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}
                    <div style="display:flex;height:40px;align-items:start">
                        <img id="small" src="/tile.svg" width="20" height="20">
                        <img src="/tile.svg" width="40" height="40">
                    </div>
                    <div style="width:80px;height:40px;background:url('/tile.svg') repeat-x;background-size:40px 40px"></div>
                    <svg width="20" height="20" style="display:none">
                        <image id="nested" href="/tile.svg" width="20" height="20"/>
                    </svg>
                    <img id="density" style="display:none" srcset="/tile.svg 2x">
                    <img id="vector" style="display:none" srcset="/vector.svg 2x">"#
                ))
            }),
        )
        .route(
            "/control",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}<svg width="80" height="80" style="display:block">
                    <rect width="8" height="20" fill="red"/>
                    <rect x="20" width="16" height="40" fill="lime"/>
                    <rect y="40" width="16" height="40" fill="lime"/>
                    <rect x="40" y="40" width="16" height="40" fill="lime"/>
                    </svg>"#
                ))
            }),
        )
        .route(
            "/tile.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
                    <style>rect{fill:red}@media(min-width:40px){rect{fill:lime}}</style>
                    <rect width="8" height="100%"/>
                    </svg>"#,
                )
            }),
        )
        .route(
            "/vector.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
                    <style>rect{fill:red}@media(max-width:80px){rect{fill:lime}}</style>
                    <rect width="10" height="10"/>
                    </svg>"#,
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let actual = run_visual_export(&url, "screenshot")?;
    let expected = run_visual_export(&format!("{url}/control"), "screenshot")?;
    assert!(
        actual == expected,
        "SVG image and tile media queries should use their respective viewport sizes"
    );

    let samples = eval_external_svg_fixture(
        &url,
        r#"(async () => {
            const canvas = document.createElement('canvas');
            const ctx = canvas.getContext('2d');
            const sample = (source) => {
                ctx.clearRect(0, 0, canvas.width, canvas.height);
                ctx.drawImage(source, 0, 0);
                return [...ctx.getImageData(7, 0, 2, 1).data];
            };
            const htmlImage = document.getElementById('small');
            const svgImage = document.getElementById('nested');
            const bitmaps = await Promise.all([createImageBitmap(htmlImage), createImageBitmap(svgImage)]);
            return [htmlImage, svgImage, ...bitmaps].map(sample);
        })()"#,
    )?;
    let expected = [255, 0, 0, 255, 0, 0, 0, 0];
    assert_eq!(
        samples,
        serde_json::json!([expected, expected, expected, expected])
    );
    let sizes = eval_external_svg_fixture(
        &url,
        r#"(async () => {
            const canvas = new OffscreenCanvas(250, 180);
            const ctx = canvas.getContext('2d');
            const pixel = (x, y) => [...ctx.getImageData(x, y, 1, 1).data];
            const density = document.querySelector('#density');
            const vector = document.querySelector('#vector');
            ctx.drawImage(density, 0, 0);
            const densityEdge = [pixel(7, 0), pixel(8, 0)];
            ctx.drawImage(vector, 0, 0);
            const canvasEdge = [pixel(179, 20), pixel(180, 20)];
            const resized = await createImageBitmap(vector, {resizeWidth: 80, resizeHeight: 40});
            ctx.clearRect(0, 0, 250, 180);
            ctx.drawImage(resized, 0, 0);
            const bitmap = [resized.width, resized.height, pixel(19, 20), pixel(20, 20)];
            const missingSize = await createImageBitmap(vector, {resizeWidth: 80})
                .then(() => null, error => error.name);
            return [[density.naturalWidth, vector.naturalWidth], densityEdge, canvasEdge, bitmap, missingSize];
        })()"#,
    )?;
    assert_eq!(
        sizes,
        serde_json::json!([
            [10, 150],
            [[255, 0, 0, 255], [0, 0, 0, 0]],
            [[255, 0, 0, 255], [0, 0, 0, 0]],
            [80, 40, [0, 0, 0, 0], [0, 255, 0, 255]],
            "InvalidStateError",
        ]),
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_visual_exports_complete_with_pending_css_images() -> Result<()> {
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}<div class="tile" style="background:lime url('/pending.svg')"></div><img class="tile" src="/ready.svg" alt="">"#
                ))
            }),
        )
        .route(
            "/control",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}<div class="tile" style="background:lime"></div><div class="tile" style="background:red"></div>"#
                ))
            }),
        )
        .route(
            "/ready.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12" fill="red"/></svg>"#,
                )
            }),
        )
        // Hold the CSS image response open throughout the exports.
        .route("/pending.svg", get(std::future::pending::<StatusCode>));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    for dump in ["screenshot", "screenshot_full"] {
        let actual = run_visual_export(&format!("{base_url}/"), dump)?;
        let control = run_visual_export(&format!("{base_url}/control"), dump)?;
        assert!(
            actual == control,
            "{dump} should paint the loaded <img> and the pending CSS image's fallback color"
        );
    }
    assert_eq!(
        lopdf::Document::load_mem(&run_visual_export(&format!("{base_url}/"), "pdf")?)?
            .get_pages()
            .len(),
        1
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_visual_exports_paint_shared_ready_css_images_on_first_capture() -> Result<()> {
    let red_png = STANDARD.decode(RED_SWATCH)?;
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}<div class="tile" style="background:lime url('/ready.png')"></div><img class="tile" src="/ready.png" alt="">"#
                ))
            }),
        )
        .route(
            "/control",
            get(|| async {
                Html(format!(
                    r#"{VISUAL_EXPORT_STYLE}<div class="tile" style="background:red"></div><div class="tile" style="background:red"></div>"#
                ))
            }),
        )
        .route(
            "/ready.png",
            get(move || async move { ([("content-type", "image/png")], red_png) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    for dump in ["screenshot", "screenshot_full"] {
        let actual = run_visual_export(&format!("{base_url}/"), dump)?;
        let control = run_visual_export(&format!("{base_url}/control"), dump)?;
        assert!(
            actual == control,
            "{dump} should paint the same decoded PNG as a CSS background and an <img>"
        );
    }
    let pdf = lopdf::Document::load_mem(&run_visual_export(&format!("{base_url}/"), "pdf")?)?;
    let page = pdf.get_pages()[&1];
    let resources = pdf.get_dict_in_dict(pdf.get_dictionary(page)?, b"Resources")?;
    let xobjects = pdf.get_dict_in_dict(resources, b"XObject")?;
    let content = lopdf::content::Content::decode(&pdf.get_page_content(page))?;
    let mut image_draws = 0;
    for operation in content.operations.iter().filter(|op| op.operator == "Do") {
        let name = operation.operands[0].as_name()?;
        let stream = pdf.dereference(xobjects.get(name)?)?.1.as_stream()?;
        assert_eq!(stream.dict.get(b"Subtype")?.as_name()?, b"Image");
        let pixels = stream.decompressed_content()?;
        assert!(
            !pixels.is_empty() && pixels.chunks(3).all(|pixel| pixel == [255, 0, 0]),
            "PDF image should contain red pixels"
        );
        image_draws += 1;
    }
    assert_eq!(
        image_draws, 2,
        "PDF should draw both the background and <img>"
    );
    server.abort();
    Ok(())
}

fn run_layout(html: &str, expression: &str, fonts: bool) -> Result<Value> {
    let url = format!("data:text/html;base64,{}", STANDARD.encode(html));
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    command.args([
        "fetch",
        "--log-level",
        "error",
        "--http-no-proxy",
        "*",
        "--layout",
        "--timeout",
        TIMEOUT_MS,
        "--eval",
        expression,
    ]);
    if fonts {
        command.arg("--font");
    }
    command.arg(url);
    let output = run_command_with_process_timeout(command, PROCESS_WATCHDOG)
        .context("layout probe process failed")?;
    ensure!(
        output.status.success(),
        "layout probe exited with {}: stdout={} stderr={}",
        output.status,
        clean_output(&output.stdout),
        clean_output(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).context("layout probe must return JSON")
}

#[test]
fn extreme_svg_arc_layout_terminates_without_a_screenshot() -> Result<()> {
    // Publishing layout used to expand this one arc into millions of cubics,
    // then drain them with quadratic buffer shifts. The external process limit
    // also bounds the test if the CLI's readiness timeout cannot interrupt it.
    for doctype in ["<!doctype html>", ""] {
        let control = run_layout(
            &format!("{doctype}<svg width=300 height=300></svg>"),
            "document.body.offsetHeight",
            false,
        )?;
        let value = run_layout(
            &format!(
                "{doctype}<svg width=300 height=300><path d=\"M0 0 A 743 -417 0 1 1 7 1e38\"/></svg>"
            ),
            "({bodyHeight:document.body.offsetHeight,svgHeight:document.querySelector('svg').getBoundingClientRect().height})",
            false,
        )?;
        assert_eq!(value["bodyHeight"], control, "{doctype}");
        assert_eq!(value["svgHeight"], 300);
    }
    Ok(())
}

#[test]
fn fractional_grid_track_limits_terminate_with_a_finite_item_width() -> Result<()> {
    // This formerly loops in track growth even after the CLI's own timeout.
    // The subprocess deadline also bounds this regression if the loop returns.
    let html = r#"<!doctype html><style>
        body { margin: 0 }
        .grid { display: grid; width: 1000px; height: 100px;
            grid-template-columns: minmax(6.879453%, 20.244017%) }
        </style><div class="grid"><div id="item">test</div></div>"#;
    let value = run_layout(
        html,
        "document.querySelector('#item').getBoundingClientRect().width",
        false,
    )?;
    let width = value.as_f64().context("item width must be a number")?;
    assert!((width - 202.44017).abs() < 0.05, "{width}");
    Ok(())
}

#[test]
fn overflowing_svg_filter_region_keeps_layout_process_alive() -> Result<()> {
    // MOL-599: finite filter attributes overflowed during object-bbox mapping,
    // aborting the process inside tiny-skia even without a screenshot request.
    let expression = "JSON.stringify([document.body.offsetHeight, document.querySelector('svg').getBoundingClientRect().width, document.querySelector('svg').getBoundingClientRect().height])";
    let control = run_layout(
        r#"<!doctype html><svg width="300" height="300"></svg>"#,
        expression,
        false,
    )?;
    let value = run_layout(
        r##"<!doctype html><svg width="300" height="300"><defs><filter id="f" x="-736" width="784"><feGaussianBlur stdDeviation="1"/></filter></defs><rect width="1e38" height="100" filter="url(#f)"/></svg>"##,
        expression,
        false,
    )?;
    assert_eq!(
        value, control,
        "filter overflow must preserve the SVG viewport"
    );
    assert_eq!(value[1], 300);
    assert_eq!(value[2], 300);
    Ok(())
}

#[test]
fn layout_probe_drains_large_evaluation_results_before_waiting_for_exit() -> Result<()> {
    const PAYLOAD_SIZE: usize = 256 * 1024;
    let expression = format!(
        "JSON.stringify({{width:document.querySelector('#item').getBoundingClientRect().width,payload:'x'.repeat({PAYLOAD_SIZE})}})"
    );
    let value = run_layout(
        "<!doctype html><div id='item' style='width:123px'></div>",
        &expression,
        false,
    )?;
    assert_eq!(value["width"], 123);
    assert_eq!(value["payload"], "x".repeat(PAYLOAD_SIZE));
    Ok(())
}

#[test]
fn layout_probe_drains_large_script_errors_before_reporting_exit_failure() {
    let error = run_layout(
        "<!doctype html><p>probe</p>",
        "throw new Error('layout-stderr-marker:' + 'x'.repeat(256 * 1024))",
        false,
    )
    .expect_err("the script error must fail the probe");
    let message = format!("{error:#}");
    assert!(message.contains("layout probe exited with"));
    assert!(message.contains("layout-stderr-marker:"));
}

fn probe_font_document(body: &str) -> String {
    let font = STANDARD.encode(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem.woff2"
    )));
    format!(
        "<!doctype html><style>@font-face{{font-family:Probe;src:url(data:font/woff2;base64,{font})}}body{{margin:0;font:20px/20px Probe}}</style>{body}"
    )
}

const GEOMETRY: &str = r#"(async () => {
    await document.fonts.ready;
    return Object.fromEntries([...document.querySelectorAll('[id]')].map(element => {
        const rect = element.getBoundingClientRect();
        return [element.id, {x: rect.x, width: rect.width, height: rect.height}];
    }));
})()"#;

fn assert_dimension(value: &Value, id: &str, dimension: &str, expected: f64) {
    let actual = value[id][dimension]
        .as_f64()
        .expect("dimension must be numeric");
    assert!(
        (actual - expected).abs() < 0.05,
        "{id}.{dimension}: {actual} != {expected}"
    );
}

#[test]
fn auto_grid_tracks_honor_intrinsic_item_minima_before_measuring_row_height() -> Result<()> {
    let mut body = String::new();
    for keyword in ["min-content", "max-content"] {
        for width in ["auto", "0px", "50px"] {
            let key = format!("{keyword}-{width}");
            let grid_width = if keyword == "min-content" { 140 } else { 200 };
            body.push_str(&format!(
                "<section><div id='grid-{key}' style='display:grid;grid-template-columns:auto 100px;width:{grid_width}px'><div id='item-{key}' style='min-width:{keyword};width:{width}'>aaaa bbbbb ccc</div><div id='next-{key}'></div></div></section>"
            ));
        }
    }
    let value = run_layout(&probe_font_document(&body), GEOMETRY, true)?;
    for keyword in ["min-content", "max-content"] {
        for width in ["auto", "0px", "50px"] {
            let key = format!("{keyword}-{width}");
            let maximum = keyword == "max-content";
            let item_width = if maximum { 168.0 } else { 60.0 };
            assert_dimension(&value, &format!("item-{key}"), "width", item_width);
            assert_dimension(
                &value,
                &format!("item-{key}"),
                "height",
                if maximum { 20.0 } else { 60.0 },
            );
            assert_dimension(
                &value,
                &format!("grid-{key}"),
                "height",
                if maximum { 20.0 } else { 60.0 },
            );
            assert_dimension(
                &value,
                &format!("next-{key}"),
                "x",
                if maximum { 168.0 } else { 60.0 },
            );
        }
    }
    Ok(())
}

#[test]
fn inline_block_intrinsic_maximum_constrains_auto_width_and_preserves_minimum_sizing() -> Result<()>
{
    let html = probe_font_document(
        "<section><span id='maximum' style='display:inline-block;max-width:min-content'>aaaa bbbbb ccc</span></section><section><span id='minimum' style='display:inline-block;min-width:min-content;width:0'>aaaa bbbbb ccc</span></section><section><span id='auto-minimum' style='display:inline-block;min-width:min-content'>aaaa bbbbb ccc</span></section><section><span id='minimum-wins' style='display:inline-block;min-width:max-content;max-width:min-content'>aaaa bbbbb ccc</span></section>",
    );
    let value = run_layout(&html, GEOMETRY, true)?;
    for id in ["maximum", "minimum"] {
        assert_dimension(&value, id, "width", 60.0);
        assert_dimension(&value, id, "height", 60.0);
    }
    for id in ["auto-minimum", "minimum-wins"] {
        assert_dimension(&value, id, "width", 168.0);
        assert_dimension(&value, id, "height", 20.0);
    }
    Ok(())
}

#[test]
fn flex_percentage_padding_keeps_the_text_content_width_before_line_breaking() -> Result<()> {
    let mut body = String::new();
    for width in [240, 300, 400] {
        for padding in [0, 5, 10, 20] {
            for sizing in ["content-box", "border-box"] {
                body.push_str(&format!(
                    "<section><div style='display:flex;width:{width}px'><div id='item-{width}-{padding}-{sizing}' style='padding:0 {padding}%;box-sizing:{sizing}'>aaa bbb ccc</div></div></section>"
                ));
            }
        }
    }
    let value = run_layout(&probe_font_document(&body), GEOMETRY, true)?;
    for width in [240, 300, 400] {
        for padding in [0, 5, 10, 20] {
            for sizing in ["content-box", "border-box"] {
                let id = format!("item-{width}-{padding}-{sizing}");
                assert_dimension(
                    &value,
                    &id,
                    "width",
                    132.0 + 2.0 * f64::from(width * padding) / 100.0,
                );
                assert_dimension(&value, &id, "height", 20.0);
            }
        }
    }
    Ok(())
}

#[test]
fn intrinsic_width_keywords_keep_margin_space_for_float_and_inline_roles() -> Result<()> {
    let mut body = String::new();
    for role in ["float", "inline"] {
        for (keyword, _) in [
            ("min-content", 46.0),
            ("fit-content", 70.0),
            ("max-content", 94.0),
        ] {
            let display = if role == "float" {
                "float:left"
            } else {
                "display:inline-block"
            };
            body.push_str(&format!("<section style='width:80px;height:100px'><div id='{role}-{keyword}' style='{display};width:{keyword};margin:5px;padding:2px;border:3px solid'>aaa bbb</div><br></section>"));
        }
    }
    let value = run_layout(&probe_font_document(&body), GEOMETRY, true)?;
    for role in ["float", "inline"] {
        for (keyword, width) in [
            ("min-content", 46.0),
            ("fit-content", 70.0),
            ("max-content", 94.0),
        ] {
            assert_dimension(&value, &format!("{role}-{keyword}"), "width", width);
        }
    }
    Ok(())
}

#[test]
fn intrinsic_width_parent_keeps_float_grid_constraints_in_vertical_writing_modes() -> Result<()> {
    let mut body = String::from("<!doctype html><body>");
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for keyword in ["min-content", "max-content"] {
            body.push_str(&format!("<section style='writing-mode:{mode}'><div style='width:{keyword};height:{keyword}'><div id='grid-{mode}-{keyword}' style='display:grid;float:left;grid-template-columns:minmax(100px,200px);grid-template-rows:minmax(50px,100px)'></div></div></section>"));
        }
    }
    let value = run_layout(&body, GEOMETRY, false)?;
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (keyword, width) in [("min-content", 100.0), ("max-content", 200.0)] {
            let id = format!("grid-{mode}-{keyword}");
            assert_dimension(&value, &id, "width", width);
            assert_dimension(&value, &id, "height", 100.0);
        }
    }
    Ok(())
}

#[test]
fn wrapped_vertical_flex_keeps_padding_in_its_scroll_extent() -> Result<()> {
    let mut body = String::from("<!doctype html><body>");
    for mode in ["vertical-rl", "vertical-lr"] {
        for wrap in ["wrap", "wrap-reverse"] {
            for padding in [0, 10] {
                body.push_str(&format!("<div id='flex-{mode}-{wrap}-{padding}' data-flex-probe style='display:inline-flex;writing-mode:{mode};direction:rtl;flex-flow:column {wrap};width:100px;height:100px;overflow:scroll;border:3px solid;padding:{padding}px;gap:10px;align-items:start'>"));
                for _ in 0..3 {
                    body.push_str("<div style='min-width:110px;min-height:110px'></div>");
                }
                body.push_str("</div>");
            }
        }
    }
    let expression = r#"JSON.stringify(Object.fromEntries([...document.querySelectorAll('[data-flex-probe]')].map(e => [e.id, {width:e.scrollWidth,height:e.scrollHeight}])))"#;
    let value = run_layout(&body, expression, false)?;
    for mode in ["vertical-rl", "vertical-lr"] {
        for wrap in ["wrap", "wrap-reverse"] {
            for padding in [0, 10] {
                let id = format!("flex-{mode}-{wrap}-{padding}");
                assert_dimension(&value, &id, "width", 110.0 + f64::from(2 * padding));
                assert_dimension(&value, &id, "height", 350.0 + f64::from(2 * padding));
            }
        }
    }
    Ok(())
}

#[test]
fn wrapped_flex_distribution_keeps_child_positions_for_visible_and_scroll_overflow() -> Result<()> {
    let mut body = String::from("<!doctype html><body>");
    for (mode, direction, flow) in [
        ("horizontal-tb", "ltr", "row"),
        ("vertical-rl", "rtl", "column"),
    ] {
        for overflow in ["visible", "scroll"] {
            for align in ["stretch", "space-between", "space-around", "space-evenly"] {
                body.push_str(&format!("<div id='flex-{mode}-{overflow}-{align}' data-flex-probe style='display:flex;writing-mode:{mode};direction:{direction};flex-flow:{flow} wrap-reverse;width:100px;height:100px;overflow:{overflow};border:3px solid;padding:10px;gap:10px;align-items:start;align-content:{align};margin-top:300px'>"));
                for _ in 0..3 {
                    body.push_str("<div style='min-width:110px;min-height:110px'></div>");
                }
                body.push_str("</div>");
            }
        }
    }
    let expression = r#"JSON.stringify(Object.fromEntries([...document.querySelectorAll('[data-flex-probe]')].map(e => {const top=e.getBoundingClientRect().top;return [e.id,Object.fromEntries([...e.children].map((child,i)=>['y'+i,child.getBoundingClientRect().top-top]))]})))"#;
    let value = run_layout(&body, expression, false)?;
    for mode in ["horizontal-tb", "vertical-rl"] {
        for overflow in ["visible", "scroll"] {
            for align in ["stretch", "space-between", "space-around", "space-evenly"] {
                // Fixed Chromium control values distinguish flex-start fallback from
                // safe center, including the opposite cross flow of vertical RTL.
                let expected = match (mode, align) {
                    ("horizontal-tb", "stretch" | "space-between") => [3.0, -117.0, -237.0],
                    ("horizontal-tb", _) => [253.0, 133.0, 13.0],
                    (_, "stretch" | "space-between") => [13.0, 133.0, 253.0],
                    _ => [-237.0, -117.0, 3.0],
                };
                let id = format!("flex-{mode}-{overflow}-{align}");
                for (index, y) in expected.into_iter().enumerate() {
                    assert_dimension(&value, &id, &format!("y{index}"), y);
                }
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_svg_css_fragment_references_keep_the_declaration_tree() -> Result<()> {
    let app = Router::new()
        .route(
            "/page",
            get(|| async {
                Html(r##"<!doctype html>
                    <base href="/different/">
                    <link rel="stylesheet" href="/styles/icons.css">
                    <style>body{margin:0;background:white}svg{display:block}</style>
                    <svg width="80" height="20">
                        <defs>
                            <linearGradient id="paint"><stop stop-color="red"/></linearGradient>
                            <clipPath id="cut"><rect x="60" width="10" height="20"/></clipPath>
                        </defs>
                        <g class="local"><rect width="20" height="20"/></g>
                        <rect class="explicit" x="20" width="20" height="20"/>
                        <use class="local" href="/sprite.svg#tile" x="40" width="20" height="20"/>
                        <rect class="clipped" fill="blue" x="60" width="20" height="20"/>
                    </svg>"##)
            }),
        )
        .route(
            "/styles/icons.css",
            get(|| async {
                (
                    [("content-type", "text/css")],
                    ".local { fill: url(#paint) lime } \
                    .explicit { fill: url(icons.css#paint) lime } \
                    .clipped { clip-path: url(#cut) }",
                )
            }),
        )
        .route(
            "/sprite.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg">
                        <symbol id="tile" viewBox="0 0 20 20"><rect width="20" height="20"/></symbol>
                    </svg>"#,
                )
            }),
        )
        .route(
            "/control",
            get(|| async {
                Html(r#"<!doctype html><style>body{margin:0;background:white}svg{display:block}</style>
                    <svg width="80" height="20">
                        <rect width="20" height="20" fill="red"/>
                        <rect x="20" width="20" height="20" fill="lime"/>
                        <rect x="40" width="20" height="20" fill="red"/>
                        <rect x="60" width="10" height="20" fill="blue"/>
                    </svg>"#)
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let actual = run_visual_export(&format!("{base_url}/page"), "screenshot")?;
    let control = run_visual_export(&format!("{base_url}/control"), "screenshot")?;
    server.abort();
    assert!(
        actual == control,
        "fragment syntax, inheritance, and explicit URLs resolve in their own tree scope"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_screenshot_paints_external_svg_use_symbols() -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let sprite_requests = Arc::new(AtomicUsize::new(0));
    let sprite_requests_for_route = sprite_requests.clone();
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><style>
                    body { margin: 0; background: white; }
                    svg { display: block; width: 30px; height: 30px; color: red; }
                    </style>
                    <svg viewBox="0 0 10 10">
                        <style>rect { stroke:lime; stroke-width:1 }</style>
                        <use xlink:href="assets/sprite.svg#blue" href="assets/sprite.svg#shape"/>
                        <rect x="7" y="7" width="2" height="2" fill="none"/>
                    </svg>
                    <svg><use href="assets/sprite.svg#blue" xlink:href="assets/sprite.svg#shape"/></svg>
                    <svg style="color:purple"><use href="assets/sprite.svg#shape"/></svg>
                    <div id="insert"></div>
                    <script>
                    document.addEventListener("DOMContentLoaded", () => {
                        document.getElementById("insert").innerHTML = '<svg><use xlink:href="assets/sprite.svg#pattern"/></svg>';
                    });
                    </script>"#,
                )
            }),
        )
        .route(
            "/assets/sprite.svg",
            get(move || {
                let requests = sprite_requests_for_route.clone();
                async move {
                    requests.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    (
                        [("content-type", "image/svg+xml")],
                        r#"<svg xmlns="http://www.w3.org/2000/svg" color="orange" style="display:none">
                        <style>
                        #shape rect { fill: currentColor }
                        svg > #shape rect { fill: cyan }
                        .hidden { display: none }
                        #blue rect { fill: url(#paint) }
                        defs.palette { color: blue }
                        defs.patterns { fill: url(#paint) }
                        </style>
                        <defs class="palette">
                            <linearGradient id="paint"><stop stop-color="currentColor"/></linearGradient>
                        </defs>
                        <defs class="patterns">
                            <pattern id="tile-paint" patternUnits="userSpaceOnUse" width="10" height="10">
                                <rect width="10" height="10"/>
                            </pattern>
                        </defs>
                        <symbol id="shape" viewBox="0 0 10 10">
                            <rect x="2" y="2" width="6" height="6"/>
                            <rect class="hidden" width="10" height="10"/>
                        </symbol>
                        <symbol id="blue" viewBox="0 0 10 10">
                            <rect x="2" y="2" width="6" height="6"/>
                        </symbol>
                        <symbol id="pattern" viewBox="0 0 10 10">
                            <rect x="2" y="2" width="6" height="6" fill="url(#tile-paint)"/>
                        </symbol>
                        </svg>"#,
                    )
                }
            }),
        )
        .route(
            "/control",
            get(|| async {
                Html(
                    r#"<!doctype html><style>
                    body { margin: 0; background: white; }
                    svg { display: block; width: 30px; height: 30px; color: red; }
                    </style>
                    <svg viewBox="0 0 10 10">
                        <rect x="2" y="2" width="6" height="6" fill="currentColor"/>
                        <rect x="7" y="7" width="2" height="2" fill="none" stroke="lime" stroke-width="1"/>
                    </svg>
                    <svg viewBox="0 0 10 10"><rect x="2" y="2" width="6" height="6" fill="blue"/></svg>
                    <svg viewBox="0 0 10 10" style="color:purple"><rect x="2" y="2" width="6" height="6" fill="currentColor"/></svg>
                    <div><svg viewBox="0 0 10 10">
                        <rect x="2" y="2" width="6" height="6" fill="blue"/>
                    </svg></div>"#,
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let actual = run_visual_export(&base_url, "screenshot")?;
    let control = run_visual_export(&format!("{base_url}/control"), "screenshot")?;
    assert_eq!(sprite_requests.load(Ordering::Relaxed), 1);
    assert!(
        actual == control,
        "external references must paint like inline shapes"
    );
    server.abort();
    Ok(())
}

const TEST_USE_SPRITE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg">
    <symbol id="tile" viewBox="0 0 10 10"><use href="#piece"/><use href="#cycle"/></symbol>
    <rect id="piece" width="8" height="8" fill="red"/>
    <g id="cycle"><use href="#tile"/></g>
</svg>"##;

fn eval_external_svg_fixture(url: &str, expression: &str) -> Result<Value> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    command.args([
        "fetch",
        "--http-no-proxy",
        "*",
        "--realtime",
        "--image",
        "--wait",
        "load",
        "--timeout",
        "6000",
        "--eval",
        expression,
        url,
    ]);
    let output = run_command_with_process_timeout(command, PROCESS_WATCHDOG)?;
    ensure!(output.status.success(), "{}", clean_output(&output.stderr));
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_switches_between_document_and_fragment() -> Result<()> {
    const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="10">
        <rect width="18" height="10"/>
        <rect id="part" width="7" height="10"/>
    </svg>"#;
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><svg width="30" height="20">
                    <use id="icon" href="/icon.svg"/>
                    <use href="/icon.svg#part"/>
                    </svg>"#,
                )
            }),
        )
        .route(
            "/icon.svg",
            get(|| async { ([("content-type", "image/svg+xml")], ICON) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let outcome = eval_external_svg_fixture(
        &url,
        r#"(() => {
            const icon = document.getElementById('icon');
            const width = () => icon.getBoundingClientRect().width;
            const whole = width();
            icon.setAttribute('href', '/icon.svg#p%61rt');
            const part = width();
            icon.setAttribute('href', '/icon.svg');
            const root = width();
            icon.setAttribute('href', '/icon.svg#');
            return [whole, part, root, width()];
        })()"#,
    )?;
    server.abort();
    assert_eq!(outcome, serde_json::json!([18, 7, 18, 18]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_keeps_its_resolved_reference_across_history_updates() -> Result<()> {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let pending_started = Arc::new(Notify::new());
    let release_pending = Arc::new(Notify::new());
    let started_for_route = pending_started.clone();
    let release_for_route = release_pending.clone();
    let app = Router::new()
        .route(
            "/page",
            get(|| async {
                Html(
                    r#"<!doctype html><svg width="30" height="20">
                    <use id="ready-icon" href="sprite.svg#tile" width="10" height="10"/>
                    <use id="pending-icon" href="pending.svg#tile" width="10" height="10"/>
                    </svg><script>
                    const events = [];
                    const readyIcon = document.getElementById('ready-icon');
                    const pendingIcon = document.getElementById('pending-icon');
                    const width = icon => icon.getBoundingClientRect().width;
                    readyIcon.addEventListener('load', async () => {
                        const before = width(readyIcon);
                        await fetch('/pending-started');
                        history.pushState(null, '', '/next/page');
                        readyIcon.setAttribute('x', '1');
                        events.push(['ready', before, width(readyIcon)]);
                        await fetch('/release-pending');
                    }, {once: true});
                    pendingIcon.addEventListener('load', () => {
                        events.push(['pending', width(pendingIcon)]);
                        readyIcon.addEventListener('load', () => {
                            const changed = width(readyIcon);
                            readyIcon.setAttribute('href', 'sprite.svg#alternate');
                            events.push(['changed', changed, width(readyIcon)]);
                        }, {once: true});
                        readyIcon.setAttribute('href', 'sprite.svg#other');
                    });
                    addEventListener('load', () => events.push(['window']));
                    </script>"#,
                )
            }),
        )
        .route(
            "/sprite.svg",
            get(|| async { ([("content-type", "image/svg+xml")], TEST_USE_SPRITE) }),
        )
        .route(
            "/pending.svg",
            get(move || {
                let started = started_for_route.clone();
                let release = release_for_route.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    ([("content-type", "image/svg+xml")], TEST_USE_SPRITE)
                }
            }),
        )
        .route(
            "/pending-started",
            get(move || {
                let started = pending_started.clone();
                async move {
                    started.notified().await;
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/release-pending",
            get(move || {
                release_pending.notify_one();
                async { StatusCode::NO_CONTENT }
            }),
        )
        .route(
            "/next/sprite.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg">
                        <rect id="other" width="4" height="8"/>
                        <rect id="alternate" width="2" height="8"/>
                    </svg>"#,
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/page", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let outcome = eval_external_svg_fixture(&url, "events")?;
    assert_eq!(
        outcome,
        serde_json::json!([
            ["ready", 8, 8],
            ["pending", 8],
            ["changed", 4, 2],
            ["window"]
        ])
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_tracks_shadow_host_connection_and_disconnection() -> Result<()> {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let slow_started = Arc::new(Notify::new());
    let release_slow = Arc::new(Notify::new());
    let started_for_route = slow_started.clone();
    let release_for_route = release_slow.clone();
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><script>
                    const events = [];
                    document.addEventListener('DOMContentLoaded', async () => {
                        const detachedHost = document.createElement('div');
                        const outerShadow = detachedHost.attachShadow({mode: 'open'});
                        const innerHost = document.createElement('div');
                        outerShadow.append(innerHost);
                        const innerShadow = innerHost.attachShadow({mode: 'closed'});
                        innerShadow.innerHTML = '<svg width="20" height="20"><use href="/sprite.svg#tile" width="10" height="10"/></svg>';
                        const icon = innerShadow.querySelector('use');
                        icon.addEventListener('load', () => events.push(['icon', icon.getBoundingClientRect().width]));
                        document.body.append(detachedHost);

                        const slowHost = document.createElement('div');
                        document.body.append(slowHost);
                        const slowShadow = slowHost.attachShadow({mode: 'open'});
                        slowShadow.innerHTML = '<svg><use href="/slow.svg#tile"/></svg>';
                        await fetch('/slow-started');
                        slowHost.remove();
                        events.push(['removed']);
                    });
                    addEventListener('load', () => events.push(['window']));
                    </script>"#,
                )
            }),
        )
        .route(
            "/sprite.svg",
            get(|| async { ([("content-type", "image/svg+xml")], TEST_USE_SPRITE) }),
        )
        .route(
            "/slow.svg",
            get(move || {
                let started = started_for_route.clone();
                let release = release_for_route.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    ([("content-type", "image/svg+xml")], TEST_USE_SPRITE)
                }
            }),
        )
        .route(
            "/slow-started",
            get(move || {
                let started = slow_started.clone();
                async move {
                    started.notified().await;
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    // The pending resource stays blocked until the document reaches load.
    let outcome = eval_external_svg_fixture(&url, "[events.at(-1), [...events].sort()]");
    release_slow.notify_one();
    server.abort();
    assert_eq!(
        outcome?,
        serde_json::json!([["window"], [["icon", 8], ["removed"], ["window"]]])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_reports_one_timing_per_document_fetch() -> Result<()> {
    const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="10">
        <rect id="all" width="18" height="10"/>
        <rect id="part" width="7" height="10"/>
    </svg>"#;
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><svg width="30" height="20">
                    <use href="/icon.svg#all"/>
                    <use href="/icon.svg#part"/>
                    <use style="display:none" href="/missing.svg#missing"/>
                    </svg>"#,
                )
            }),
        )
        .route(
            "/icon.svg",
            get(|| async { ([("content-type", "image/svg+xml")], ICON) }),
        )
        .route("/missing.svg", get(|| async { StatusCode::NOT_FOUND }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let outcome = eval_external_svg_fixture(
        &url,
        r#"(() => {
            return performance.getEntriesByType('resource')
                .map(e => [new URL(e.name).pathname, e.initiatorType, e.responseStatus, e.decodedBodySize])
                .sort();
        })()"#,
    )?;
    server.abort();
    assert_eq!(
        outcome,
        serde_json::json!([
            ["/icon.svg", "other", 200, ICON.len()],
            ["/missing.svg", "other", 404, 0]
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_tracks_exact_terminal_events_for_each_reference() -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let sprite_requests = Arc::new(AtomicUsize::new(0));
    let sprite_route_requests = sprite_requests.clone();
    let old_started = Arc::new(tokio::sync::Notify::new());
    let release_old = Arc::new(tokio::sync::Notify::new());
    let old_started_route = old_started.clone();
    let release_old_route = release_old.clone();
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><svg id="icons" width="60" height="30">
                    <use id="first" href="/sprite.svg#tile"/>
                    <use id="second" href="/sprite.svg#tile"/>
                    <use id="missing" href="/missing.svg#tile"/>
                    <use id="malformed" href="/invalid.svg#tile"/>
                    <use id="changed" href="/old.svg#tile"/>
                    <use id="removed" href="/old.svg#tile"/>
                    </svg><script>
                    const events = [];
                    const byId = id => document.getElementById(id);
                    function watch(element) {
                        for (const type of ['load', 'error']) {
                            element.addEventListener(type, () => events.push(element.id + ':' + type));
                        }
                    }
                    for (const use of document.querySelectorAll('use')) watch(use);
                    byId('first').addEventListener('load', () => {
                        const late = document.createElementNS('http://www.w3.org/2000/svg', 'use');
                        late.id = 'late';
                        watch(late);
                        late.setAttribute('href', '/sprite.svg#tile');
                        byId('icons').append(late);
                    });
                    document.addEventListener('DOMContentLoaded', async () => {
                        await fetch('/old-started');
                        byId('changed').setAttribute('href', '/sprite.svg#tile');
                        byId('removed').remove();
                        const remaining = document.createElementNS('http://www.w3.org/2000/svg', 'use');
                        remaining.id = 'old-active';
                        watch(remaining);
                        remaining.setAttribute('href', '/old.svg#tile');
                        byId('icons').append(remaining);
                        await fetch('/release-old');
                    });
                    addEventListener('load', () => events.push('window:load'));
                    </script>"#,
                )
            }),
        )
        .route(
            "/sprite.svg",
            get(move || {
                let requests = sprite_route_requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    ([("content-type", "image/svg+xml")], TEST_USE_SPRITE)
                }
            }),
        )
        .route("/missing.svg", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/old.svg",
            get(move || {
                let started = old_started_route.clone();
                let release = release_old_route.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    StatusCode::NOT_FOUND
                }
            }),
        )
        .route(
            "/old-started",
            get(move || {
                let started = old_started.clone();
                async move {
                    started.notified().await;
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/release-old",
            get(move || {
                release_old.notify_one();
                async { StatusCode::NO_CONTENT }
            }),
        )
        .route(
            "/invalid.svg",
            get(|| async { ([("content-type", "image/svg+xml")], "<svg") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let outcome = eval_external_svg_fixture(&url, "[events.at(-1), [...events].sort()]")?;
    assert_eq!(
        outcome,
        serde_json::json!([
            "window:load",
            [
                "changed:load",
                "first:load",
                "late:load",
                "malformed:error",
                "missing:error",
                "old-active:error",
                "second:load",
                "window:load"
            ]
        ])
    );
    assert_eq!(sprite_requests.load(Ordering::Relaxed), 1);
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_external_svg_use_rechecks_csp_before_reusing_a_ready_sprite() -> Result<()> {
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><svg id="icons" width="40" height="20">
                    <use id="allowed" width="10" height="10" href="/sprite.svg#tile"/>
                    </svg><script>
                    const events = [];
                    const allowed = document.getElementById('allowed');
                    document.addEventListener('securitypolicyviolation', event => {
                        events.push(event.effectiveDirective);
                    });
                    allowed.addEventListener('load', () => {
                        const policy = document.createElement('meta');
                        policy.httpEquiv = 'Content-Security-Policy';
                        policy.content = "img-src 'none'";
                        document.head.append(policy);
                        const blocked = document.createElementNS('http://www.w3.org/2000/svg', 'use');
                        blocked.id = 'blocked';
                        blocked.setAttribute('x', '20');
                        blocked.setAttribute('width', '10');
                        blocked.setAttribute('height', '10');
                        blocked.setAttribute('href', '/sprite.svg#tile');
                        for (const type of ['load', 'error']) {
                            blocked.addEventListener(type, () => events.push(type));
                        }
                        allowed.parentNode.append(blocked);
                    });
                    </script>"#,
                )
            }),
        )
        .route(
            "/sprite.svg",
            get(|| async { ([("content-type", "image/svg+xml")], TEST_USE_SPRITE) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let outcome = eval_external_svg_fixture(
        &url,
        "[allowed.getBoundingClientRect().width, document.getElementById('blocked')?.getBoundingClientRect().width, [...events].sort()]",
    )?;
    assert_eq!(outcome, serde_json::json!([8, 0, ["error", "img-src"]]));
    server.abort();
    Ok(())
}
