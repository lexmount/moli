use super::*;
use crate::runtime::PageVmTaskExecutorTestHarness;

const IMAGE_FUNCTIONS: &str = include_str!("canvas.js");
const RED: &str = "255,0,0,255";
const TAINTED: &str = "SecurityError";
const FAILED: &str = "image load failed";

fn canvas_page(url: &str, loader: &ResourceRequestClient) -> PageVmTaskExecutorTestHarness {
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(IMAGE_FUNCTIONS).unwrap();
    vm
}

async fn read_image(
    vm: &mut PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
    url: &str,
    cors: bool,
) -> String {
    vm.eval(&format!(
        "globalThis.result = null; readImage({url:?}, value => globalThis.result = value, {cors});"
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        vm,
        loader,
        "String(result !== null)",
        "true",
        "the image should settle",
    )
    .await;
    vm.eval("result").unwrap()
}

#[tokio::test]
async fn canvas_draw_image_taints_the_canvas_with_foreign_http_pixels() {
    const RED_PIXEL_GIF: &[u8] =
        b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    #[derive(Debug)]
    enum Route {
        SameOrigin,
        CrossOrigin,
        Redirect,
    }
    use Route::*;
    for (route, cors, allow, expected) in [
        (SameOrigin, false, false, RED),
        (CrossOrigin, false, false, TAINTED),
        (CrossOrigin, false, true, TAINTED),
        (CrossOrigin, true, false, FAILED),
        (CrossOrigin, true, true, RED),
        (Redirect, false, true, TAINTED),
        (Redirect, true, true, RED),
    ] {
        let mut headers = vec![("Content-Type", "image/gif")];
        if allow {
            headers.push(("Access-Control-Allow-Origin", "*"));
        }
        let (mut url, _, server) =
            spawn_image_response_with_headers("200 OK", &headers, RED_PIXEL_GIF).await;
        let mut redirect = None;
        if matches!(route, Redirect) {
            let (start, _, task) =
                spawn_image_response_with_headers("302 Found", &[("Location", &url)], b"").await;
            url = start;
            redirect = Some(task);
        }
        let page = if matches!(route, CrossOrigin) {
            "http://canvas.test"
        } else {
            &url
        };
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = canvas_page(&format!("{page}/page.html"), &loader);
        let result = read_image(&mut vm, &loader, &url, cors).await;
        assert_eq!(
            result, expected,
            "{route:?} crossorigin={cors} allow={allow}"
        );
        if let Some(task) = redirect {
            task.await.unwrap();
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn canvas_draw_image_reads_blob_pixels() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = canvas_page("https://canvas-blob.test/", &loader);
    let url = vm.eval("createImageUrl()").unwrap();
    assert_eq!(read_image(&mut vm, &loader, &url, false).await, RED);
}

#[tokio::test]
async fn canvas_draw_image_isolates_blob_pixels_of_opaque_origins() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = canvas_page("https://canvas-opaque-blob.test/", &loader);
    let functions = serde_json::to_string(IMAGE_FUNCTIONS).unwrap();
    vm.eval(&format!("globalThis.functions = {functions}; ''"))
        .unwrap();

    // The creator of the URL reads its own image. Then another frame tries, and
    // then the next document in the frame of the creator.
    vm.eval(
        r#"
        globalThis.results = [];
        const [creator, other] = [1, 2].map(() => {
            const frame = document.createElement('iframe');
            frame.sandbox = 'allow-scripts';
            return frame;
        });
        const run = (frame, script) => {
            frame.srcdoc = `<script>${functions}${script}<\/script>`;
            if (!frame.isConnected) document.body.append(frame);
        };

        let imageUrl;
        addEventListener('message', ({ data }) => {
            results.push(data.result);
            imageUrl ??= data.url;
            const nextFrame = [other, creator][results.length - 1];
            if (nextFrame) {
                run(nextFrame, `readImage('${imageUrl}',
                    result => parent.postMessage({ result }, '*'));`);
            }
        });
        run(creator, `
            const url = createImageUrl();
            readImage(url, color => parent.postMessage(
                { url, result: url.split('/')[0] + ' ' + color }, '*'));
        `);
        "#,
    )
    .unwrap();

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(results.length)",
        "3",
        "all three documents should answer",
    )
    .await;
    assert_eq!(
        vm.eval("results.join('|')").unwrap(),
        "blob:null 255,0,0,255|image load failed|image load failed"
    );
}

#[tokio::test]
async fn canvas_draw_image_isolates_blob_pixels_of_storage_partitions() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    // Each page has a browser context of its own.
    let mut creator = canvas_page("https://canvas-blob-partition.test/", &loader);
    let mut other = canvas_page("https://canvas-blob-partition.test/", &loader);
    let url = creator.eval("createImageUrl()").unwrap();
    assert_eq!(read_image(&mut other, &loader, &url, false).await, FAILED);
    assert_eq!(read_image(&mut creator, &loader, &url, false).await, RED);
}

