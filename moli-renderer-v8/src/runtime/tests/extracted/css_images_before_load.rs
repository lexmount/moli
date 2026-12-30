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

/// The element of the held image, with its `display` in the listener of
/// `DOMContentLoaded` and in a microtask after it. The listener also removes
/// the stylesheet of `link`.
fn image_box_at_domcontentloaded(link: &str, in_listener: &str, in_microtask: &str) -> String {
    format!(
        "<script>
             document.addEventListener('DOMContentLoaded', () => {{
                 const style = document.querySelector('p').style;
                 style.display = '{in_listener}';
                 document.querySelector('link')?.remove();
                 Promise.resolve().then(() => {{ style.display = '{in_microtask}'; }});
             }});
         </script>{link}{HIDDEN_IMAGE_BOX}"
    )
}

/// The same in one task after `DOMContentLoaded`.
fn image_box_after_domcontentloaded(link: &str, at_removal: &str, at_task_end: &str) -> String {
    format!(
        "<script>
             document.addEventListener('DOMContentLoaded', () => setTimeout(() => {{
                 const style = document.querySelector('p').style;
                 style.display = '{at_removal}';
                 document.querySelector('link').remove();
                 style.display = '{at_task_end}';
             }}, 20));
         </script>{link}{HIDDEN_IMAGE_BOX}"
    )
}

