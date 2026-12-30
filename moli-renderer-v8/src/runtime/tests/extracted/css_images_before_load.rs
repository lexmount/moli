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
                 addEventListener('DOMContentLoaded', () => setTimeout(() => {{ {action} }}, 20));
             </script>
             <link id=one rel=stylesheet href='{origin}/one.css'>
             <link id=two rel=stylesheet href='{origin}/two.css'>{IMAGE_BOX}"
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
async fn load_waits_for_a_background_image_that_a_late_stylesheet_reveals() {
    let (stylesheet_origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
        "/late.css",
        "p { display: block }",
        "text/css",
        Duration::from_millis(300),
    )
    .await;
    let html = format!(
        "<!doctype html>{LOAD_PROBE}<body>
         <style>p {{ display: none; background: url(/held.png) }}</style>
         <link rel=stylesheet href='{stylesheet_origin}/late.css'><p>text</p>"
    );

    assert_load_waits_for_held_image(&html).await;

    stylesheet_server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_import_decides_which_background_images_hold_load() {
    let (import_origin, import_server) = spawn_owner_wake_server_with_content_type(
        "/hide.css",
        "i { display: none !important }",
        "text/css",
        Duration::from_millis(900),
    )
    .await;
    let root = format!("@import url('{import_origin}/hide.css');");
    let (root_origin, root_server) = spawn_owner_wake_server_with_content_type(
        "/root.css",
        root.leak(),
        "text/css",
        Duration::ZERO,
    )
    .await;
    let (script_origin, script_server) = spawn_owner_wake_server_with_content_type(
        "/slow.js",
        "",
        "text/javascript",
        Duration::from_millis(300),
    )
    .await;
    // The stylesheet is there when the script lets the parser find its link, so
    // only its import is still missing at `DOMContentLoaded`.
    let html = format!(
        "<!doctype html>{LOAD_PROBE}
         <link rel=preload as=style href='{root_origin}/root.css'>
         <script src='{script_origin}/slow.js'></script>
         <link rel=stylesheet href='{root_origin}/root.css'>
         <style>i {{ display: block; height: 10px; background: url(/unwanted.png) }}</style>
         <i></i>{IMAGE_BOX}"
    );

    assert_load_waits_for_held_image(&html).await;

    script_server.await.unwrap();
    root_server.await.unwrap();
    import_server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_after_the_link_moved_to_another_document() {
    let (stylesheet_origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
        "/late.css",
        "",
        "text/css",
        Duration::from_millis(300),
    )
    .await;
    let html = format!(
        "<!doctype html>{LOAD_PROBE}
         <link rel=stylesheet href='{stylesheet_origin}/late.css'
               onload='document.implementation.createHTMLDocument().head.append(this)'>{IMAGE_BOX}"
    );

    assert_load_waits_for_held_image(&html).await;

    stylesheet_server.await.unwrap();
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

async fn assert_load_waits_for_held_image(html: &str) {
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
    wait_until_truthy(&page, &loader, "isSettled").await;
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "isLoaded".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(reply), Some(serde_json::json!(false)));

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