#[tokio::test]
async fn canvas_draw_image_isolates_blob_pixels_that_stylesheets_share() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let functions = serde_json::to_string(IMAGE_FUNCTIONS).unwrap();

    for commands in [&["paint", "read"][..], &["read", "paint", "read"]] {
        let mut vm = canvas_page("https://canvas-shared-blob.test/", &loader);
        vm.eval(&format!("globalThis.functions = {functions}; ''"))
            .unwrap();
        vm.eval(
            r#"
            globalThis.messages = [];
            addEventListener('message', ({ data }) => messages.push(data));
            globalThis.addFrame = url => {
                const frame = document.createElement('iframe');
                frame.sandbox = 'allow-scripts';
                frame.srcdoc = `<body><script>${functions}
                    const url = ${url};
                    addEventListener('message', ({ data }) => {
                        if (data === 'paint') {
                            document.body.style.background = 'url(' + url + ')';
                        } else {
                            readImage(url, result => parent.postMessage(result, '*'));
                        }
                    });
                    parent.postMessage(url, '*');
                <\/script>`;
                document.body.append(frame);
            };
            globalThis.sendToLastFrame = command => {
                [...document.querySelectorAll('iframe')].at(-1)
                    .contentWindow.postMessage(command, '*');
            };
            "#,
        )
        .unwrap();

        // The first document creates the URL, the second one only gets its text.
        let mut url_expression = "createImageUrl()".to_owned();
        for (failed_images, expected) in [(0, RED), (1, FAILED)] {
            vm.eval(&format!("addFrame({url_expression:?})")).unwrap();
            let url = take_frame_message(&mut vm, &loader).await;
            url_expression = format!("'{url}'");

            for command in commands {
                vm.eval(&format!("sendToLastFrame('{command}')")).unwrap();
                if *command == "paint" {
                    wait_for_css_images(&mut vm, &loader, 1, failed_images).await;
                } else {
                    assert_eq!(
                        take_frame_message(&mut vm, &loader).await,
                        expected,
                        "{failed_images} failed images, {commands:?}"
                    );
                }
            }
        }
    }
}

async fn take_frame_message(
    vm: &mut PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) -> String {
    advance_page_task_executor_until_eval_equals(
        vm,
        loader,
        "String(messages.length)",
        "1",
        "the frame should answer",
    )
    .await;

    vm.eval("messages.pop()").unwrap()
}

async fn wait_for_css_images(
    vm: &mut PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
    expected_ready: usize,
    expected_failed: usize,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))
            .unwrap()
            .unwrap();
        let (_, _, ready, failed, _) = vm.css_image_resource_observability_for_test();
        if (ready, failed) == (expected_ready, expected_failed) {
            return;
        }

        tokio::time::timeout_at(
            deadline,
            wait_for_one_selected_page_task_executor_test_turn(vm, loader),
        )
        .await
        .unwrap_or_else(|_| panic!("{ready} images are ready and {failed} failed"))
        .unwrap();
    }
}