/// The page as the main document and as the document of a frame.
fn with_and_without_iframe(html: String) -> [String; 2] {
    let framed = format!("<iframe srcdoc=\"{html}\"></iframe>");

    [html, framed]
}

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
async fn load_waits_for_a_background_image_that_a_microtask_shows() {
    for link in ["", &slow_stylesheet_link().await] {
        for content in with_and_without_iframe(image_box_at_domcontentloaded(link, "none", "block"))
        {
            assert_load_waits_for_held_image(&format!("<!doctype html>{LOAD_PROBE}{content}"))
                .await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_shown_after_the_pending_stylesheet_is_gone() {
    let link = slow_stylesheet_link().await;

    for content in with_and_without_iframe(image_box_after_domcontentloaded(&link, "none", "block"))
    {
        assert_load_waits_for_held_image(&format!("<!doctype html>{LOAD_PROBE}{content}")).await;
    }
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
    let origin = spawn_slow_stylesheet_server().await;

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

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_a_background_image_that_a_click_shows() {
    // Accepts connections in its backlog and never answers them.
    let silent_server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", silent_server.local_addr().unwrap());
    let html = format!(
        "<!doctype html>{LOAD_PROBE}
         <script>
             addEventListener('mousedown', () => {{
                 document.querySelector('p').style.display = 'block';
                 document.querySelector('link').remove();
             }});
         </script>
         <link rel=stylesheet href='{origin}/late.css'>{HIDDEN_IMAGE_BOX}"
    );

    let press_mouse = async |page: &RendererPageHandle, loader: &ResourceRequestClient| {
        wait_until_truthy(page, loader, "isSettled").await;
        page.run_async_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                x: 5.0,
                y: 5.0,
                event_name: "mousedown".to_owned(),
                button: 0,
                buttons: Some(1),
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                pointer: RendererPointerEventProperties::default(),
                modifiers: 0,
                intercept_drags: false,
            },
        ))
        .await
        .unwrap();
    };
    assert_load_waits_for_held_image_with(&html, press_mouse, async |_, _| {}).await;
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
async fn a_stylesheet_in_the_body_applies_before_domcontentloaded() {
    let runtime = realtime_runtime();
    let loader = image_loader();

    for is_imported in [false, true] {
        let (origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
            "/late.css",
            "p { display: block !important }",
            "text/css",
            Duration::from_millis(300),
        )
        .await;
        let href = if is_imported {
            format!("data:text/css,@import%20url({origin}/late.css);")
        } else {
            format!("{origin}/late.css")
        };
        let mut page = create_test_html_page_at_document_commit(
            &runtime,
            &loader,
            url::Url::parse(&format!("{origin}/page.html")).unwrap(),
            &format!(
                "<!doctype html>{LOAD_PROBE}<script>
                     addEventListener('DOMContentLoaded', () => {{
                         globalThis.displayAtEnd =
                             getComputedStyle(document.querySelector('p')).display;
                     }});
                 </script><body><p style='display: none'>text</p>
                 <link rel=stylesheet href='{href}'><i>end</i>"
            ),
        )
        .await;

        wait_until_truthy(&page, &loader, "isLoaded").await;
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "displayAtEnd".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!("block")),
            "{href}"
        );

        stylesheet_server.await.unwrap();
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_parser_goes_on_after_a_failed_import_in_the_body() {
    let runtime = realtime_runtime();
    let loader = image_loader();
    let origin = unreachable_origin().await;
    let mut page = create_test_html_page_at_document_commit(
        &runtime,
        &loader,
        url::Url::parse(&format!("{origin}/page.html")).unwrap(),
        &format!(
            "<!doctype html>{LOAD_PROBE}<body>
             <link rel=stylesheet href='data:text/css,@import%20url({origin}/lost.css);'>
             <i>end</i>"
        ),
    )
    .await;

    wait_until_truthy(&page, &loader, "isLoaded && document.querySelector('i')").await;

    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_stylesheet_in_the_body() {
    assert_load_waits_after_late_stylesheet_in_body(
        "p { display: block !important }",
        |url| url.to_owned(),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_import_in_the_body() {
    assert_load_waits_after_late_stylesheet_in_body(
        "p { display: block !important }",
        |url| format!("data:text/css,@import%20url({url});"),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_link_that_moves_out_of_the_body() {
    assert_load_waits_after_late_stylesheet_in_body(
        "",
        |url| url.to_owned(),
        "document.querySelector('p').style.display = 'block';
         document.implementation.createHTMLDocument().head.append(this);",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_waits_for_the_images_of_a_late_stylesheet_in_the_head_while_an_img_loads() {
    for is_added_by_script in [false, true] {
        let (stylesheet_origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
            "/late.css",
            "p { display: block !important }",
            "text/css",
            Duration::from_millis(300),
        )
        .await;
        let (img_origin, _img_request_seen, release_img, img_server) =
            spawn_gated_image("/other.png").await;
        let link = if is_added_by_script {
            format!(
                "<script>
                     const late = document.createElement('link');
                     late.rel = 'stylesheet';
                     late.href = '{stylesheet_origin}/late.css';
                     document.head.append(late);
                 </script>"
            )
        } else {
            format!("<link rel=stylesheet href='{stylesheet_origin}/late.css'>")
        };
        let html = format!(
            "<!doctype html>{LOAD_PROBE}{link}<body>{HIDDEN_IMAGE_BOX}
             <img src='{img_origin}/other.png' onload='globalThis.hasOtherImage = true'>"
        );

        let finish_img = async |page: &RendererPageHandle, loader: &ResourceRequestClient| {
            release_img.send(()).unwrap();
            wait_until_truthy(page, loader, "globalThis.hasOtherImage").await;
        };
        assert_load_waits_for_held_image_with(&html, async |_, _| {}, finish_img).await;

        stylesheet_server.await.unwrap();
        img_server.await.unwrap();
    }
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
    let link = slow_stylesheet_link().await;
    let hidden_by_script = [
        image_box_at_domcontentloaded("", "block", "none"),
        image_box_at_domcontentloaded(&link, "block", "none"),
        image_box_after_domcontentloaded(&link, "block", "none"),
    ];
    let unrendered = [
        format!("<iframe style='display: none' srcdoc='{IMAGE_BOX}'></iframe>"),
        format!("<div hidden><iframe srcdoc='{IMAGE_BOX}'></iframe></div>"),
        format!("<meter value=0.5>{IMAGE_BOX}</meter>"),
    ];

    for content in hidden_by_script
        .into_iter()
        .flat_map(with_and_without_iframe)
        .chain(unrendered)
    {
        let mut page = create_test_html_page_at_document_commit(
            &runtime,
            &loader,
            url::Url::parse(&format!("{origin}/page.html")).unwrap(),
            &format!("<!doctype html>{LOAD_PROBE}{content}"),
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
    let origin = unreachable_origin().await;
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

/// The parser waits for the stylesheet. The stylesheet, or its event handler,
/// shows the element with the held image.
async fn assert_load_waits_after_late_stylesheet_in_body(
    css: &'static str,
    href: impl FnOnce(&str) -> String,
    onload: &str,
) {
    let (origin, stylesheet_server) = spawn_owner_wake_server_with_content_type(
        "/late.css",
        css,
        "text/css",
        Duration::from_millis(300),
    )
    .await;
    let href = href(&format!("{origin}/late.css"));
    let html = format!(
        r#"<!doctype html>{LOAD_PROBE}<body>{HIDDEN_IMAGE_BOX}
         <link rel=stylesheet href="{href}" onload="{onload}">"#
    );

    assert_load_waits_for_held_image(&html).await;

    stylesheet_server.await.unwrap();
}

async fn assert_load_waits_for_held_image(html: &str) {
    assert_load_waits_for_held_image_with(html, async |_, _| {}, async |_, _| {}).await;
}

/// The page requests `/held.png`, at the latest after `show_image`. It stays
/// unanswered until `load` had time to fire after `finish_other_loads`.
async fn assert_load_waits_for_held_image_with(
    html: &str,
    show_image: impl AsyncFnOnce(&RendererPageHandle, &ResourceRequestClient),
    finish_other_loads: impl AsyncFnOnce(&RendererPageHandle, &ResourceRequestClient),
) {
    let runtime = realtime_runtime();
    let loader = image_loader();
    let (origin, request_seen, release_image, server) = spawn_gated_image("/held.png").await;
    let mut page = create_test_html_page_at_document_commit(
        &runtime,
        &loader,
        url::Url::parse(&format!("{origin}/page.html")).unwrap(),
        html,
    )
    .await;

    show_image(&page, &loader).await;
    tokio::time::timeout(Duration::from_secs(3), request_seen)
        .await
        .expect("the image should be requested")
        .unwrap();
    finish_other_loads(&page, &loader).await;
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

    release_image.send(()).unwrap();
    server.await.unwrap();
    wait_until_truthy(&page, &loader, "isLoaded").await;

    page.close_async().await.unwrap();
}

async fn spawn_gated_image(
    path: &'static str,
) -> (
    String,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let red = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();

    spawn_owner_wake_gated_binary_server_with_content_type(
        path,
        moli_image::encode_png(&red).unwrap().bytes,
        "image/png",
    )
    .await
}

/// Answers each request with an empty stylesheet, but only after 300 ms.
async fn spawn_slow_stylesheet_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = stream.read(&mut [0; 4096]).await;
                tokio::time::sleep(Duration::from_millis(300)).await;
                // The page can have dropped the request by now.
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/css\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            });
        }
    });

    origin
}

async fn slow_stylesheet_link() -> String {
    let origin = spawn_slow_stylesheet_server().await;

    format!("<link rel=stylesheet href='{origin}/late.css'>")
}

async fn unreachable_origin() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();

    format!("http://{}", listener.local_addr().unwrap())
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
