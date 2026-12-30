use super::*;

const LOAD_PROBE: &str = r#"<script>
    globalThis.isLoaded = false;
    globalThis.isSettled = false;
    addEventListener('load', () => { isLoaded = true; });
    addEventListener('DOMContentLoaded', () => {
        setTimeout(() => { isSettled = true; }, 50);
    });
</script>"#;

const IMAGE_BOX: &str =
    "<style>p { width: 20px; height: 10px; background: url(/held.png) }</style><p></p>";

/// No ordinary frame can request the image before something shows its element.
const HIDDEN_IMAGE_BOX: &str = "<style>
    p { width: 20px; height: 10px; background: url(/held.png); display: none }
</style><p></p>";

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image() {
    assert_load_waits_for_held_image(&format!("<!doctype html>{LOAD_PROBE}{IMAGE_BOX}")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_inside_an_iframe() {
    let html = format!("<!doctype html>{LOAD_PROBE}<iframe srcdoc=\"{IMAGE_BOX}\"></iframe>");

    assert_load_waits_for_held_image(&html).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_background_image_that_fits_the_size_of_an_iframe() {
    let html = format!(
        "<!doctype html>{LOAD_PROBE}<iframe width=300 height=200 srcdoc=\"<style>
             p {{ background: url(/lost.png) }}
             @media (min-width: 200px) and (max-width: 400px) {{
                 p {{ background: url(/held.png) }}
             }}
         </style><p>text</p>\"></iframe>"
    );

    assert_load_waits_for_held_image(&html).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_after_the_pending_stylesheets_are_gone() {
    // Accepts connections in its backlog and never answers them.
    let silent_server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", silent_server.local_addr().unwrap());

    for action in [
        "one.remove(); two.remove()",
        "one.disabled = true; two.disabled = true",
    ] {
        let html = format!(
            "<!doctype html>{LOAD_PROBE}
             <script>
                 addEventListener('DOMContentLoaded', () => setTimeout(() => {{
                     document.querySelector('p').style.display = 'block';
                     {action};
                 }}, 20));
             </script>
             <link id=one rel=stylesheet href='{origin}/one.css'>
             <link id=two rel=stylesheet href='{origin}/two.css'>{HIDDEN_IMAGE_BOX}"
        );

        assert_load_waits_for_held_image(&html).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_capture_after_load_shows_the_background_of_details_content() {
    let runtime = realtime_runtime();
    let loader = image_loader();
    let red = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
    let (origin, _request_seen, release_image, server) =
        spawn_owner_wake_gated_binary_server_with_content_type(
            "/red.png",
            moli_image::encode_png(&red).unwrap().bytes,
            "image/png",
        )
        .await;
    release_image.send(()).unwrap();
    let mut page = create_test_html_page_at_document_commit(
        &runtime,
        &loader,
        url::Url::parse(&format!("{origin}/page.html")).unwrap(),
        &format!(
            "<!doctype html>{LOAD_PROBE}<style>
                 body {{ margin: 0 }}
                 summary {{ display: none }}
                 details::details-content {{ height: 20px; background: url(/red.png) }}
             </style><details open><summary>s</summary></details>"
        ),
    )
    .await;

    wait_until_truthy(&page, &loader, "isLoaded").await;
    let image = capture_screenshot_for_renderer_page(&page).await;

    assert_eq!(decoded_png_pixel(&image.bytes, 5, 5), [255, 0, 0, 255]);
    server.await.unwrap();
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_of_a_style_added_by_script() {
    let html = format!(
        r#"<!doctype html>{LOAD_PROBE}<p>text</p><script>
            const style = document.createElement('style');
            style.textContent = 'p {{ background: url(/held.png) }}';
            document.head.append(style);
        </script>"#
    );

    assert_load_waits_for_held_image(&html).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_stylesheet_only_in_the_body() {
    assert_late_stylesheet_delays_load_only_in_the_body(
        "p { display: block !important }",
        |url| url.to_owned(),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_import_only_in_the_body() {
    assert_late_stylesheet_delays_load_only_in_the_body(
        "p { display: block !important }",
        |url| format!("data:text/css,@import%20url({url});"),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_link_that_moves_away_only_in_the_body() {
    assert_late_stylesheet_delays_load_only_in_the_body(
        "",
        |url| url.to_owned(),
        "document.querySelector('p').style.display = 'block';
         document.implementation.createHTMLDocument().head.append(this);",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_in_a_written_iframe() {
    let html = format!(
        "<!doctype html>{LOAD_PROBE}<iframe id=frame></iframe><script>
             const written = frame.contentDocument;
             written.open();
             written.write(`{IMAGE_BOX}`);
             written.close();
         </script>"
    );

    assert_load_waits_for_held_image(&html).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_does_not_wait_for_background_images_that_are_not_rendered() {
    let runtime = realtime_runtime();
    let loader = image_loader();
    // Accepts connections in its backlog and never answers them.
    let silent_server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", silent_server.local_addr().unwrap());

    for unrendered in [
        format!("<iframe style='display: none' srcdoc='{IMAGE_BOX}'></iframe>"),
        format!("<div hidden><iframe srcdoc='{IMAGE_BOX}'></iframe></div>"),
        format!("<meter value=0.5>{IMAGE_BOX}</meter>"),
    ] {
        let mut page = create_test_html_page_at_document_commit(
            &runtime,
            &loader,
            url::Url::parse(&format!("{origin}/page.html")).unwrap(),
            &format!("<!doctype html>{LOAD_PROBE}{unrendered}"),
        )
        .await;

        wait_until_truthy(&page, &loader, "isLoaded").await;

        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn load_does_not_wait_for_a_background_image_that_failed() {
    let runtime = realtime_runtime();
    let loader = image_loader();
    let closed_port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let origin = format!("http://127.0.0.1:{closed_port}");
    let mut page = create_test_html_page_at_document_commit(
        &runtime,
        &loader,
        url::Url::parse(&format!("{origin}/page.html")).unwrap(),
        &format!("<!doctype html>{LOAD_PROBE}{IMAGE_BOX}"),
    )
    .await;

    wait_until_truthy(&page, &loader, "isLoaded").await;

    page.close_async().await.unwrap();
}

/// The stylesheet arrives after `DOMContentLoaded`. It, or its event handler,
/// shows the element with the held image. Outside of the body Chromium waits in
/// some runs, so these cases check the choice made here, not a fixed behavior.
async fn assert_late_stylesheet_delays_load_only_in_the_body(
    css: &'static str,
    href: impl Fn(&str) -> String,
    onload: &str,
) {
    for (is_in_body, is_added_by_script, waits) in [
        (false, false, false),
        (false, true, false),
        (true, false, true),
        (true, true, false),
    ] {
        let (origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
            "/late.css",
            css,
            "text/css",
            Duration::from_millis(300),
        )
        .await;
        let href = href(&format!("{origin}/late.css"));
        let link = if is_added_by_script {
            let parent = if is_in_body { "body" } else { "head" };
            format!(
                r#"<script>
                    const late = document.createElement('link');
                    late.rel = 'stylesheet';
                    late.href = '{href}';
                    late.setAttribute('onload', `{onload}`);
                    document.{parent}.append(late);
                </script>"#
            )
        } else {
            format!(r#"<link rel=stylesheet href="{href}" onload="{onload}">"#)
        };
        let content = if is_in_body {
            format!("<body>{HIDDEN_IMAGE_BOX}{link}")
        } else {
            format!("{link}<body>{HIDDEN_IMAGE_BOX}")
        };

        assert_held_image_delays_load(&format!("<!doctype html>{LOAD_PROBE}{content}"), waits)
            .await;

        stylesheet_server.await.unwrap();
    }
}

async fn assert_load_waits_for_held_image(html: &str) {
    assert_held_image_delays_load(html, true).await;
}

/// The page requests `/held.png`, which stays unanswered until `load` had time
/// to fire.
async fn assert_held_image_delays_load(html: &str, expected: bool) {
    let runtime = realtime_runtime();
    let loader = image_loader();
    let red = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
    let (origin, request_seen, release_image, server) =
        spawn_owner_wake_gated_binary_server_with_content_type(
            "/held.png",
            moli_image::encode_png(&red).unwrap().bytes,
            "image/png",
        )
        .await;
    let mut page = create_test_html_page_at_document_commit(
        &runtime,
        &loader,
        url::Url::parse(&format!("{origin}/page.html")).unwrap(),
        html,
    )
    .await;

    tokio::time::timeout(Duration::from_secs(3), request_seen)
        .await
        .expect("the image should be requested")
        .unwrap();
    if expected {
        wait_until_truthy(&page, &loader, "isSettled").await;
        wait_until_truthy(
            &page,
            &loader,
            "performance.now() - (globalThis.waitStart ??= performance.now()) > 50",
        )
        .await;
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "isLoaded".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!(false)),
            "{html}"
        );
    } else {
        wait_until_truthy(&page, &loader, "isLoaded").await;
    }

    release_image.send(()).unwrap();
    server.await.unwrap();
    wait_until_truthy(&page, &loader, "isLoaded").await;

    page.close_async().await.unwrap();
}

fn realtime_runtime() -> JsRuntimeOwner {
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .configure_layout_policy(moli_page_types::LayoutPolicy::Realtime)
        .unwrap();
    runtime
}

fn image_loader() -> crate::network::ResourceRequestClientOwner {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader
        .set_optional_resource_fetch_mask(crate::protocol_types::OptionalResourceFetchMask::IMAGE);
    loader
}

async fn wait_until_truthy(
    page: &RendererPageHandle,
    loader: &ResourceRequestClient,
    expression: &str,
) {
    page.run_async_command(RendererPageCommand::WaitForScriptTruthy {
        expression: expression.to_owned(),
        timeout_ms: 3_000,
        loader: loader.clone(),
    })
    .await
    .unwrap_or_else(|error| panic!("{expression} should become true: {error:#}"));
}
