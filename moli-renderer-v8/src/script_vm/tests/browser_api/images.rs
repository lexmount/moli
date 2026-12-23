use super::*;
mod input_image;
mod natural_dimensions;
mod picture_types;
mod source_sizes;
use moli_layout::LayoutImageContent;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

mod canvas;
mod fallback;
mod resource_cache;

const FOREIGN_OBJECT_IMAGE: &str = r#"
    document.body.innerHTML = `<svg width="100" height="100">
        <g><foreignObject width="100" height="100">
            <img xmlns="http://www.w3.org/1999/xhtml" id="embedded">
        </foreignObject></g>
    </svg>`;
    globalThis.image = document.getElementById('embedded');
"#;

const ONE_BY_ONE_GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

fn one_by_one_gif_response_body() -> crate::runtime::RendererSyntheticResponseBody {
    crate::runtime::RendererSyntheticResponseBody::from_bytes(ONE_BY_ONE_GIF.to_vec())
}

type ImageResponseServer = (
    String,
    tokio::sync::oneshot::Receiver<String>,
    tokio::task::JoinHandle<()>,
);

async fn spawn_image_response_server(
    status_line: &str,
    content_type: &str,
    body: &'static [u8],
) -> ImageResponseServer {
    spawn_image_response_with_headers(status_line, &[("Content-Type", content_type)], body).await
}

async fn spawn_image_response_with_headers(
    status_line: &str,
    headers: &[(&str, &str)],
    body: &'static [u8],
) -> ImageResponseServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind image response server");
    let addr = listener.local_addr().expect("image response server addr");
    let (request_tx, request_rx) = tokio::sync::oneshot::channel();
    let mut head = format!("HTTP/1.1 {status_line}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept image request");
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let count = stream.read(&mut chunk).await.expect("read image request");
            assert_ne!(count, 0, "image request ended before its header");
            request.extend_from_slice(&chunk[..count]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8_lossy(&request).into_owned();
        let _ = request_tx.send(request);
        stream
            .write_all(head.as_bytes())
            .await
            .expect("write image response head");
        stream
            .write_all(body)
            .await
            .expect("write image response body");
    });
    (format!("http://{addr}"), request_rx, server)
}

async fn wait_for_and_apply_image_completions(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
) {
    wait_for_one_page_resource_completion_executor_test_turn(page, "image request").await;
    while page
        .apply_one_page_resource_terminal_owner_admission()
        .expect("ready image resource completion should apply through its Page owner")
    {}
}

async fn run_next_image_event_task(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
    label: &str,
) {
    assert!(
        !page.has_ready_timeout(),
        "{label}: image terminal event must not create a synthetic Page timer"
    );
    wait_for_image_event_task(page, label).await;
    assert!(
        page.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            loader,
        )
        .await
        .unwrap_or_else(|error| panic!("{label}: {error:#}")),
        "{label}: DOM-manipulation source should retain the image event task"
    );
}

async fn wait_for_image_event_task(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    label: &str,
) {
    wait_for_image_task(page, PageDomManipulationTestFamily::ImageLoadEvent, label).await;
}

async fn wait_for_image_task(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    family: PageDomManipulationTestFamily,
    label: &str,
) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !page.has_ready_dom_manipulation_family_for_test(family) {
            assert!(
                page.wait_for_task_executor_work_arrival().await,
                "{label}: task route closed"
            );
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: task did not arrive"));
}

// Drain only pixel completions. A second image can still be waiting on its network response.
pub(in crate::script_vm::tests) async fn finish_image_decodes(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    use PageDomManipulationTestFamily::ImageDecode;
    while page
        ._context_host
        .borrow()
        .has_image_decode_completion_pending()
    {
        wait_for_image_task(page, ImageDecode, "image decode").await;
        assert!(
            page.run_one_dom_manipulation_task_executor_turn(ImageDecode, loader)
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn canvas_demand_decodes_accepted_http_response_with_mock_layout() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://canvas-image.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(r#"
        const image=document.createElement('img');image.id='canvas-source';
        (document.body || document.documentElement || document).appendChild(image);image.src='/accepted.png';
    "#).unwrap();
    let requests = vm.take_pending_subresource_fetch_infos();
    assert_eq!(requests.len(), 1);
    let pixels = moli_image::RgbaImage::try_new(1, 1, vec![0, 255, 0, 255]).unwrap();
    let encoded = moli_image::encode_png(&pixels).unwrap();
    vm.fulfill_pending_subresource_fetch(
        requests[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/png".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(encoded.bytes),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "accepted HTTP image").await;
    let handle = vm
        .document_runtime
        .get_element_by_id("canvas-source")
        .unwrap();
    assert!(
        vm._context_host
            .borrow()
            .ready_image_for_layout(handle)
            .is_none(),
        "metadata-only loads must not eagerly decode for Mock layout"
    );
    assert_eq!(
        vm.eval(
            r#"
        const context=new OffscreenCanvas(1,1).getContext('2d');
        context.drawImage(image,0,0);
        JSON.stringify(Array.from(context.getImageData(0,0,1,1).data))
    "#
        )
        .unwrap(),
        "[0,255,0,255]"
    );
    assert!(matches!(
        vm._context_host
            .borrow()
            .ready_image_for_layout(handle)
            .map(|resource| resource.content),
        Some(LayoutImageContent::Raster(_))
    ));
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "canvas must use the accepted response instead of refetching its URL"
    );
}

#[tokio::test]
async fn image_complete_starts_a_new_pending_load_inside_the_previous_load_handler() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-completion.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__reloadImage = new Image();
            globalThis.__reloadStates = [];
            let reloads = 0;
            __reloadImage.onload = () => {
              __reloadStates.push(`load:${__reloadImage.complete}`);
              if (++reloads === 1) {
                __reloadImage.src = '/second.gif';
                __reloadStates.push(`changed:${__reloadImage.complete}`);
              }
            };
            __reloadImage.src = '/first.gif';
            __reloadImage.complete
            "#,
        )
        .unwrap(),
        "false"
    );
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        first[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "first completion before source change").await;
    assert_eq!(
        vm.eval("__reloadStates.join('|')").unwrap(),
        "load:true|changed:false"
    );
    let second = vm.take_pending_subresource_fetch_infos();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].url.path(), "/second.gif");
    assert_eq!(vm.eval("__reloadImage.complete").unwrap(), "false");
    vm.fulfill_pending_subresource_fetch(
        second[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    assert_eq!(vm.eval("__reloadImage.complete").unwrap(), "true");
    run_next_image_event_task(&mut vm, &loader, "replacement image completion").await;
    assert_eq!(
        vm.eval("__reloadStates.join('|')").unwrap(),
        "load:true|changed:false|load:true"
    );
}

#[tokio::test]
async fn available_image_installs_metadata_synchronously_and_dispatches_load_as_a_task() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://available-image.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval("globalThis.__availablePreload = new Image(); __availablePreload.src = '/shared.gif';")
        .unwrap();
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        first[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "available image preload").await;
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__availableImage = new Image();
            globalThis.__availableEvents = [];
            globalThis.__availableDecode = 'pending';
            __availableImage.onload = () => __availableEvents.push('load');
            __availableImage.onerror = () => __availableEvents.push('error');
            __availableImage.src = '/shared.gif';
            const immediate = [__availableImage.complete, __availableImage.naturalWidth,
              __availableImage.naturalHeight, __availableEvents.length].join(':');
            __availableImage.decode().then(() => __availableDecode = 'resolve',
              error => __availableDecode = error.name);
            immediate
            "#,
        )
        .unwrap(),
        "true:1:1:0"
    );
    assert_eq!(vm.eval("__availableDecode").unwrap(), "pending");
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    run_next_image_event_task(&mut vm, &loader, "reused available image load event").await;
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("__availableDecode").unwrap(), "resolve");
    assert_eq!(vm.eval("__availableEvents.join('|')").unwrap(), "load");
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
}

#[tokio::test]
async fn image_decode_queues_vector_success_and_pending_request_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://decode-timing.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval("globalThis.vector = new Image(); vector.src = '/vector.svg'")
        .unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/svg+xml".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/>"#.to_vec(),
        ),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "load SVG").await;
    vm.eval(
        r#"
        globalThis.results = [];
        const record = img => img.decode().then(
          value => results.push(String(value)), error => results.push(error.name)
        );
        record(vector);
        const changing = new Image();
        changing.src = '/pending.gif';
        record(changing);
        queueMicrotask(() => { changing.src = vector.src; });
        const inactive = document.implementation.createHTMLDocument().createElement('img');
        record(inactive);
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("results.join('|')").unwrap(), "EncodingError");
    // Loading the replacement can queue a load event between the two
    // decode tasks. Let the page run them in the order they were posted.
    for (length, expected) in [
        ("2", "EncodingError|undefined"),
        ("3", "EncodingError|undefined|EncodingError"),
    ] {
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "results.length",
            length,
            "vector decode and cached replacement",
        )
        .await;
        assert_eq!(vm.eval("results.join('|')").unwrap(), expected);
    }
    assert!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test()
            .is_empty()
    );
}

#[tokio::test]
async fn image_decode_keeps_the_loaded_resource_after_the_document_base_url_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-current-resource.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        if (!document.documentElement) document.appendChild(document.createElement('html'));
        if (!document.head) document.documentElement.prepend(document.createElement('head'));
        globalThis.__imageBase = document.createElement('base');
        __imageBase.href = '/first/';
        document.head.appendChild(__imageBase);
        globalThis.__baseImage = new Image();
        __baseImage.src = 'pixel.gif';
        "#,
    )
    .unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].url.path(), "/first/pixel.gif");
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "image at the original base URL").await;
    assert_eq!(
        vm.eval(
            r#"
            __imageBase.href = '/second/';
            globalThis.__baseImageDecode = 'pending';
            __baseImage.decode().then(() => __baseImageDecode = 'resolve',
              error => __baseImageDecode = error.name);
            [__baseImage.src, __baseImage.currentSrc].join('|')
            "#,
        )
        .unwrap(),
        "https://image-current-resource.test/second/pixel.gif|https://image-current-resource.test/first/pixel.gif"
    );
    assert_eq!(vm.eval("__baseImageDecode").unwrap(), "pending");
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("__baseImageDecode").unwrap(), "resolve");
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
}

#[tokio::test]
async fn available_image_cannot_bypass_a_new_csp_for_load_or_decode() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://available-image-csp.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval("globalThis.__cspImagePreload = new Image(); __cspImagePreload.src = '/shared.gif';")
        .unwrap();
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        first[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "image before CSP restriction").await;
    assert_eq!(
        vm.eval(
            r#"
            if (!document.documentElement) document.appendChild(document.createElement('html'));
            if (!document.head) document.documentElement.prepend(document.createElement('head'));
            const restriction = document.createElement('meta');
            restriction.httpEquiv = 'Content-Security-Policy';
            restriction.content = "img-src 'none'";
            document.head.appendChild(restriction);
            globalThis.__cspImage = new Image();
            globalThis.__cspImageEvents = [];
            globalThis.__cspImageDecode = 'pending';
            __cspImage.onload = () => __cspImageEvents.push('load');
            __cspImage.onerror = () => __cspImageEvents.push('error');
            __cspImage.src = '/shared.gif';
            __cspImage.decode().then(() => __cspImageDecode = 'resolve',
              error => __cspImageDecode = `reject:${error.name}`);
            [__cspImage.complete, __cspImage.naturalWidth, __cspImageEvents.length].join(':')
            "#,
        )
        .unwrap(),
        "true:0:0"
    );
    assert_eq!(vm.eval("__cspImageDecode").unwrap(), "reject:EncodingError");
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    run_next_image_event_task(&mut vm, &loader, "blocked available image event").await;
    assert_eq!(vm.eval("__cspImageEvents.join('|')").unwrap(), "error");
    assert_eq!(vm.eval("__cspImageDecode").unwrap(), "reject:EncodingError");
}

#[tokio::test]
async fn image_decode_does_not_wait_for_another_elements_request() {
    for cross_origin in ["unset", "anonymous"] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-decode-owner.test/page.html",
            &loader,
        );
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(&format!("globalThis.__decodeCors = '{cross_origin}'"))
            .unwrap();
        vm.eval(
            r#"
            globalThis.__pendingDecodeImage = new Image();
            globalThis.__pendingDecode = 'pending';
            globalThis.__pendingDecodeEvents = [];
            if (__decodeCors === 'anonymous') __pendingDecodeImage.crossOrigin = 'anonymous';
            __pendingDecodeImage.onload = () => __pendingDecodeEvents.push('load');
            __pendingDecodeImage.onerror = () => __pendingDecodeEvents.push('error');
            __pendingDecodeImage.src = '/shared.gif';
            __pendingDecodeImage.decode().then(() => __pendingDecode = 'fulfilled',
              error => __pendingDecode = error.name);
            "#,
        )
        .unwrap();
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1, "{cross_origin}");
        assert_eq!(vm.eval("__pendingDecode").unwrap(), "pending");

        vm.eval(
            r#"
            if (!document.documentElement) document.appendChild(document.createElement('html'));
            if (!document.head) document.documentElement.prepend(document.createElement('head'));
            const restriction = document.createElement('meta');
            restriction.httpEquiv = 'Content-Security-Policy';
            restriction.content = "img-src 'none'";
            document.head.appendChild(restriction);
            globalThis.__blockedDecodeImage = new Image();
            globalThis.__blockedDecode = 'pending';
            globalThis.__blockedDecodeEvents = [];
            if (__decodeCors === 'anonymous') __blockedDecodeImage.crossOrigin = 'anonymous';
            __blockedDecodeImage.onload = () => __blockedDecodeEvents.push('load');
            __blockedDecodeImage.onerror = () => __blockedDecodeEvents.push('error');
            __blockedDecodeImage.src = '/shared.gif';
            __blockedDecodeImage.decode().then(() => __blockedDecode = 'fulfilled',
              error => __blockedDecode = error.name);
            "#,
        )
        .unwrap();
        assert_eq!(
            vm.eval("__blockedDecode").unwrap(),
            "EncodingError",
            "{cross_origin}: the blocked image must reject before the other response arrives"
        );
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        run_next_image_event_task(&mut vm, &loader, "blocked image decode event").await;
        assert_eq!(vm.eval("__blockedDecodeEvents.join('|')").unwrap(), "error");

        vm.eval(
            r#"
            globalThis.__decodeAfterError = 'pending';
            __blockedDecodeImage.decode().then(() => __decodeAfterError = 'fulfilled',
              error => __decodeAfterError = error.name);
            "#,
        )
        .unwrap();
        assert_eq!(vm.eval("__decodeAfterError").unwrap(), "EncodingError");
        assert_eq!(vm.eval("__pendingDecode").unwrap(), "pending");
        assert_eq!(vm.eval("__pendingDecodeEvents.length").unwrap(), "0");

        vm.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "independent pending image decode").await;
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(vm.eval("__pendingDecode").unwrap(), "fulfilled");
        assert_eq!(vm.eval("__pendingDecodeEvents.join('|')").unwrap(), "load");
        assert_eq!(vm.eval("__blockedDecode").unwrap(), "EncodingError");
        assert_eq!(vm.eval("__decodeAfterError").unwrap(), "EncodingError");
        assert_eq!(vm.eval("__blockedDecodeEvents.join('|')").unwrap(), "error");
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    }
}

#[tokio::test]
async fn image_decode_observes_insertions_after_its_initial_microtask() {
    for source_attribute in ["src", "srcset"] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-decode-microtask.test/page.html",
            &loader,
        );
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(&format!(
            "globalThis.__decodeSourceAttribute = '{source_attribute}'"
        ))
        .unwrap();
        vm.eval(
            r#"
            if (!document.documentElement) document.appendChild(document.createElement('html'));
            if (!document.body) document.documentElement.appendChild(document.createElement('body'));
            globalThis.__initialDecodeImage = new Image();
            globalThis.__beforeSource = 'pending';
            __initialDecodeImage.decode().then(() => __beforeSource = 'fulfilled',
              error => __beforeSource = error.name);
            globalThis.__initialDecode = 'pending';
            __initialDecodeImage[__decodeSourceAttribute] = '/initial.gif';
            __initialDecodeImage.decode().then(() => __initialDecode = 'fulfilled',
              error => __initialDecode = error.name);
            document.body.appendChild(__initialDecodeImage);
            "#,
        )
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1, "{source_attribute}");
        assert_eq!(
            vm.eval("__beforeSource").unwrap(),
            "EncodingError",
            "{source_attribute}: an earlier decode must not adopt a later image request"
        );
        assert_eq!(
            vm.eval("__initialDecode").unwrap(),
            "pending",
            "{source_attribute}: insertion must not inspect the request before its update microtask"
        );
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "initial image decode microtask").await;
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(vm.eval("__initialDecode").unwrap(), "fulfilled");

        vm.eval(
            r#"
            globalThis.__cachedDecodeImage = new Image();
            globalThis.__cachedDecode = 'pending';
            __cachedDecodeImage[__decodeSourceAttribute] = '/initial.gif';
            __cachedDecodeImage.decode().then(() => __cachedDecode = 'fulfilled',
              error => __cachedDecode = error.name);
            document.body.appendChild(__cachedDecodeImage);
            "#,
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "cached image decode microtask").await;
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(vm.eval("__cachedDecode").unwrap(), "fulfilled");
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    }
}

#[tokio::test]
async fn image_decode_keeps_owning_a_request_after_in_flight_picture_reuse() {
    for cross_origin in ["unset", "anonymous"] {
        for second_fails in [false, true] {
            let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
            loader.set_image_fetch_enabled(true);
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://image-decode-in-flight.test/page.html",
                &loader,
            );
            vm.set_fetch_subresource_interception(
                crate::types::SubresourceInterceptionClasses::for_resource_type(
                    crate::types::SubresourceResourceType::Image,
                ),
            );
            vm.eval(&format!("globalThis.__reuseCors = '{cross_origin}'"))
                .unwrap();
            vm.eval(
                r#"
                globalThis.__reuseFirst = new Image();
                globalThis.__reuseFirstDecode = 'pending';
                if (__reuseCors === 'anonymous') __reuseFirst.crossOrigin = 'anonymous';
                __reuseFirst.src = '/shared.gif';
                __reuseFirst.decode().then(() => __reuseFirstDecode = 'fulfilled',
                  error => __reuseFirstDecode = error.name);
                "#,
            )
            .unwrap();
            let first = vm.take_pending_subresource_fetch_infos();
            assert_eq!(first.len(), 1);
            vm.eval(
                r#"
                if (!document.documentElement) document.appendChild(document.createElement('html'));
                if (!document.body) document.documentElement.appendChild(document.createElement('body'));
                const picture = document.createElement('picture');
                document.body.appendChild(picture);
                globalThis.__reuseSecond = new Image();
                globalThis.__reuseSecondDecode = 'pending';
                globalThis.__reuseSecondEvents = [];
                if (__reuseCors === 'anonymous') __reuseSecond.crossOrigin = 'anonymous';
                __reuseSecond.onload = () => __reuseSecondEvents.push('load');
                __reuseSecond.onerror = () => __reuseSecondEvents.push('error');
                __reuseSecond.src = '/shared.gif';
                __reuseSecond.decode().then(() => __reuseSecondDecode = 'fulfilled',
                  error => __reuseSecondDecode = error.name);
                picture.appendChild(__reuseSecond);
                "#,
            )
            .unwrap();
            let second = vm.take_pending_subresource_fetch_infos();
            assert_eq!(second.len(), 1);
            assert_ne!(first[0].internal_id, second[0].internal_id);
            assert_eq!(vm.eval("__reuseFirstDecode").unwrap(), "pending");
            assert_eq!(vm.eval("__reuseSecondDecode").unwrap(), "pending");
            let body = if second_fails {
                crate::runtime::RendererSyntheticResponseBody::from_bytes(b"invalid image".to_vec())
            } else {
                one_by_one_gif_response_body()
            };
            vm.fulfill_pending_subresource_fetch(
                second[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                body,
            )
            .unwrap();
            run_next_image_event_task(&mut vm, &loader, "second image in-flight reuse").await;
            finish_image_decodes(&mut vm, &loader).await;
            let (decode, event) = if second_fails {
                ("EncodingError", "error")
            } else {
                ("fulfilled", "load")
            };
            assert_eq!(vm.eval("__reuseSecondDecode").unwrap(), decode);
            assert_eq!(vm.eval("__reuseSecondEvents.join('|')").unwrap(), event);
            assert_eq!(vm.eval("__reuseFirstDecode").unwrap(), "pending");
            vm.fulfill_pending_subresource_fetch(
                first[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut vm, &loader, "first image in-flight reuse").await;
            finish_image_decodes(&mut vm, &loader).await;
            assert_eq!(vm.eval("__reuseFirstDecode").unwrap(), "fulfilled");
            assert_eq!(vm.eval("__reuseSecondDecode").unwrap(), decode);
            assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        }
    }
}

async fn check_child_image_document_navigation(
    vm: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    vm.eval(include_str!("image_document_navigation.js"))
        .unwrap();
    // A replacement image can queue its load event before its decode
    // completion. Dispatch both in page order on the navigation's loader.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while vm
        .eval_without_microtask_checkpoint_for_test("__imageDocumentNavigation.complete")
        .unwrap()
        != "true"
    {
        wait_for_one_selected_page_task_executor_test_turn_until(vm, loader, deadline)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "image document navigation stalled: {error:#} ({})",
                    vm.eval_without_microtask_checkpoint_for_test(
                        "JSON.stringify(__imageDocumentNavigation)"
                    )
                    .unwrap()
                )
            });
    }
    assert_eq!(
        vm.eval("__imageDocumentNavigation.error || ''").unwrap(),
        ""
    );
    assert_eq!(
        vm.eval("__imageDocumentNavigation.checks.length").unwrap(),
        "13"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__imageDocumentNavigation.checks.filter(check => !check.passed))")
            .unwrap(),
        "[]"
    );
}

#[tokio::test]
async fn child_image_documents_use_native_response_bytes_without_optional_image_fetching() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-documents.test/",
        &loader,
    );
    check_child_image_document_navigation(&mut vm, &loader).await;
}

#[tokio::test]
async fn child_image_document_response_does_not_bypass_policy_for_later_src_mutations() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-document-csp.test/",
        &loader,
    );
    vm.eval(
        r#"
        const meta = document.createElement('meta');
        meta.httpEquiv = 'Content-Security-Policy';
        meta.content = "img-src 'none'";
        document.head.appendChild(meta);
        globalThis.__imageDocumentDenyImages = true;
    "#,
    )
    .unwrap();
    check_child_image_document_navigation(&mut vm, &loader).await;
}

#[tokio::test]
async fn same_value_image_attributes_deliver_load_through_shared_dom_setters() {
    let assignments = [
        (
            "property",
            "__repeatImage[__repeatAttribute] = __repeatImage.getAttribute(__repeatAttribute)",
        ),
        (
            "setAttribute",
            "__repeatImage.setAttribute(__repeatAttribute, __repeatImage.getAttribute(__repeatAttribute))",
        ),
        (
            "setAttributeNS",
            "__repeatImage.setAttributeNS(null, __repeatAttribute, __repeatImage.getAttribute(__repeatAttribute))",
        ),
        (
            "Attr.value",
            "__repeatImage.getAttributeNode(__repeatAttribute).value = __repeatImage.getAttribute(__repeatAttribute)",
        ),
        (
            "Attr.nodeValue",
            "__repeatImage.getAttributeNode(__repeatAttribute).nodeValue = __repeatImage.getAttribute(__repeatAttribute)",
        ),
        (
            "Attr.textContent",
            "__repeatImage.getAttributeNode(__repeatAttribute).textContent = __repeatImage.getAttribute(__repeatAttribute)",
        ),
        (
            "setAttributeNode",
            "{ const attr = document.createAttribute(__repeatAttribute); attr.value = __repeatImage.getAttribute(__repeatAttribute); __repeatImage.setAttributeNode(attr); }",
        ),
        (
            "NamedNodeMap.setNamedItem",
            "{ const attr = document.createAttribute(__repeatAttribute); attr.value = __repeatImage.getAttribute(__repeatAttribute); __repeatImage.attributes.setNamedItem(attr); }",
        ),
    ];
    for attribute in ["src", "srcset", "sizes"] {
        for (method, assignment) in assignments {
            let label = format!("{attribute}/{method}");
            let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
            loader.set_image_fetch_enabled(true);
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://repeat-image-attribute.test/page.html",
                &loader,
            );
            vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
            vm.set_fetch_subresource_interception(
                crate::types::SubresourceInterceptionClasses::for_resource_type(
                    crate::types::SubresourceResourceType::Image,
                ),
            );
            vm.eval(&format!(
                r#"
                globalThis.__repeatAttribute = {attribute:?};
                globalThis.__repeatImage = new Image();
                globalThis.__repeatEvents = [];
                __repeatImage.onload = () => __repeatEvents.push('load');
                __repeatImage.onerror = () => __repeatEvents.push('error');
                __repeatImage.src = '/shared.gif';
                if (__repeatAttribute !== 'src') __repeatImage.srcset = '/shared.gif 1x';
                if (__repeatAttribute === 'sizes') __repeatImage.sizes = '100vw';
                "#
            ))
            .unwrap();
            let first = vm.take_pending_subresource_fetch_infos();
            assert_eq!(first.len(), 1, "{label}: initial request");
            vm.fulfill_pending_subresource_fetch(
                first[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut vm, &loader, &label).await;
            assert_eq!(
                vm.eval("__repeatEvents.join('|')").unwrap(),
                "load",
                "{label}"
            );
            assert_eq!(
                vm.eval(&format!(
                    r#"
                    __repeatEvents.length = 0;
                    globalThis.__repeatDecodes = [];
                    __repeatImage.decode().then(() => __repeatDecodes.push('before'),
                      error => __repeatDecodes.push(error.name));
                    {assignment};
                    __repeatImage.decode().then(() => __repeatDecodes.push('after'),
                      error => __repeatDecodes.push(error.name));
                    __repeatEvents.length
                    "#
                ))
                .unwrap(),
                "0",
                "{label}: load must be delivered as a task"
            );
            assert!(
                vm.take_pending_subresource_fetch_infos().is_empty(),
                "{label}: reuse the available image"
            );
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "__repeatEvents.length === 1 && __repeatDecodes.length === 2",
                "true",
                &label,
            )
            .await;
            assert_eq!(
                vm.eval("__repeatEvents.join('|')").unwrap(),
                "load",
                "{label}"
            );
            assert_eq!(
                vm.eval("__repeatDecodes.sort().join('|')").unwrap(),
                "after|before",
                "{label}"
            );
            assert_eq!(vm.eval("[__repeatImage.complete, __repeatImage.naturalWidth, __repeatImage.naturalHeight].join(':')").unwrap(), "true:1:1", "{label}");
            assert!(
                vm.take_pending_subresource_fetch_infos().is_empty(),
                "{label}: no duplicate fetch after load"
            );
        }
    }
}

#[tokio::test]
async fn image_attribute_updates_ignore_unrelated_attributes_and_unchanged_cors_modes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://irrelevant-image-attribute.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        globalThis.__unchangedImage = new Image();
        globalThis.__unchangedEvents = [];
        __unchangedImage.onload = () => __unchangedEvents.push('load');
        __unchangedImage.onerror = () => __unchangedEvents.push('error');
        __unchangedImage.crossOrigin = 'anonymous';
        __unchangedImage.src = '/unchanged.gif';
        "#,
    )
    .unwrap();
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(
        &mut vm,
        &loader,
        "control image before irrelevant assignments",
    )
    .await;
    for assignment in [
        "__unchangedImage.crossOrigin = 'anonymous'",
        "__unchangedImage.crossOrigin = 'invalid-but-still-anonymous'",
        "__unchangedImage.setAttributeNS('urn:image-control', 'p:src', '/foreign.gif')",
        "__unchangedImage.setAttributeNS('urn:image-control', 'p:src', '/foreign.gif')",
        "__unchangedImage.alt = 'description'",
        "__unchangedImage.alt = 'description'",
        "__unchangedImage.removeAttribute('sizes')",
    ] {
        vm.eval(&format!("__unchangedEvents.length = 0; {assignment};"))
            .unwrap();
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "{assignment}"
        );
        assert!(
            !vm.run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::ImageLoadEvent,
                &loader
            )
            .await
            .unwrap(),
            "{assignment}: irrelevant assignment must not queue load"
        );
        assert_eq!(
            vm.eval("__unchangedEvents.length").unwrap(),
            "0",
            "{assignment}"
        );
        assert_eq!(
            vm.eval("[__unchangedImage.complete, __unchangedImage.naturalWidth].join(':')")
                .unwrap(),
            "true:1",
            "{assignment}"
        );
    }
}

#[tokio::test]
async fn image_referrer_policy_state_changes_use_shared_attribute_mutation_paths() {
    for assignment in [
        "__policyImage.referrerPolicy = 'origin'",
        "__policyImage.setAttribute('referrerpolicy', 'origin')",
        "__policyImage.setAttributeNS(null, 'referrerpolicy', 'origin')",
        "__policyImage.getAttributeNode('referrerpolicy').value = 'origin'",
        "__policyImage.getAttributeNode('referrerpolicy').nodeValue = 'origin'",
        "__policyImage.getAttributeNode('referrerpolicy').textContent = 'origin'",
        "{ const attr = document.createAttribute('referrerpolicy'); attr.value = 'origin'; __policyImage.setAttributeNode(attr); }",
        "{ const attr = document.createAttribute('referrerpolicy'); attr.value = 'origin'; __policyImage.attributes.setNamedItem(attr); }",
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-referrer-state.test/page.html",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(
            r#"
            globalThis.__policyImage = new Image();
            globalThis.__policyEvents = [];
            __policyImage.onload = () => __policyEvents.push('load');
            __policyImage.onerror = () => __policyEvents.push('error');
            __policyImage.referrerPolicy = 'no-referrer';
            __policyImage.src = '/available.gif';
        "#,
        )
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1, "{assignment}: initial request");
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "initial referrer policy image").await;
        assert_eq!(vm.eval("__policyEvents.join('|')").unwrap(), "load");
        assert_eq!(
            vm.eval(&format!(
                "__policyEvents.length = 0; {assignment}; __policyEvents.length"
            ))
            .unwrap(),
            "0"
        );
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "reuse the available image"
        );
        run_next_image_event_task(&mut vm, &loader, assignment).await;
        assert_eq!(
            vm.eval("__policyEvents.join('|')").unwrap(),
            "load",
            "{assignment}"
        );
        assert_eq!(vm.eval("[__policyImage.referrerPolicy, __policyImage.complete, __policyImage.naturalWidth].join(':')").unwrap(), "origin:true:1", "{assignment}");
    }
}

#[tokio::test]
async fn unchanged_image_referrer_policy_states_do_not_queue_load_events() {
    for (initial, mutation) in [
        (None, "__policyImage.referrerPolicy = 'invalid'"),
        (None, "__policyImage.referrerPolicy = ''"),
        (Some(""), "__policyImage.referrerPolicy = 'invalid'"),
        (
            Some("no-referrer"),
            "__policyImage.referrerPolicy = 'NO-REFERRER'",
        ),
        (
            Some(" origin "),
            "__policyImage.referrerPolicy = 'other-invalid'",
        ),
        (
            Some("no-referrer, unsafe-url"),
            "__policyImage.removeAttribute('referrerpolicy')",
        ),
        (
            Some("no-referrer"),
            "__policyImage.setAttributeNS('urn:example', 'p:referrerpolicy', 'origin')",
        ),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-referrer-noop.test/page.html",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval("globalThis.__policyImage = new Image(); globalThis.__policyEvents = []; __policyImage.onload = () => __policyEvents.push('load'); __policyImage.onerror = () => __policyEvents.push('error');").unwrap();
        if let Some(initial) = initial {
            vm.eval(&format!(
                "__policyImage.setAttribute('referrerpolicy', {initial:?})"
            ))
            .unwrap();
        }
        vm.eval("__policyImage.src = '/ready.gif'").unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1);
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "referrer policy no-op setup").await;
        vm.eval(&format!("__policyEvents.length = 0; {mutation}"))
            .unwrap();
        assert!(
            !vm.run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::ImageLoadEvent,
                &loader,
            )
            .await
            .unwrap(),
            "{initial:?}: {mutation}"
        );
        assert_eq!(vm.eval("__policyEvents.length").unwrap(), "0");
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    }
}

#[tokio::test]
async fn image_requests_retain_element_and_document_referrer_policy_at_dispatch() {
    for (intercepted, element_policy, document_policy, expected) in [
        (false, Some("no-referrer"), Some("unsafe-url"), "none"),
        (false, Some("origin"), None, "origin"),
        (false, Some("ORIGIN"), None, "origin"),
        (false, Some(" no-referrer "), Some("no-referrer"), "none"),
        (
            false,
            Some("no-referrer, unsafe-url"),
            Some("no-referrer"),
            "none",
        ),
        (false, Some("unsafe-url"), Some("no-referrer"), "full"),
        (false, None, Some("origin"), "origin"),
        (false, None, None, "full"),
        (true, Some("no-referrer"), Some("unsafe-url"), "none"),
        (true, None, Some("origin"), "origin"),
    ] {
        let (base, request_rx, server) =
            spawn_image_response_server("200 OK", "image/gif", ONE_BY_ONE_GIF).await;
        let source = format!("{base}/folder/page.html?query=1#fragment");
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(&source, &loader);
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(if intercepted {
            crate::types::SubresourceInterceptionClasses::IMAGE
        } else {
            crate::types::SubresourceInterceptionClasses::NONE
        });
        vm.eval("globalThis.__policyImage = new Image(); globalThis.__policyEvents = []; __policyImage.onload = () => __policyEvents.push('load'); __policyImage.onerror = () => __policyEvents.push('error');").unwrap();
        if let Some(policy) = document_policy {
            vm.eval(&format!("globalThis.__policyMeta = document.createElement('meta'); __policyMeta.name = 'referrer'; __policyMeta.content = {policy:?}; document.head.appendChild(__policyMeta)")).unwrap();
        }
        if let Some(policy) = element_policy {
            vm.eval(&format!("__policyImage.referrerPolicy = {policy:?}"))
                .unwrap();
        }
        vm.eval("__policyImage.src = '/image.gif'").unwrap();
        if intercepted {
            let requests = vm.take_pending_subresource_fetch_infos();
            assert_eq!(requests.len(), 1);
            vm.eval(
                "__policyImage.referrerPolicy = 'unsafe-url'; __policyMeta.content = 'unsafe-url'",
            )
            .unwrap();
            assert!(
                vm.take_pending_subresource_fetch_infos().is_empty(),
                "policy mutations must retain the in-flight selected request"
            );
            vm.set_fetch_subresource_interception(
                crate::types::SubresourceInterceptionClasses::NONE,
            );
            vm.continue_pending_subresource_fetch(
                requests[0].internal_id,
                None,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();
        }
        let request = tokio::time::timeout(std::time::Duration::from_secs(2), request_rx)
            .await
            .unwrap()
            .unwrap();
        server.await.unwrap();
        let referrer = request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("referer").then(|| value.trim())
        });
        let expected = match expected {
            "none" => None,
            "origin" => Some(format!("{base}/")),
            "full" => Some(format!("{base}/folder/page.html?query=1")),
            _ => unreachable!(),
        };
        assert_eq!(
            referrer,
            expected.as_deref(),
            "{element_policy:?}/{document_policy:?}/intercepted={intercepted}"
        );
        wait_for_and_apply_image_completions(&mut vm).await;
        run_next_image_event_task(&mut vm, &loader, "referrer policy network image").await;
        assert_eq!(vm.eval("__policyEvents.join('|')").unwrap(), "load");
        assert_eq!(
            vm.eval("[__policyImage.complete, __policyImage.naturalWidth].join(':')")
                .unwrap(),
            "true:1"
        );
    }
}

#[tokio::test]
async fn picture_image_tree_mutations_leave_sibling_requests_unchanged() {
    for (setup, mutation, expected) in [
        (
            "",
            "picture.append(document.createElement('img'))",
            [0, 0, 0],
        ),
        (
            "",
            "picture.prepend(document.createElement('img'))",
            [0, 0, 0],
        ),
        ("", "picture.append(target)", [0, 0, 1]),
        ("", "picture.prepend(target)", [0, 0, 1]),
        ("", "picture.insertBefore(target, source)", [0, 0, 1]),
        ("picture.append(target)", "target.remove()", [0, 0, 1]),
        (
            "",
            "{const fragment = document.createDocumentFragment(); fragment.append(document.createElement('img'), document.createElement('img')); picture.append(fragment)}",
            [0, 0, 0],
        ),
    ] {
        let (mut vm, loader) = ready_picture_mutation_vm(setup).await;
        vm.eval(&format!(
            "{{const {{picture, source, target}} = __picture; {mutation};}}"
        ))
        .unwrap();
        assert_picture_mutation_loads(&mut vm, &loader, expected, mutation).await;
    }
}

#[tokio::test]
async fn picture_source_tree_mutations_update_all_sibling_images() {
    for (setup, mutation, expected) in [
        (
            "",
            "picture.prepend(document.createElement('source'))",
            [1, 1, 0],
        ),
        (
            "",
            "picture.append(document.createElement('source'))",
            [1, 1, 0],
        ),
        ("picture.prepend(source)", "source.remove()", [1, 1, 0]),
        ("", "source.remove()", [1, 1, 0]),
        ("picture.append(source)", "source.remove()", [1, 1, 0]),
        (
            "picture.append(source)",
            "document.body.moveBefore(source, null)",
            [1, 1, 0],
        ),
        ("other.append(target)", "other.append(source)", [1, 1, 1]),
        (
            "",
            "{const fragment = document.createDocumentFragment(); fragment.append(document.createElement('source'), document.createElement('source')); picture.append(fragment)}",
            [1, 1, 0],
        ),
        (
            "",
            "picture.append(document.createElementNS('http://www.w3.org/2000/svg', 'source'))",
            [0, 0, 0],
        ),
    ] {
        let (mut vm, loader) = ready_picture_mutation_vm(setup).await;
        vm.eval(&format!(
            "{{const {{picture, source, other}} = __picture; {mutation};}}"
        ))
        .unwrap();
        assert_picture_mutation_loads(&mut vm, &loader, expected, mutation).await;
    }
}

#[tokio::test]
async fn picture_source_attributes_update_only_following_images() {
    for attribute in ["srcset", "sizes", "media", "type", "width", "height"] {
        for (setup, expected) in [
            ("picture.prepend(source)", [1, 1, 0]),
            ("", [0, 1, 0]),
            ("picture.append(source)", [0, 0, 0]),
        ] {
            let (mut vm, loader) = ready_picture_mutation_vm(setup).await;
            // Setting even the same value counts; no candidate means the ready fallback is reused.
            vm.eval(&format!("__picture.source.setAttribute({attribute:?}, '')"))
                .unwrap();
            assert_picture_mutation_loads(&mut vm, &loader, expected, attribute).await;
        }
    }
    let (mut vm, loader) = ready_picture_mutation_vm("source.sizes = '100vw'").await;
    vm.eval("__picture.source.removeAttribute('sizes')")
        .unwrap();
    assert_picture_mutation_loads(&mut vm, &loader, [0, 1, 0], "remove sizes").await;
}

#[tokio::test]
async fn picture_source_attributes_ignore_namespaces_and_irrelevant_changes() {
    for (setup, mutation) in [
        (
            "",
            "source.setAttributeNS('urn:example', 'p:srcset', 'other.gif')",
        ),
        ("", "source.setAttribute('src', 'ignored.gif')"),
        ("", "source.className = 'changed'"),
        ("", "source.removeAttribute('sizes')"),
        (
            "document.body.append(source)",
            "source.srcset = 'other.gif'",
        ),
    ] {
        let (mut vm, loader) = ready_picture_mutation_vm(setup).await;
        vm.eval(&format!("{{const {{source}} = __picture; {mutation};}}"))
            .unwrap();
        assert_picture_mutation_loads(&mut vm, &loader, [0, 0, 0], mutation).await;
    }
}

#[tokio::test]
async fn picture_relevant_mutations_preserve_matching_in_flight_requests() {
    for mutation in [
        "picture.append(document.createElement('img'))",
        "picture.append(document.createElement('source'))",
        "source.remove()",
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://pending-picture-mutations.test/page.html",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(r#"
            const picture = document.createElement('picture'), source = document.createElement('source');
            const a = new Image(), b = new Image();
            document.body.append(picture); picture.append(a, b, source);
            globalThis.__picture = {picture, source, a, b};
            globalThis.__pictureLoads = [0, 0]; globalThis.__pictureDecodes = [];
            a.onload = () => __pictureLoads[0]++; b.onload = () => __pictureLoads[1]++;
            a.src = '/a.gif'; b.src = '/b.gif';
        "#).unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 2);
        vm.eval("for (const image of [a, b]) image.decode().then(() => __pictureDecodes.push('fulfilled'), error => __pictureDecodes.push(error.name))").unwrap();
        vm.eval(mutation).unwrap();
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "{mutation}: same selected requests must remain in flight"
        );
        assert_eq!(vm.eval("__pictureDecodes.length").unwrap(), "0");
        for request in requests {
            vm.fulfill_pending_subresource_fetch(
                request.internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
        }
        for _ in 0..2 {
            run_next_image_event_task(&mut vm, &loader, mutation).await;
        }
        assert_eq!(vm.eval("__pictureLoads.join(':')").unwrap(), "1:1");
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("__pictureDecodes.join(':')").unwrap(),
            "fulfilled:fulfilled"
        );
        assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    }
}

async fn ready_picture_mutation_vm(
    setup: &str,
) -> (
    crate::runtime::PageVmTaskExecutorTestHarness,
    crate::network::ResourceRequestClientOwner,
) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://picture-mutations.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(&format!(r#"
        const picture = document.createElement('picture'), other = document.createElement('picture');
        const source = document.createElement('source'); source.srcset = '';
        const a = new Image(), b = new Image(), target = new Image();
        a.id = 'picture-a'; b.id = 'picture-b'; target.id = 'picture-target';
        picture.append(a, source, b); document.body.append(picture, other, target);
        globalThis.__picture = {{picture, other, source, a, b, target}};
        globalThis.__pictureLoads = [0, 0, 0]; globalThis.__pictureErrors = [];
        for (const [index, image] of [a, b, target].entries()) {{
            image.onload = () => __pictureLoads[index]++;
            image.onerror = () => __pictureErrors.push(index);
        }}
        {setup};
        a.src = '/a.gif'; b.src = '/b.gif'; target.src = '/target.gif';
    "#)).unwrap();
    let requests = vm.take_pending_subresource_fetch_infos();
    assert_eq!(requests.len(), 3);
    for request in requests {
        vm.fulfill_pending_subresource_fetch(
            request.internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
    }
    for _ in 0..3 {
        run_next_image_event_task(&mut vm, &loader, "picture fixture image").await;
    }
    assert_eq!(vm.eval("__pictureLoads.join(':')").unwrap(), "1:1:1");
    vm.eval("__pictureLoads = [0, 0, 0]").unwrap();
    (vm, loader)
}

async fn assert_picture_mutation_loads(
    vm: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
    expected: [u32; 3],
    label: &str,
) {
    for _ in 0..expected.iter().sum::<u32>() {
        run_next_image_event_task(vm, loader, label).await;
    }
    assert_eq!(
        vm.eval("__pictureLoads.join(':')").unwrap(),
        format!("{}:{}:{}", expected[0], expected[1], expected[2]),
        "{label}"
    );
    assert_eq!(vm.eval("__pictureErrors.join(':')").unwrap(), "", "{label}");
    for id in ["picture-a", "picture-b"] {
        let handle = vm.document_runtime.get_element_by_id(id).unwrap();
        assert!(
            vm._context_host
                .borrow()
                .pending_image_load_event(handle)
                .is_none(),
            "{label}: no unexpected sibling load may remain queued"
        );
    }
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "{label}: reuse the ready resource"
    );
    assert!(
        !vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            loader,
        )
        .await
        .unwrap(),
        "{label}: no extra event task"
    );
}

#[tokio::test]
async fn render_image_decode_requires_both_real_layout_and_image_fetch() {
    let cases = [
        (moli_page_types::LayoutPolicy::Lazy, true, true),
        (moli_page_types::LayoutPolicy::Lazy, false, false),
        (moli_page_types::LayoutPolicy::Realtime, true, true),
        (moli_page_types::LayoutPolicy::Realtime, false, false),
        (moli_page_types::LayoutPolicy::Mock, true, false),
        (moli_page_types::LayoutPolicy::Mock, false, false),
    ];

    for (index, (layout_policy, image_fetch_enabled, expect_pixels)) in
        cases.into_iter().enumerate()
    {
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        loader.set_image_fetch_enabled(image_fetch_enabled);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            &format!("https://image-decode-gate-{index}.test/"),
            &loader,
        );
        vm.set_layout_policy(layout_policy);
        vm.eval(
            r#"
            (() => {
              const image = document.createElement("img");
              image.id = "decode-gate-image";
              globalThis.__decodeGateEvent = "pending";
              image.onload = () => { globalThis.__decodeGateEvent = "load"; };
              image.onerror = () => { globalThis.__decodeGateEvent = "error"; };
              (document.body || document.documentElement || document).appendChild(image);
              image.src = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
            })()
            "#,
        )
        .expect("decode gate image should start");

        run_next_image_event_task(&mut vm, &loader, "decode gate image event").await;
        assert_eq!(
            vm.eval("globalThis.__decodeGateEvent")
                .expect("decode gate event should be readable"),
            "load"
        );
        let image = vm
            .document_runtime
            .get_element_by_id("decode-gate-image")
            .expect("decode gate image handle");
        let host = vm._context_host.borrow();
        assert_eq!(host.image_resource_intrinsic_size(image), Some((1.0, 1.0)));
        assert_eq!(
            matches!(
                host.ready_image_for_layout(image)
                    .map(|ready| ready.content),
                Some(LayoutImageContent::Raster(_))
            ),
            expect_pixels,
            "layout={layout_policy:?}, image_fetch_enabled={image_fetch_enabled}"
        );
    }
}

#[tokio::test]
async fn realtime_layout_image_decode_commits_dimensions_before_load_callback() {
    use moli_page_types::LayoutPolicy;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://realtime-image.test/",
            &loader,
        );
        vm.set_layout_policy(policy);
        let before = vm.eval(
            r#"
            globalThis.image = document.createElement('img');
            image.style.display = 'block';
            document.body.append(image);
            image.onload = () => { globalThis.loadedWidth = image.offsetWidth; };
            image.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
            String(image.offsetWidth)
            "#,
        ).unwrap();
        assert_ne!(before, "1", "decode has not committed to the owner yet");
        let builds = vm.layout_pass_observability_for_test().1;
        let dom_version = vm._context_host.borrow().dom_host().dom_version();

        run_next_image_event_task(&mut vm, &loader, "intrinsic size commit").await;
        assert_eq!(vm.eval("String(image.naturalWidth)").unwrap(), "1");
        assert_eq!(
            vm._context_host.borrow().dom_host().dom_version(),
            dom_version
        );
        let expected = if policy.is_realtime() { "1" } else { &before };
        assert_eq!(vm.eval("String(loadedWidth)").unwrap(), expected);
        assert_eq!(vm.eval("String(image.offsetWidth)").unwrap(), expected);
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds + u64::from(policy.is_realtime())
        );
        assert_eq!(
            vm.layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );

        if policy.is_realtime() {
            let image = vm
                .document_runtime
                .query_selector(None, "img")
                .unwrap()
                .unwrap();
            assert!(
                vm._context_host
                    .borrow_mut()
                    .retire_image_resource_for_element(image)
            );
            assert_eq!(vm.eval("String(image.offsetWidth)").unwrap(), before);
            assert_eq!(vm.layout_pass_observability_for_test().1, builds + 2);
        }
    }
}

#[tokio::test]
async fn local_image_size_becomes_visible_at_the_image_update_microtask() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://image-update.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        const image = document.createElement('img');
        image.style.cssText = 'display:block;height:200px';
        document.body.append(image);
        const widths = [];
        image.onload = () => widths.push('load', image.offsetWidth);
        image.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
        widths.push(image.offsetWidth);
        queueMicrotask(() => {
            widths.push(image.offsetWidth);
            image.style.height = '100px';
            widths.push(image.offsetWidth);
        });
        "#,
    ).unwrap();
    assert_eq!(vm.eval("widths.join(',')").unwrap(), "0,200,100");
    run_next_image_event_task(&mut vm, &loader, "image update").await;
    assert_eq!(vm.eval("widths.join(',')").unwrap(), "0,200,100,load,100");
}

#[tokio::test]
async fn viewbox_only_image_sizes_against_its_container_and_keeps_natural_dimensions() {
    use moli_page_types::LayoutPolicy;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-sizing.test/",
            &loader,
        );
        vm.set_layout_policy(policy);
        vm.eval(
            r#"
            const header = document.createElement('a');
            header.style.cssText = 'position:absolute;width:200px;height:35px;overflow:hidden';
            const image = new Image();
            header.append(image);
            document.body.append(header);
            const svg = attrs => 'data:image/svg+xml,' + encodeURIComponent(
                '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 384 64" ' + attrs +
                '><rect width="384" height="64"/></svg>');
            const dimensions = () => [image.offsetWidth, image.offsetHeight,
                image.naturalWidth, image.naturalHeight].join('|');
            image.src = svg('');
            "#,
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "viewBox-only image").await;
        assert_eq!(
            vm.eval("dimensions()").unwrap(),
            "200|33|300|50",
            "{policy:?}"
        );
        if !policy.is_realtime() {
            // Lazy retains its first geometry until an explicit refresh.
            continue;
        }
        assert_eq!(
            vm.eval("header.style.width = '480px'; dimensions()")
                .unwrap(),
            "480|80|300|50"
        );
        assert_eq!(
            vm.eval("image.style.height = '20px'; dimensions()")
                .unwrap(),
            "120|20|300|50"
        );

        // Both resources have the same default object size. Only the
        // second one supplies natural lengths for auto layout.
        vm.eval(
            r#"image.style.height = ''; image.src = svg('width="300" height="50"'); dimensions()"#,
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "sized image").await;
        assert_eq!(vm.eval("dimensions()").unwrap(), "300|50|300|50");
        vm.eval("image.src = svg(''); dimensions()").unwrap();
        run_next_image_event_task(&mut vm, &loader, "viewBox-only replacement").await;
        assert_eq!(vm.eval("dimensions()").unwrap(), "480|80|300|50");
        assert_eq!(
            vm.eval("header.style.cssText = 'display:flex;align-items:center;width:220px'; image.style.margin = '0 10px'; dimensions()").unwrap(),
            "200|33|300|50"
        );
    }
}

#[tokio::test]
async fn realtime_layout_stale_image_decode_does_not_invalidate_the_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://realtime-image-stale.test/",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
    vm.eval(
        "globalThis.image=document.createElement('img');document.body.append(image);\
         globalThis.loads=0;image.onload=()=>loads++;image.src='/old.gif'",
    )
    .unwrap();
    let old_request = vm.take_pending_subresource_fetch_infos();
    assert_eq!(old_request.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        old_request[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    wait_for_image_event_task(&mut vm, "stale intrinsic size completion").await;

    let width = vm
        .eval("image.src='/new.gif';String(image.offsetWidth)")
        .unwrap();
    let new_request = vm.take_pending_subresource_fetch_infos();
    assert_eq!(new_request.len(), 1);
    let builds = vm.layout_pass_observability_for_test().1;
    run_next_image_event_task(&mut vm, &loader, "retire stale intrinsic size completion").await;
    assert_eq!(vm.eval("String(image.offsetWidth)").unwrap(), width);
    assert_eq!(vm.eval("String(loads)").unwrap(), "0");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);

    vm.fulfill_pending_subresource_fetch(
        new_request[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "current intrinsic size completion").await;
    assert_eq!(vm.eval("String(image.offsetWidth)").unwrap(), "1");
    assert_eq!(vm.eval("String(loads)").unwrap(), "1");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
}

#[tokio::test]
async fn image_fetch_enabled_queues_empty_source_error_after_microtask_checkpoint() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    for loading in ["eager", "lazy"] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://empty-image-source.test/page.html",
            &loader,
        );

        let before_listener = vm
            .eval(&format!(
                r#"
                (() => {{
                  const image = document.createElement("img");
                  image.loading = {loading:?};
                  (document.body || document.documentElement || document).appendChild(image);
                  globalThis.__emptySourceImage = image;
                  globalThis.__emptySourceResult = "pending";
                  image.src = "";
                  return globalThis.__emptySourceResult;
                }})()
                "#,
            ))
            .expect("empty image source setup should evaluate");
        assert_eq!(before_listener, "pending", "{loading}");

        vm.eval(
            r#"
            __emptySourceImage.addEventListener("error", event => {
              globalThis.__emptySourceResult = [
                event.type, event.isTrusted, __emptySourceImage.complete,
                __emptySourceImage.currentSrc, __emptySourceImage.width, __emptySourceImage.height
              ].join("|");
            });
            "#,
        )
        .expect("empty image source listener should install");

        run_next_image_event_task(&mut vm, &loader, "empty image source error").await;
        assert_eq!(
            vm.eval("globalThis.__emptySourceResult")
                .expect("empty image source result should evaluate"),
            "error|true|true||0|0",
            "{loading}"
        );
    }
}

#[tokio::test]
async fn image_fetch_enabled_discards_stale_queued_terminal_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stale-image-event.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          (document.body || document.documentElement || document).appendChild(image);
          globalThis.__staleImage = image;
          globalThis.__staleImageEvents = [];
          image.src = "";
        })()
        "#,
    )
    .expect("empty image source should queue its update");

    vm.eval(
        r#"
        (() => {
          __staleImage.addEventListener("error", () => __staleImageEvents.push("error"));
          __staleImage.addEventListener("load", () => __staleImageEvents.push("load"));
          __staleImage.src = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
        })()
        "#,
    )
    .expect("replacement image source should queue its update");

    run_next_image_event_task(&mut vm, &loader, "stale empty-source image event").await;
    assert_eq!(
        vm.eval("globalThis.__staleImageEvents.join(',')")
            .expect("stale image events should evaluate"),
        ""
    );

    run_next_image_event_task(&mut vm, &loader, "replacement image event").await;
    assert_eq!(
        vm.eval("globalThis.__staleImageEvents.join(',')")
            .expect("replacement image events should evaluate"),
        "load"
    );
}

#[tokio::test]
async fn image_current_src_switches_only_when_the_update_microtask_selects_a_current_request() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let (mut vm, _resource_completion_queue) =
        new_storage_test_vm_with_loader_and_resource_completion_queue(
            "https://image-current-request.test/page.html",
            &loader,
        );

    let before_update = vm
        .eval(
            r#"
            (() => {
              const picture = document.createElement("picture");
              const nonMatchingSource = document.createElement("source");
              nonMatchingSource.media = "not all";
              nonMatchingSource.srcset = "data:,a";
              picture.append(nonMatchingSource);

              const matchingSource = document.createElement("source");
              matchingSource.media = "all";
              matchingSource.srcset = "data:,b";
              picture.append(matchingSource);

              const image = document.createElement("img");
              globalThis.__imageCurrentRequestObservations = [];
              image.src = "data:,c";
              const beforeUpdate = image.currentSrc;
              queueMicrotask(() => {
                __imageCurrentRequestObservations.push(`first:${image.currentSrc}`);
                picture.append(image);
                __imageCurrentRequestObservations.push(`inserted:${image.currentSrc}`);
                queueMicrotask(() => {
                  __imageCurrentRequestObservations.push(`second:${image.currentSrc}`);
                });
              });
              return beforeUpdate;
            })()
            "#,
        )
        .expect("image current request setup should evaluate");
    assert_eq!(before_update, "");
    assert_eq!(
        vm.eval("globalThis.__imageCurrentRequestObservations.join('|')")
            .expect("image current request observations should evaluate"),
        "first:data:,c|inserted:data:,c|second:data:,b"
    );
}

#[tokio::test]
async fn image_current_src_distinguishes_initial_and_replacement_requests() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-current-request.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const image = globalThis.__currentRequestImage = new Image();
              image.src = "first.gif";
              image.srcset = "first.gif";
              return image.currentSrc;
            })()
            "#,
        )
        .expect("initial request should be queued"),
        ""
    );
    let observe = |vm: &mut crate::runtime::PageVmTaskExecutorTestHarness| {
        vm.eval(
            r#"
            (() => {
              const image = __currentRequestImage;
              return [image.currentSrc, image.naturalWidth, image.complete].join("|");
            })()
            "#,
        )
        .expect("current request state should be readable")
    };
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].url.path(), "/first.gif");
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/first.gif|0|false"
    );
    vm.fulfill_pending_subresource_fetch(
        first[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("initial image request should fulfill");
    run_next_image_event_task(&mut vm, &loader, "initial image decode").await;
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/first.gif|1|true"
    );

    vm.eval(
        r#"
        __currentRequestImage.src = "replacement.gif";
        __currentRequestImage.removeAttribute("srcset");
        "#,
    )
    .expect("replacement image request should start");
    let replacement = vm.take_pending_subresource_fetch_infos();
    assert_eq!(replacement.len(), 1);
    assert_eq!(replacement[0].url.path(), "/replacement.gif");
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/first.gif|0|false"
    );
    vm.fulfill_pending_subresource_fetch(
        replacement[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("replacement image request should fulfill");
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/first.gif|0|false",
        "currentSrc survives replacement without exposing stale intrinsic dimensions"
    );
    run_next_image_event_task(&mut vm, &loader, "replacement image decode").await;
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/replacement.gif|1|true"
    );

    vm.eval(r#"__currentRequestImage.src = "broken.gif""#)
        .expect("broken replacement should start");
    let broken = vm.take_pending_subresource_fetch_infos();
    assert_eq!(broken.len(), 1);
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/replacement.gif|0|false"
    );
    vm.fulfill_pending_subresource_fetch(
        broken[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(b"invalid GIF".to_vec()),
    )
    .expect("broken image response should settle");
    run_next_image_event_task(&mut vm, &loader, "broken image error").await;
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/broken.gif|0|true"
    );

    vm.eval(r#"__currentRequestImage.src = "recovery.gif""#)
        .expect("recovery image request should start");
    assert_eq!(
        observe(&mut vm),
        "https://image-current-request.test/recovery.gif|0|false"
    );
}

#[tokio::test]
async fn image_fetch_enabled_dispatches_http_error_after_resource_timing() {
    let (base_url, request_rx, server) =
        spawn_image_response_server("404 Not Found", "text/html", b"missing").await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &format!("{base_url}/page.html"),
        &loader,
    );

    let before = vm
        .eval(
            r#"
            (() => {
              const image = document.createElement("img");
              const host = document.body || document.documentElement || document;
              host.appendChild(image);
              const expectedUrl = new URL("missing.png", location.href).href;
              globalThis.__imageNetworkResult = "pending";
              image.addEventListener("error", () => {
                const entries = performance.getEntriesByName(expectedUrl);
                globalThis.__imageNetworkResult = [
                  "error",
                  entries.length,
                  entries[0]?.responseStatus
                ].join(":");
              });
              image.src = "missing.png";
              return globalThis.__imageNetworkResult;
            })()
            "#,
        )
        .expect("image network setup should evaluate");
    assert_eq!(before, "pending");

    wait_for_and_apply_image_completions(&mut vm).await;

    assert_eq!(
        vm.eval("globalThis.__imageNetworkResult")
            .expect("image network terminal result should evaluate"),
        "pending",
        "network completion must only enqueue the element event task"
    );
    run_next_image_event_task(&mut vm, &loader, "HTTP image error event").await;

    let after = vm
        .eval("globalThis.__imageNetworkResult")
        .expect("image network result should evaluate");
    assert_eq!(after, "error:1:404");
    let request = tokio::time::timeout(std::time::Duration::from_secs(2), request_rx)
        .await
        .expect("image server should receive a request")
        .expect("image request capture should remain connected");
    assert!(request.starts_with("GET /missing.png HTTP/1.1\r\n"));
    server.await.expect("image response server should finish");
}

#[tokio::test]
async fn image_fetch_enabled_dispatches_load_after_resource_timing() {
    for (is_svg, initiator_type) in [(false, "img"), (true, "image")] {
        let (base_url, request_rx, server) =
            spawn_image_response_server("200 OK", "image/gif", ONE_BY_ONE_GIF).await;
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            &format!("{base_url}/page.html"),
            &loader,
        );

        vm.eval(if is_svg {
            "globalThis.__timedImageIsSvg = true"
        } else {
            "globalThis.__timedImageIsSvg = false"
        })
        .unwrap();
        vm.eval(
            r#"
            (() => {
              const svg = "http://www.w3.org/2000/svg";
              const host = document.body || document.documentElement || document;
              const image = __timedImageIsSvg ? document.createElementNS(svg, "image") : document.createElement("img");
              if (__timedImageIsSvg) {
                const root = document.createElementNS(svg, "svg");
                image.setAttribute("width", "1");
                image.setAttribute("height", "1");
                root.appendChild(image);
                host.appendChild(root);
              } else {
                host.appendChild(image);
              }
              const expectedUrl = new URL("image.png", location.href).href;
              globalThis.__imageNetworkResult = "pending";
              image.addEventListener("load", () => {
                const entries = performance.getEntriesByName(expectedUrl);
                globalThis.__imageNetworkResult = [
                  "load",
                  entries.length,
                  entries[0]?.responseStatus,
                  entries[0]?.initiatorType
                ].join(":");
              });
              if (__timedImageIsSvg) image.setAttribute("href", "image.png");
              else image.src = "image.png";
            })()
            "#,
        )
        .expect("image load setup should evaluate");

        wait_for_and_apply_image_completions(&mut vm).await;

        assert_eq!(
            vm.eval("globalThis.__imageNetworkResult")
                .expect("image network terminal result should evaluate"),
            "pending",
            "network completion must only enqueue the element event task"
        );
        run_next_image_event_task(&mut vm, &loader, "HTTP image load event").await;

        assert_eq!(
            vm.eval("globalThis.__imageNetworkResult")
                .expect("image load result should evaluate"),
            format!("load:1:200:{initiator_type}")
        );
        let request = request_rx
            .await
            .expect("image request capture should remain connected");
        assert!(request.starts_with("GET /image.png HTTP/1.1\r\n"));
        server.await.expect("image response server should finish");
    }
}

#[tokio::test]
async fn image_fetch_enabled_rejects_http_success_with_corrupt_image_bytes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://corrupt-image.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          globalThis.__corruptImage = image;
          globalThis.__corruptImageEvents = [];
          image.addEventListener("load", () => __corruptImageEvents.push("load"));
          image.addEventListener("error", () => __corruptImageEvents.push("error"));
          image.src = "corrupt.jpg";
          (document.body || document.documentElement || document).appendChild(image);
        })()
        "#,
    )
    .expect("corrupt image request should start");
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);

    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/jpeg".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(
            b"<html>not an image</html>".to_vec(),
        ),
    )
    .expect("corrupt image response should complete");

    assert_eq!(
        vm.eval("__corruptImageEvents.join('|')")
            .expect("corrupt image terminal trace should evaluate"),
        "",
        "interception completion must not inline-dispatch the error event"
    );
    run_next_image_event_task(&mut vm, &loader, "corrupt image error event").await;

    assert_eq!(
        vm.eval("__corruptImageEvents.join('|') + ':' + __corruptImage.complete")
            .expect("corrupt image result should evaluate"),
        "error:true"
    );
}

#[tokio::test]
async fn inserting_completed_detached_image_does_not_restart_request() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-insertion.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          const image = new Image();
          globalThis.__completedDetachedImage = image;
          globalThis.__completedDetachedImageEvents = [];
          image.addEventListener("load", () => __completedDetachedImageEvents.push("load"));
          image.addEventListener("error", () => __completedDetachedImageEvents.push("error"));
          image.src = "https://image-insertion.test/image.gif";
        })()
        "#,
    )
    .expect("detached image request should start");
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("detached image response should complete");

    vm.eval(
        r#"
        (() => {
          const root = document.documentElement ||
            document.appendChild(document.createElement("html"));
          const head = document.head ||
            root.insertBefore(document.createElement("head"), root.firstChild);
          const body = document.body || root.appendChild(document.createElement("body"));
          const base = document.createElement("base");
          base.href = "https://bogus-image-base.test/";
          head.appendChild(base);
          body.appendChild(__completedDetachedImage);
        })()
        "#,
    )
    .expect("completed detached image should insert");

    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "ordinary insertion must not restart the completed request"
    );
    run_next_image_event_task(&mut vm, &loader, "detached image load event").await;
    assert_eq!(
        vm.eval("__completedDetachedImageEvents.join('|')")
            .expect("detached image events should evaluate"),
        "load"
    );
}

#[tokio::test]
async fn image_update_microtask_freezes_request_after_observing_live_base_url() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-update-base.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          const image = new Image();
          globalThis.__baseSelectedImage = image;
          globalThis.__baseSelectedImageEvents = [];
          image.onload = () => __baseSelectedImageEvents.push("load");
          image.onerror = () => __baseSelectedImageEvents.push("error");
          image.src = "green.png";

          const root = document.documentElement ||
            document.appendChild(document.createElement("html"));
          const head = document.head ||
            root.insertBefore(document.createElement("head"), root.firstChild);
          const base = document.createElement("base");
          base.href = "/resources/";
          head.appendChild(base);
          globalThis.__baseSelectedImageBase = base;
        })()
        "#,
    )
    .expect("image and base should update in one script turn");

    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].url.as_str(),
        "https://image-update-base.test/resources/green.png",
        "URL selection must happen in the queued image-update microtask"
    );
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("base-selected image response should complete");

    vm.eval(
        r#"
        (() => {
          __baseSelectedImageBase.href = "/bogus/";
          (document.body || document.documentElement).appendChild(__baseSelectedImage);
        })()
        "#,
    )
    .expect("completed detached image should insert after a later base change");
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "ordinary insertion must preserve the request selected by the update microtask"
    );

    run_next_image_event_task(&mut vm, &loader, "base-selected image event").await;
    assert_eq!(
        vm.eval(
            r#"__baseSelectedImageEvents.join("|") + ":" +
               performance.getEntriesByName(
                 "https://image-update-base.test/resources/green.png"
               ).length"#,
        )
        .expect("base-selected image result should evaluate"),
        "load:1"
    );
}

#[tokio::test]
async fn lazy_image_resumption_keeps_each_source_update_after_base_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://lazy-image-resume.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const head = document.head || root.insertBefore(document.createElement('head'), root.firstChild);
        const base = head.appendChild(document.createElement('base'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const firstImage = new Image();
        firstImage.src = 'first.gif';
        firstImage.loading = 'lazy';
        firstImage.style.display = 'none';
        const secondImage = new Image();
        secondImage.srcset = 'original.gif 1x';
        secondImage.setAttribute('loading', 'LAZY');
        secondImage.style.display = 'none';
        body.append(firstImage, secondImage);
        base.href = '/selected/';
        "#,
    )
    .unwrap();
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());

    vm.eval(
        r#"
        let replacedDecode = 'pending';
        secondImage.decode().then(
            () => { replacedDecode = 'resolved'; },
            error => { replacedDecode = error.name; }
        );
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("replacedDecode").unwrap(), "pending");

    vm.eval("base.href = '/replacement/'; secondImage.srcset = 'changed.gif 1x';")
        .unwrap();
    assert_eq!(vm.eval("replacedDecode").unwrap(), "pending");
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("replacedDecode").unwrap(), "EncodingError");
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());

    vm.eval("base.href = '/later/'; firstImage.loading = 'eager'; secondImage.removeAttribute('loading');")
        .unwrap();
    let mut requests = vm.take_pending_subresource_fetch_infos();
    requests.sort_by(|left, right| left.url.path().cmp(right.url.path()));
    assert_eq!(
        requests
            .iter()
            .map(|request| request.url.path())
            .collect::<Vec<_>>(),
        ["/replacement/changed.gif", "/selected/first.gif"],
    );
    for request in requests {
        vm.fulfill_pending_subresource_fetch(
            request.internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "resumed lazy image load").await;
    }

    assert_eq!(
        vm.eval("[new URL(firstImage.currentSrc).pathname, new URL(secondImage.currentSrc).pathname].join('|')")
            .unwrap(),
        "/selected/first.gif|/replacement/changed.gif"
    );
}

#[tokio::test]
async fn removed_lazy_image_suppresses_in_flight_terminal_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://removed-lazy-image.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          globalThis.__removedLazyImage = image;
          globalThis.__removedLazyImageEvents = [];
          image.loading = "lazy";
          image.addEventListener("load", () => __removedLazyImageEvents.push("load"));
          image.addEventListener("error", () => __removedLazyImageEvents.push("error"));
          image.src = "image.gif";
          (document.body || document.documentElement || document).appendChild(image);
        })()
        "#,
    )
    .expect("lazy image request should start");
    assert!(
        vm.refresh_layout_snapshot_for_test(moli_layout::LayoutViewport::new(800, 600, 1.0,))
            .expect("near lazy-image layout refresh should succeed")
    );
    vm.perform_owner_lane_task_microtask_checkpoints()
        .expect("layout task should finish its image-update microtask checkpoint");
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);

    vm.eval("__removedLazyImage.remove()")
        .expect("lazy image should be removed");
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("removed lazy image response should complete");

    run_next_image_event_task(&mut vm, &loader, "removed lazy image terminal").await;

    assert_eq!(
        vm.eval("__removedLazyImageEvents.join('|')")
            .expect("removed lazy image events should evaluate"),
        ""
    );
}

#[tokio::test]
async fn image_fetch_disabled_keeps_synthetic_event_without_network_request() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind disabled image probe server");
    let base_url = format!(
        "http://{}",
        listener
            .local_addr()
            .expect("disabled image probe server addr")
    );
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &format!("{base_url}/page.html"),
        &loader,
    );

    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          (document.body || document.documentElement || document).appendChild(image);
          globalThis.__imageDisabledResult = "pending";
          image.addEventListener("load", () => {
            globalThis.__imageDisabledResult = ["load", image.width, image.height].join("|");
          });
          image.addEventListener("error", () => {
            globalThis.__imageDisabledResult = "error";
          });
          image.src = "not-fetched.png";
        })()
        "#,
    )
    .expect("disabled image setup should evaluate");
    run_next_image_event_task(&mut vm, &loader, "disabled-fetch image event").await;

    assert_eq!(
        vm.eval("globalThis.__imageDisabledResult")
            .expect("disabled image result should evaluate"),
        "load|0|0"
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "default image policy must not issue an HTTP request"
    );
}

#[tokio::test]
async fn replacing_image_source_suppresses_stale_network_completion() {
    let (slow_base_url, slow_request_rx, slow_server) =
        spawn_image_response_server("200 OK", "image/gif", ONE_BY_ONE_GIF).await;
    let (fast_base_url, fast_request_rx, fast_server) =
        spawn_image_response_server("200 OK", "image/gif", ONE_BY_ONE_GIF).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &format!("{slow_base_url}/page.html"),
        &loader,
    );

    vm.eval(&format!(
        r#"
        (() => {{
          const image = document.createElement("img");
          (document.body || document.documentElement || document).appendChild(image);
          globalThis.__imageReplacementEvents = [];
          globalThis.__replacementImage = image;
          image.addEventListener("load", () => {{
            globalThis.__imageReplacementEvents.push("load:" + image.currentSrc);
          }});
          image.addEventListener("error", () => {{
            globalThis.__imageReplacementEvents.push("error:" + image.currentSrc);
          }});
          image.src = {slow_url:?};
        }})()
        "#,
        slow_url = format!("{slow_base_url}/slow.png"),
    ))
    .expect("first image source should evaluate");
    slow_request_rx
        .await
        .expect("first image request should reach its server");
    slow_server
        .await
        .expect("first image response server should finish");

    vm.eval(&format!(
        "globalThis.__replacementImage.src = {:?}",
        format!("{fast_base_url}/fast.png")
    ))
    .expect("replacement image source should evaluate");
    let image = vm
        .document_runtime
        .query_selector(None, "img")
        .expect("replacement image selector")
        .expect("replacement image handle");
    fast_request_rx
        .await
        .expect("replacement image request should reach its server");
    fast_server
        .await
        .expect("replacement image response server should finish");
    for _ in 0..2 {
        wait_for_and_apply_image_completions(&mut vm).await;
        if vm
            ._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_some_and(|pending| pending.network_request_id().is_none())
        {
            break;
        }
    }
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_some_and(|pending| pending.network_request_id().is_none()),
        "the exact replacement request must reach a terminal state"
    );
    assert_eq!(
        vm.eval("globalThis.__imageReplacementEvents.join('|')")
            .expect("pre-event replacement trace should evaluate"),
        "",
        "resource completion must not inline-dispatch the replacement event"
    );
    run_next_image_event_task(&mut vm, &loader, "replacement network image event").await;
    assert_eq!(
        vm.eval("globalThis.__imageReplacementEvents.join('|')")
            .expect("replacement events should evaluate"),
        format!("load:{fast_base_url}/fast.png")
    );
    assert_eq!(
        vm.eval(&format!(
            "performance.getEntriesByName({:?}).length + ':' + performance.getEntriesByName({:?}).length",
            format!("{slow_base_url}/slow.png"),
            format!("{fast_base_url}/fast.png"),
        ))
        .expect("replacement resource timing counts should evaluate"),
        "0:1"
    );
}

#[tokio::test]
async fn replacing_image_source_discards_queued_stale_decode_pixels() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          image.id = "stale-decode-image";
          globalThis.__staleDecodeEvents = [];
          image.addEventListener("load", () => {
            globalThis.__staleDecodeEvents.push(`load:${image.currentSrc}`);
          });
          image.addEventListener("error", () => {
            globalThis.__staleDecodeEvents.push(`error:${image.currentSrc}`);
          });
          (document.body || document.documentElement || document).appendChild(image);
          image.src = "/images/old.png";
        })()
        "#,
    )
    .expect("old image source should evaluate");
    let old_request = vm.take_pending_subresource_fetch_infos();
    assert_eq!(old_request.len(), 1);
    let old_pixels =
        moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).expect("valid old image pixels");
    let old_png = moli_image::encode_png(&old_pixels).expect("old PNG should encode");
    vm.fulfill_pending_subresource_fetch(
        old_request[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/png".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(old_png.bytes),
    )
    .expect("old image response should fulfill");
    wait_for_image_event_task(&mut vm, "old image decode completion").await;

    vm.eval("document.getElementById('stale-decode-image').src = '/images/new.png'")
        .expect("replacement image source should evaluate");
    let new_request = vm.take_pending_subresource_fetch_infos();
    assert_eq!(new_request.len(), 1);
    let image = vm
        .document_runtime
        .get_element_by_id("stale-decode-image")
        .expect("stale decode image handle");

    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("stale image decode task should retire cleanly"),
        "the queued stale decode task must remain owned by its task source"
    );
    assert!(
        vm._context_host
            .borrow()
            .ready_image_for_layout(image)
            .is_none(),
        "old decoded pixels must not commit into the replacement resource slot"
    );
    assert_eq!(
        vm.eval("globalThis.__staleDecodeEvents.join('|')")
            .expect("stale decode event trace should evaluate"),
        "",
        "retiring the stale decode completion must not dispatch an element event"
    );

    let new_pixels = moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 255, 255])
        .expect("valid replacement image pixels");
    let new_png = moli_image::encode_png(&new_pixels).expect("new PNG should encode");
    vm.fulfill_pending_subresource_fetch(
        new_request[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/png".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::from_bytes(new_png.bytes),
    )
    .expect("replacement image response should fulfill");
    run_next_image_event_task(&mut vm, &loader, "replacement image decode completion").await;

    assert_eq!(
        vm.eval("globalThis.__staleDecodeEvents.join('|')")
            .expect("replacement image event trace should evaluate"),
        "load:https://example.test/images/new.png"
    );
    let LayoutImageContent::Raster(ready) = vm
        ._context_host
        .borrow()
        .ready_image_for_layout(image)
        .expect("replacement image should be ready")
        .content
    else {
        panic!("replacement decoded raster");
    };
    assert_eq!(
        ready.pixels().unwrap().unwrap().rgba.as_slice(),
        &[0, 0, 255, 255]
    );
}

#[tokio::test]
async fn image_request_interception_fulfills_through_image_continuation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.test/page.html",
        &loader,
    );
    vm.set_extra_http_headers(
        &vec![("X-Image-Request".to_owned(), "intercepted".to_owned())].into(),
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          (document.body || document.documentElement || document).appendChild(image);
          const expectedUrl = new URL("paused.png", location.href).href;
          globalThis.__interceptedImageResult = "pending";
          image.addEventListener("error", () => {
            const entries = performance.getEntriesByName(expectedUrl);
            globalThis.__interceptedImageResult = [
              "error",
              entries.length,
              entries[0]?.responseStatus
            ].join(":");
          });
          image.src = expectedUrl;
        })()
        "#,
    )
    .expect("intercepted image setup should evaluate");
    let mut pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    let pending = pending.remove(0);
    assert_eq!(
        pending.resource_type,
        crate::types::SubresourceResourceType::Image
    );
    assert_eq!(pending.url.as_str(), "https://example.test/paused.png");
    assert_eq!(
        pending.request_headers,
        vec![("X-Image-Request".to_owned(), "intercepted".to_owned())].into(),
        "interception must observe the request headers frozen at request start"
    );
    vm.fulfill_pending_subresource_fetch(
        pending.internal_id,
        404,
        vec![("Content-Type".to_owned(), b"text/plain".to_vec())],
        crate::runtime::RendererSyntheticResponseBody::empty(),
    )
    .expect("intercepted image request should fulfill");

    assert_eq!(
        vm.eval("globalThis.__interceptedImageResult")
            .expect("intercepted image terminal result should evaluate"),
        "pending",
        "interception completion must only enqueue the element event task"
    );
    run_next_image_event_task(&mut vm, &loader, "intercepted image event").await;

    assert_eq!(
        vm.eval("globalThis.__interceptedImageResult")
            .expect("intercepted image result should evaluate"),
        "error:1:404"
    );
}

#[tokio::test]
async fn image_decode_quick_attach_distinguishes_uncached_and_ready_requests() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          const picture = document.createElement("picture");
          (document.body || document.documentElement || document).appendChild(picture);
          const image = new Image();
          image.id = "first-shared-decode";
          image.src = "/images/green.png?shared-decode";
          globalThis.__firstSharedDecode = "pending";
          image.decode().then(
            () => { globalThis.__firstSharedDecode = "resolve"; },
            error => { globalThis.__firstSharedDecode = `reject:${error.name}`; }
          );
          picture.appendChild(image);
        })()
        "#,
    )
    .expect("first image decode should evaluate");
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        vm.eval("globalThis.__firstSharedDecode")
            .expect("uncached quick-attach image decode state should evaluate"),
        "reject:EncodingError"
    );
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("in-flight image response should fulfill");
    run_next_image_event_task(&mut vm, &loader, "in-flight image load event").await;
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("globalThis.__firstSharedDecode")
            .expect("first image decode result should evaluate"),
        "reject:EncodingError"
    );
    let first_image = vm
        .document_runtime
        .get_element_by_id("first-shared-decode")
        .expect("first shared image handle");
    let LayoutImageContent::Raster(first_pixels) = vm
        ._context_host
        .borrow()
        .ready_image_for_layout(first_image)
        .expect("first shared image")
        .content
    else {
        panic!("first shared decoded raster");
    };

    vm.eval(
        r#"
        (() => {
          const picture = document.createElement("picture");
          (document.body || document.documentElement || document).appendChild(picture);
          const image = new Image();
          image.id = "second-shared-decode";
          image.src = "/images/green.png?shared-decode";
          globalThis.__secondSharedDecode = "pending";
          image.decode().then(
            () => { globalThis.__secondSharedDecode = "resolve"; },
            error => { globalThis.__secondSharedDecode = `reject:${error.name}`; }
          );
          picture.appendChild(image);
        })()
        "#,
    )
    .expect("second image decode should evaluate");

    // The rejected first promise left a ready response with cold pixels.
    // Reusing that response still needs one asynchronous pixel decode.
    assert_eq!(
        vm.eval("globalThis.__secondSharedDecode").unwrap(),
        "pending"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "globalThis.__secondSharedDecode !== 'pending'",
        "true",
        "reusing a response after the first decode was canceled",
    )
    .await;
    assert_eq!(
        vm.eval("globalThis.__secondSharedDecode")
            .expect("second image decode result should evaluate"),
        "resolve"
    );
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "a ready response must not start another fetch"
    );
    let second_image = vm
        .document_runtime
        .get_element_by_id("second-shared-decode")
        .expect("second shared image handle");
    let LayoutImageContent::Raster(second_pixels) = vm
        ._context_host
        .borrow()
        .ready_image_for_layout(second_image)
        .expect("second shared image")
        .content
    else {
        panic!("second shared decoded raster");
    };
    assert!(
        std::sync::Arc::ptr_eq(
            &first_pixels.pixels().unwrap().unwrap(),
            &second_pixels.pixels().unwrap().unwrap()
        ),
        "same exact request must share one decoded RGBA allocation"
    );
    vm.eval(
        r#"
          globalThis.warmDecode = 'pending';
          document.getElementById('second-shared-decode').decode().then(
            () => warmDecode = 'resolve', error => warmDecode = error.name
          );
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("warmDecode").unwrap(), "pending");
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("warmDecode").unwrap(), "resolve");
    let budget = vm._context_host.borrow().image_decode_budget_for_test();
    assert_eq!(budget.raster_stats().0, 1);
}

#[test]
fn srcset_auto_uses_cascaded_dimensions_and_ignores_element_ids() {
    use crate::native_bridge::element::image_selected_source;

    let mut vm = new_parsed_test_vm(
        "https://sizes.test/",
        r#"
        <style>
          #narrow-div { width: 480px }
          .photo { --gap: 20px; width: calc(50% - var(--gap)) !important }
        </style>
        <div id="narrow-div"><picture>
          <img id="photo" class="photo" width="40" loading="lazy" sizes="auto"
               srcset="small.png 100w, medium.png 180w, large.png 300w">
        </picture></div>
    "#,
    );
    let photo = vm.element_handle_by_id_for_test("photo").unwrap();
    let selected = || image_selected_source(&vm._context_host.borrow(), photo).unwrap();
    assert_eq!(selected(), "large.png");
    vm.eval("document.querySelector('#narrow-div').style.width = '300px'")
        .unwrap();
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), photo).as_deref(),
        Some("medium.png")
    );
    vm.eval("document.querySelector('#photo').style.maxWidth = '80px'")
        .unwrap();
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), photo).as_deref(),
        Some("small.png")
    );
    vm.eval(r#"document.querySelector('#photo').className = '';
        document.querySelector('#photo').style.cssText = 'width:auto; height:80px; aspect-ratio:2 / 1'"#).unwrap();
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), photo).as_deref(),
        Some("medium.png")
    );
}

#[test]
fn image_request_keys_use_content_attributes_and_svg_href_uses_xlink_namespace() {
    use crate::native_bridge::element::{image_selected_request_key, image_selected_source};
    use crate::types::{ImageRequestCorsMode, ImageRequestKey};

    let mut vm = new_parsed_test_vm(
        "https://example.test/",
        r#"<img id="photo"><svg><image id="icon"/></svg>"#,
    );
    vm.eval(
        r#"
        const photo = document.getElementById("photo");
        photo.setAttributeNS("urn:other", "crossorigin", "anonymous");
        photo.crossOrigin = "use-credentials";
        photo.src = "photo.png";
        const icon = document.getElementById("icon");
        icon.setAttributeNS("urn:other", "href", "other.png");
        icon.setAttributeNS("http://www.w3.org/1999/xlink", "alt:href", "legacy.png");
    "#,
    )
    .unwrap();
    let photo = vm.element_handle_by_id_for_test("photo").unwrap();
    let icon = vm.element_handle_by_id_for_test("icon").unwrap();
    assert_eq!(
        image_selected_request_key(&vm._context_host.borrow(), photo),
        Some(ImageRequestKey::with_density(
            "https://example.test/photo.png".into(),
            ImageRequestCorsMode::UseCredentials,
            1.0
        ))
    );
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), icon).as_deref(),
        Some("legacy.png")
    );
    vm.eval(r#"icon.setAttributeNS(null, "href", "local.png")"#)
        .unwrap();
    assert_eq!(
        image_selected_source(&vm._context_host.borrow(), icon).as_deref(),
        Some("local.png")
    );
}

#[tokio::test]
async fn changing_image_cross_origin_restarts_intercepted_request() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        (() => {
          const image = document.createElement("img");
          (document.body || document.documentElement || document).appendChild(image);
          globalThis.__crossOriginImage = image;
          globalThis.__crossOriginImageEvents = [];
          image.addEventListener("load", () => {
            globalThis.__crossOriginImageEvents.push(
              `load:${image.crossOrigin}:${performance.getEntriesByName(image.currentSrc).length}`
            );
          });
          image.src = "same-origin.png";
        })()
        "#,
    )
    .expect("initial image request should evaluate");
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);

    vm.eval("globalThis.__crossOriginImage.crossOrigin = 'anonymous'")
        .expect("crossOrigin mutation should evaluate");
    let second = vm.take_pending_subresource_fetch_infos();
    assert_eq!(
        second.len(),
        1,
        "crossOrigin must restart the image request"
    );
    assert_ne!(first[0].internal_id, second[0].internal_id);
    assert!(
        vm.fulfill_pending_subresource_fetch(
            first[0].internal_id,
            200,
            vec![("Content-Type".to_owned(), b"image/png".to_vec())],
            crate::runtime::RendererSyntheticResponseBody::empty(),
        )
        .is_err(),
        "the replaced request must no longer be fulfillable"
    );

    vm.eval("globalThis.__crossOriginImage.crossOrigin = 'invalid-token'")
        .expect("equivalent crossOrigin mutation should evaluate");
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "equivalent anonymous CORS states must not restart the request"
    );

    vm.fulfill_pending_subresource_fetch(
        second[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("replacement image request should fulfill");
    assert_eq!(
        vm.eval("globalThis.__crossOriginImageEvents.join('|')")
            .expect("pre-event replacement image trace should evaluate"),
        ""
    );
    run_next_image_event_task(&mut vm, &loader, "cross-origin replacement image event").await;
    assert_eq!(
        vm.eval("globalThis.__crossOriginImageEvents.join('|')")
            .expect("replacement image event should evaluate"),
        "load:anonymous:1"
    );
}

#[tokio::test]
async fn changing_picture_source_restarts_intercepted_image_request() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        (() => {
          const picture = document.createElement("picture");
          const source = document.createElement("source");
          const image = document.createElement("img");
          source.srcset = "first.png";
          image.src = "fallback.png";
          picture.append(source, image);
          (document.body || document.documentElement || document).appendChild(picture);
          globalThis.__pictureSource = source;
          globalThis.__pictureImageEvents = [];
          image.addEventListener("load", () => {
            globalThis.__pictureImageEvents.push(
              `load:${image.currentSrc}:${performance.getEntriesByName(image.currentSrc).length}`
            );
          });
        })()
        "#,
    )
    .expect("initial picture image request should evaluate");
    let first = vm.take_pending_subresource_fetch_infos();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].url.as_str(), "https://example.test/first.png");

    vm.eval("globalThis.__pictureSource.srcset = 'second.png'")
        .expect("picture source mutation should evaluate");
    let second = vm.take_pending_subresource_fetch_infos();
    assert_eq!(
        second.len(),
        1,
        "source mutation must restart its picture image request"
    );
    assert_ne!(first[0].internal_id, second[0].internal_id);
    assert_eq!(second[0].url.as_str(), "https://example.test/second.png");

    vm.fulfill_pending_subresource_fetch(
        second[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .expect("replacement picture image request should fulfill");
    assert_eq!(
        vm.eval("globalThis.__pictureImageEvents.join('|')")
            .expect("pre-event picture image trace should evaluate"),
        ""
    );
    run_next_image_event_task(&mut vm, &loader, "picture replacement image event").await;
    assert_eq!(
        vm.eval("globalThis.__pictureImageEvents.join('|')")
            .expect("replacement picture image event should evaluate"),
        "load:https://example.test/second.png:1"
    );
}

#[tokio::test]
async fn picture_source_and_image_tree_mutations_reselect_requests() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://picture-source-removal.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );

    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.append(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.append(document.createElement("body"));
          }
          const picture = document.createElement("picture");
          const source1 = document.createElement("source");
          const source2 = document.createElement("source");
          const source3 = document.createElement("source");
          const source4 = document.createElement("source");
          const source5 = document.createElement("source");
          const middleSource = document.createElement("source");
          const image1 = document.createElement("img");
          const image2 = document.createElement("img");
          source1.srcset = "s1.png";
          source2.srcset = "s2.png";
          source3.srcset = "s3.png";
          source4.srcset = "s4.png";
          source5.srcset = "s5.png";
          middleSource.srcset = "middle.png";
          image1.src = "img1.png";
          image2.src = "img2.png";
          picture.append(source1, source2, source3, image1, middleSource, image2, source4, source5);
          const host = document.body;
          host.append(picture);
          globalThis.__pictureSourceMutation = {
            host,
            picture,
            source1,
            source2,
            source3,
            source4,
            source5,
            middleSource,
            image1,
            image2
          };
        })()
        "#,
    )
    .expect("picture source mutation setup should evaluate");

    let cases: &[(&str, &[&str])] = &[
        ("", &["s1.png", "s1.png"]),
        ("source1.remove()", &["s2.png", "s2.png"]),
        ("source2.remove()", &["s3.png", "s3.png"]),
        (
            "host.append(__pictureSourceMutation.source3)",
            &["img1.png", "middle.png"],
        ),
        ("middleSource.remove()", &["img2.png"]),
        ("source4.remove()", &[]),
        ("host.append(__pictureSourceMutation.source5)", &[]),
        (
            "picture.prepend(__pictureSourceMutation.source2)",
            &["s2.png", "s2.png"],
        ),
        (
            "picture.prepend(__pictureSourceMutation.source1)",
            &["s1.png", "s1.png"],
        ),
        (
            "source1.replaceWith(document.createElement('div'))",
            &["s2.png", "s2.png"],
        ),
        ("image1.remove()", &["img1.png"]),
    ];
    for (mutation, expected_sources) in cases {
        if !mutation.is_empty() {
            vm.eval(&format!("__pictureSourceMutation.{mutation}"))
                .expect("picture tree mutation should evaluate");
        }
        let mut requested_sources = vm
            .take_pending_subresource_fetch_infos()
            .into_iter()
            .map(|request| {
                assert_eq!(
                    request.resource_type,
                    crate::types::SubresourceResourceType::Image
                );
                request.url.to_string()
            })
            .collect::<Vec<_>>();
        requested_sources.sort();
        let mut expected_sources = expected_sources
            .iter()
            .map(|source| format!("https://picture-source-removal.test/{source}"))
            .collect::<Vec<_>>();
        expected_sources.sort();
        assert_eq!(
            requested_sources, expected_sources,
            "mutation: {mutation:?}"
        );
    }
}

#[tokio::test]
async fn svg_image_decode_preserves_href_precedence_and_mutation_cancellation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://svg-decode-mutations.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        globalThis.__svgDecodeImage = document.createElementNS('http://www.w3.org/2000/svg', 'image');
        __svgDecodeImage.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '/fallback.gif');
        __svgDecodeImage.setAttribute('href', '/preferred.gif');
        globalThis.__svgPreferredDecode = 'pending';
        const first = __svgDecodeImage.decode(), second = __svgDecodeImage.decode();
        globalThis.__svgDecodePromisesDistinct = first !== second;
        Promise.all([first, second]).then(values => {
          __svgPreferredDecode = values.every(value => value === undefined) ? 'fulfilled' : 'invalid';
        }, error => __svgPreferredDecode = error.name);
        "#,
    )
    .unwrap();
    let preferred = vm.take_pending_subresource_fetch_infos();
    assert_eq!(preferred.len(), 1);
    assert_eq!(
        preferred[0].url.as_str(),
        "https://svg-decode-mutations.test/preferred.gif"
    );
    assert_eq!(vm.eval("__svgDecodePromisesDistinct").unwrap(), "true");
    assert_eq!(vm.eval("__svgPreferredDecode").unwrap(), "pending");
    vm.fulfill_pending_subresource_fetch(
        preferred[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "preferred SVG image decode").await;
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("__svgPreferredDecode").unwrap(), "fulfilled");

    vm.eval(
        r#"
        globalThis.__svgReplacedDecode = 'pending';
        globalThis.__svgFallbackDecode = 'pending';
        __svgDecodeImage.setAttribute('href', '/replacement.gif');
        const replaced = __svgDecodeImage.decode();
        replaced.then(() => __svgReplacedDecode = 'fulfilled', error => __svgReplacedDecode = error.name);
        __svgDecodeImage.removeAttribute('href');
        const fallback = __svgDecodeImage.decode();
        fallback.then(() => __svgFallbackDecode = 'fulfilled', error => __svgFallbackDecode = error.name);
        "#,
    )
    .unwrap();
    let fallback = vm.take_pending_subresource_fetch_infos();
    assert_eq!(fallback.len(), 1);
    assert_eq!(
        fallback[0].url.as_str(),
        "https://svg-decode-mutations.test/fallback.gif"
    );
    assert_eq!(vm.eval("__svgReplacedDecode").unwrap(), "EncodingError");
    assert_eq!(vm.eval("__svgFallbackDecode").unwrap(), "pending");
    vm.fulfill_pending_subresource_fetch(
        fallback[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "fallback SVG image decode").await;
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(vm.eval("__svgFallbackDecode").unwrap(), "fulfilled");
    assert_eq!(vm.eval("__svgReplacedDecode").unwrap(), "EncodingError");
    assert_eq!(
        vm.eval("__svgDecodeImage.href.baseVal").unwrap(),
        "/fallback.gif"
    );
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
}

fn image_decode_receiver_test_vm() -> crate::runtime::PageVmTaskExecutorTestHarness {
    let mut vm = new_storage_page_task_executor_test_vm("https://image-decode-receivers.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe id="decode-receiver-frame"></iframe>';
        globalThis.__imageDecodeReceiverOtherWindow = document.getElementById('decode-receiver-frame').contentWindow;
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("typeof __imageDecodeReceiverOtherWindow.Promise")
            .unwrap(),
        "function"
    );
    vm
}

#[test]
fn image_native_dimension_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-image-native-dimension-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["img", "width", "width", "71", "70", 0, 70], ["img", "height", "height", "33", "32", 0, 32]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn image_decode_bindings_validate_receivers_and_promise_realms() {
    let mut vm = image_decode_receiver_test_vm();
    vm.eval(include_str!("image_decode_receivers.js")).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__imageDecodeReceiverResults.complete")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("__imageDecodeReceiverResults.checks.length")
            .unwrap(),
        "76"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__imageDecodeReceiverResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn image_decode_initial_errors_are_rejected_in_the_decode_microtask() {
    let mut vm = new_storage_test_vm("https://decode-timing.test/");
    vm.eval(
        r#"
        globalThis.steps = [];
        const inactive = document.implementation.createHTMLDocument().createElement('img');
        const empty = new Image();
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'image');
        for (const [name, image] of [['inactive', inactive], ['empty', empty], ['svg', svg]]) {
          image.decode().catch(error => steps.push(name + ':' + error.name));
        }
        queueMicrotask(() => {
          steps.push("first");
          queueMicrotask(() => steps.push("second"));
        });
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("steps.join('|')").unwrap(),
        "first|inactive:EncodingError|empty:EncodingError|svg:EncodingError|second"
    );
}

#[test]
fn image_decode_without_a_source_survives_frame_removal_before_the_microtask() {
    let mut vm = image_decode_receiver_test_vm();
    vm.eval(
        r#"
        const child = __imageDecodeReceiverOtherWindow;
        const ChildException = child.DOMException;
        const image = child.document.createElement('img');
        globalThis.result = "pending";
        HTMLImageElement.prototype.decode.call(image).catch(error => {
          result = error.name + ":" + (error instanceof ChildException);
        });
        document.getElementById('decode-receiver-frame').remove();
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("result").unwrap(),
        "EncodingError:true"
    );
}

#[test]
fn image_decode_rejects_pending_request_when_its_frame_is_removed() {
    let mut vm = image_decode_receiver_test_vm();
    vm.eval(
        r#"
        (() => {
          const owner = __imageDecodeReceiverOtherWindow;
          const image = owner.document.createElement('img');
          const DOMException = owner.DOMException;
          image.src = '/images/green.png?removed-decode-owner';
          globalThis.__removedFrameDecode = 'pending';
          image.decode().then(
            () => __removedFrameDecode = 'fulfilled',
            error => __removedFrameDecode = `${error.name}:${error instanceof DOMException}`
          );
        })();
        "#,
    )
    .expect("decode should start in the child document");

    assert_eq!(vm.eval("__removedFrameDecode").unwrap(), "pending");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test()
            .len(),
        1,
    );
    assert_eq!(
        vm.eval("document.getElementById('decode-receiver-frame').remove(); __removedFrameDecode")
            .unwrap(),
        "pending",
    );
    assert_eq!(
        vm.eval_after_selected_page_tasks("__removedFrameDecode")
            .unwrap(),
        "EncodingError:true",
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test()
            .is_empty()
    );
}

#[test]
fn image_decode_preserves_the_realm_of_a_receiver_without_a_prototype() {
    let mut vm = image_decode_receiver_test_vm();
    vm.eval(
        r#"
        globalThis.__nativeImageDecodeResult = 'pending';
        (async () => {
          const assert = (ok, message) => { if (!ok) throw Error(message); };
          const other = __imageDecodeReceiverOtherWindow;
          let traps = 0;
          const trap = () => { traps++; throw Error('author Proxy trap'); };
          for (const [receiver, owner, name] of [
            [document.createElement('img'), window, 'HTMLImageElement'],
            [document.createElementNS('http://www.w3.org/2000/svg', 'image'), window, 'SVGImageElement'],
            [other.document.createElement('img'), other, 'HTMLImageElement'],
            [other.document.createElementNS('http://www.w3.org/2000/svg', 'image'), other, 'SVGImageElement']
          ]) for (const callee of [window, other]) {
            Object.setPrototypeOf(receiver, null);
            const method = callee[name].prototype.decode;
            const promise = method.call(receiver);
            assert(Object.getPrototypeOf(promise) === owner.Promise.prototype, 'native target Promise realm');
            let error; try { await promise; } catch (caught) { error = caught; }
            assert(error?.name === 'EncodingError' && Object.getPrototypeOf(error) === owner.DOMException.prototype, 'native target accepted');
            const revoked = Proxy.revocable(receiver, {}); revoked.revoke();
            for (const invalid of [Object.create(receiver), new Proxy(receiver, {get: trap, getPrototypeOf: trap}), revoked.proxy]) {
              const rejected = method.call(invalid);
              assert(Object.getPrototypeOf(rejected) === callee.Promise.prototype, 'invalid receiver Promise realm');
              let failure; try { await rejected; } catch (caught) { failure = caught; }
              assert(failure && Object.getPrototypeOf(failure) === callee.TypeError.prototype, 'author receiver rejection');
            }
          }
          assert(traps === 0, 'receiver validation must not execute author traps');
          __nativeImageDecodeResult = 'ok';
        })().catch(error => __nativeImageDecodeResult = String(error));
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__nativeImageDecodeResult")
            .unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn image_decode_cross_realm_loads_settle_in_the_receiver_realm() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-decode-load-realms.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe id="decode-load-frame"></iframe>';
        globalThis.__decodeLoadOther = document.getElementById('decode-load-frame').contentWindow;
        "#,
    )
    .unwrap();
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("typeof __decodeLoadOther.SVGImageElement").unwrap(),
        "function"
    );
    for name in ["HTMLImageElement", "SVGImageElement"] {
        for owner_child in [false, true] {
            let url = format!("https://image-decode-load-realms.test/{name}-{owner_child}.gif");
            let case = serde_json::json!({"name":name,"ownerChild":owner_child,"url":url});
            vm.eval(&format!("globalThis.__decodeRealmCase = {case}"))
                .unwrap();
            vm.eval(
                r#"
                (() => {
                  const spec = __decodeRealmCase;
                  const owner = spec.ownerChild ? __decodeLoadOther : window;
                  const callee = spec.ownerChild ? window : __decodeLoadOther;
                  const image = spec.name === 'HTMLImageElement' ? owner.document.createElement('img') :
                    owner.document.createElementNS('http://www.w3.org/2000/svg', 'image');
                  image.setAttribute(spec.name === 'HTMLImageElement' ? 'src' : 'href', spec.url);
                  const promise = callee[spec.name].prototype.decode.call(image);
                  globalThis.__decodeLoadPromiseRealm = Object.getPrototypeOf(promise) === owner.Promise.prototype;
                  globalThis.__decodeLoadOutcome = 'pending';
                  promise.then(value => __decodeLoadOutcome = `fulfilled:${value === undefined}`,
                    error => __decodeLoadOutcome = error.name);
                  globalThis.__decodeLoadImage = image;
                })();
                "#,
            )
            .unwrap();
            assert_eq!(vm.eval("__decodeLoadPromiseRealm").unwrap(), "true");
            assert_eq!(vm.eval("__decodeLoadOutcome").unwrap(), "pending");
            let requests = vm.take_pending_subresource_fetch_infos();
            assert_eq!(requests.len(), 1, "{name}, child receiver: {owner_child}");
            assert_eq!(requests[0].url.as_str(), url);
            vm.fulfill_pending_subresource_fetch(
                requests[0].internal_id,
                200,
                vec![("Content-Type".into(), b"image/gif".to_vec())],
                one_by_one_gif_response_body(),
            )
            .unwrap();
            run_next_image_event_task(&mut vm, &loader, "cross-realm image decode load").await;
            finish_image_decodes(&mut vm, &loader).await;
            assert_eq!(vm.eval("__decodeLoadOutcome").unwrap(), "fulfilled:true");
            assert!(vm.take_pending_subresource_fetch_infos().is_empty());
        }
    }
}

#[tokio::test]
async fn available_image_reuse_does_not_start_another_fetch_or_timing_entry() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-reuse-timing.test/page.html",
            &loader,
        );
        vm.set_layout_policy(policy);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(
            r#"
            globalThis.__reuseLoads = [];
            globalThis.__reuseTimeline = 'pending';
            (async () => {
              for (const path of ['/shared.gif', '/shared.gif', '/canary.gif']) {
                await new Promise(resolve => {
                  const image = document.createElement('img');
                  image.onload = () => { __reuseLoads.push(path); resolve(); };
                  image.onerror = () => { __reuseLoads.push('error'); resolve(); };
                  image.src = path;
                  document.body.appendChild(image);
                });
              }
              __reuseTimeline = performance.getEntriesByType('resource')
                .map(entry => new URL(entry.name).pathname).join('|');
            })();
            "#,
        )
        .unwrap();
        let first = vm.take_pending_subresource_fetch_infos();
        assert_eq!(first.len(), 1, "{policy:?}: initial fetch");
        vm.fulfill_pending_subresource_fetch(
            first[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "first shared image load").await;
        assert_eq!(vm.eval("__reuseLoads.join('|')").unwrap(), "/shared.gif");
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "{policy:?}: an available image must not start another fetch"
        );
        run_next_image_event_task(&mut vm, &loader, "reused shared image load").await;
        let canary = vm.take_pending_subresource_fetch_infos();
        assert_eq!(canary.len(), 1, "{policy:?}: distinct URL must fetch");
        assert_eq!(canary[0].url.path(), "/canary.gif");
        vm.fulfill_pending_subresource_fetch(
            canary[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "canary image load").await;
        assert_eq!(
            vm.eval("__reuseLoads.join('|')").unwrap(),
            "/shared.gif|/shared.gif|/canary.gif",
            "{policy:?}"
        );
        assert_eq!(
            vm.eval("__reuseTimeline").unwrap(),
            "/shared.gif|/canary.gif",
            "{policy:?}"
        );
    }
}

/// Regression: a frame asking for a URL its parent had already loaded reused
/// the parent's decoded image with no request (even for `no-store`). Each
/// Document has its own list of available images, so the frame's image must
/// reach the network (or the HTTP cache) itself.
#[tokio::test]
async fn available_image_in_another_document_still_starts_its_own_fetch() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://image-reuse-documents.test/page.html",
            &loader,
        );
        vm.set_layout_policy(policy);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(
            r#"
            document.body.innerHTML = '<iframe id="reuse-documents-frame"></iframe>';
            globalThis.__reuseDocumentsFrame =
              document.getElementById('reuse-documents-frame').contentWindow;
            globalThis.__reuseDocumentsLoads = [];
            globalThis.__reuseDocumentsLoad = (doc, label) => {
              const image = doc.createElement('img');
              image.onload = () => __reuseDocumentsLoads.push(label);
              image.onerror = () => __reuseDocumentsLoads.push(label + '-error');
              image.src = 'https://image-reuse-documents.test/shared.gif';
              (doc.body || doc.documentElement).appendChild(image);
            };
            "#,
        )
        .unwrap();
        for _ in 0..32 {
            if !vm
                .run_one_oldest_ready_page_task_executor_turn(&loader)
                .await
                .unwrap()
            {
                break;
            }
        }
        assert_eq!(
            vm.eval("typeof __reuseDocumentsFrame.document.createElement")
                .unwrap(),
            "function",
            "{policy:?}: child Document"
        );

        vm.eval("__reuseDocumentsLoad(document, 'parent')").unwrap();
        let parent = vm.take_pending_subresource_fetch_infos();
        assert_eq!(parent.len(), 1, "{policy:?}: parent fetch");
        vm.fulfill_pending_subresource_fetch(
            parent[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "parent image load").await;
        assert_eq!(
            vm.eval("__reuseDocumentsLoads.join('|')").unwrap(),
            "parent",
            "{policy:?}"
        );

        vm.eval("__reuseDocumentsLoad(__reuseDocumentsFrame.document, 'frame')")
            .unwrap();
        let frame = vm.take_pending_subresource_fetch_infos();
        assert_eq!(
            frame.len(),
            1,
            "{policy:?}: the frame's Document must request the URL itself"
        );
        assert_eq!(frame[0].url.path(), "/shared.gif", "{policy:?}");
        vm.fulfill_pending_subresource_fetch(
            frame[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "frame image load").await;
        assert_eq!(
            vm.eval("__reuseDocumentsLoads.join('|')").unwrap(),
            "parent|frame",
            "{policy:?}"
        );
    }
}

#[tokio::test]
async fn implicit_image_adoption_restarts_a_pending_load_in_the_new_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-adoption.test/parent/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        const child = document.querySelector('iframe').contentDocument;
        const base = child.createElement('base');
        base.href = 'https://image-adoption.test/child/';
        child.head.appendChild(base);
        const target = child.createElement('body');
        const image = new Image();
        globalThis.loads = [];
        image.onload = () => loads.push(image.currentSrc);
        image.onerror = () => loads.push('error');
        image.src = 'moved.gif';
        document.body.appendChild(image);
        image.remove();
        "#,
    )
    .unwrap();
    let original = vm.take_pending_subresource_fetch_infos();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].url.path(), "/parent/moved.gif");

    vm.eval("target.appendChild(image)").unwrap();
    let restarted = vm.take_pending_subresource_fetch_infos();
    assert_eq!(restarted.len(), 1);
    assert_eq!(restarted[0].url.path(), "/child/moved.gif");
    vm.fulfill_pending_subresource_fetch(
        restarted[0].internal_id,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "adopted image load").await;
    assert_eq!(
        vm.eval("loads.join('|')").unwrap(),
        "https://image-adoption.test/child/moved.gif"
    );
}

#[tokio::test]
async fn decoded_scanned_image_publishes_its_original_resource_timing_before_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://scanned-image-timing.test/page.html",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let image_url = Url::parse("https://scanned-image-timing.test/preloaded.gif").unwrap();
    let request = crate::types::ImageRequestKey::with_density(
        image_url.as_str().to_owned(),
        crate::types::ImageRequestCorsMode::NoCors,
        1.0,
    );
    let crate::native_bridge::ScannedImagePreloadAdmission::Fetch(load) = vm
        ._context_host
        .borrow_mut()
        .admit_scanned_image_preload(request)
    else {
        panic!("a scanner preload must be admitted for the current Document");
    };
    let response = crate::protocol_types::NavigationResponse::from_text_body(
        image_url,
        200,
        vec![("Content-Type".into(), b"image/gif".to_vec())],
        String::new(),
    );
    let encoded = moli_parkable_image::ParkableImageManager::default()
        .from_frozen_bytes(ONE_BY_ONE_GIF.to_vec());
    load.finish_network_result(
        crate::network::RendererResourceTaskRunner::for_test(),
        std::sync::Arc::new(Ok(response)),
        Some(crate::resource::EncodedImage::uncached(encoded)),
        true,
        true,
    );
    let _outcome = tokio::time::timeout(std::time::Duration::from_secs(2), load.wait_outcome())
        .await
        .expect("the scanner must finish decoding before the element is created");
    vm.eval(
        r#"
        globalThis.__scannedTimingAtLoad = 'pending';
        const image = document.createElement('img');
        image.onload = () => {
          __scannedTimingAtLoad = performance.getEntriesByType('resource')
            .filter(entry => entry.name.endsWith('/preloaded.gif'))
            .map(entry => [entry.initiatorType, entry.responseStatus].join(':')).join('|');
        };
        image.onerror = () => __scannedTimingAtLoad = 'error';
        image.src = '/preloaded.gif';
        document.body.appendChild(image);
        "#,
    )
    .unwrap();
    if vm
        ._context_host
        .borrow()
        .has_pending_image_network_requests()
    {
        wait_for_and_apply_image_completions(&mut vm).await;
    }
    run_next_image_event_task(&mut vm, &loader, "decoded scanner image load").await;
    assert_eq!(vm.eval("__scannedTimingAtLoad").unwrap(), "img:200");
    let starts: Vec<_> = vm
        .take_network_output()
        .into_items()
        .filter_map(|item| match item {
            crate::types::ScriptNetworkOutputItem::SubresourceRequestStarted(request)
                if request.url().path() == "/preloaded.gif" =>
            {
                Some(request.observed_at())
            }
            _ => None,
        })
        .collect();
    assert_eq!(starts, [load.queued_at()]);
}

#[tokio::test]
async fn responsive_image_in_a_new_frame_uses_its_first_content_viewport() {
    for (frame_style, sizes, expected) in [
        ("width:256px", "", "256x256"),
        ("width:256px", "sizes='0px'", "0x0"),
        ("display:none", "", "0x0"),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://frame-image-size.test/",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        vm.eval(&format!(r#"
            const frame = document.createElement('iframe');
            frame.style.cssText = "{frame_style}";
            document.body.append(frame);
            const doc = frame.contentDocument;
            doc.body.innerHTML = "<img srcset='/pixel.gif 1w' {sizes}>";
            const photo = doc.querySelector('img');
            photo.onload = () => window.dimensions = [photo.naturalWidth, photo.naturalHeight].join('x');
        "#)).unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1);
        vm.fulfill_pending_subresource_fetch(
            requests[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, "frame image natural size").await;
        assert_eq!(
            vm.eval("window.dimensions").unwrap(),
            expected,
            "{frame_style}, {sizes}"
        );
    }
}

#[tokio::test]
async fn picture_selects_the_first_supported_type_hint() {
    for (hint, expected) in [
        ("", "first"),
        (" \t\n", "first"),
        (" IMAGE/PNG; charset=ignored ", "first"),
        ("image/x-png", "first"),
        ("image/apng", "first"),
        ("image/jpg", "first"),
        ("image/pjpeg", "first"),
        ("image/svg+xml", "first"),
        ("image/tiff", "second"),
        ("image/*", "second"),
        ("text/plain", "second"),
        ("image/gif, image/png", "second"),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader("https://picture.test/", &loader);
        vm.set_fetch_subresource_interception(crate::SubresourceInterceptionClasses::IMAGE);
        vm.eval(&format!(
            r#"
            const picture = document.createElement('picture');
            const source = document.createElement('source');
            source.setAttribute('type', {});
            source.srcset = 'first.gif';
            const second = document.createElement('source');
            second.type = 'image/gif';
            second.srcset = 'second.gif';
            const img = document.createElement('img');
            picture.append(source, second, img);
            document.body.append(picture);
        "#,
            serde_json::to_string(hint).unwrap()
        ))
        .unwrap();
        let requests = vm.take_pending_subresource_fetch_infos();
        assert_eq!(requests.len(), 1, "{hint:?}");
        assert_eq!(
            requests[0].url.as_str(),
            format!("https://picture.test/{expected}.gif"),
            "{hint:?}"
        );
    }
}

#[test]
fn image_loading_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-image-loading-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["img", "loading", "loading", "lazy", "lazy", "eager", "lazy"]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[tokio::test]
async fn image_attribute_updates_preserve_an_in_flight_selected_request() {
    for (attribute, assignment) in [
        (
            "src",
            "__pendingImage.src = __pendingImage.getAttribute('src')",
        ),
        ("src", "__pendingImage.src += ' '"),
        ("srcset", "__pendingImage.srcset = __pendingImage.srcset"),
        ("sizes", "__pendingImage.sizes = __pendingImage.sizes"),
        ("sizes", "__pendingImage.sizes = '200vw'"),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://pending-image-attribute.test/page.html",
            &loader,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Image,
            ),
        );
        vm.eval(&format!(
            r#"
            globalThis.__pendingImage = new Image();
            globalThis.__pendingEvents = [];
            globalThis.__pendingDecodes = [];
            __pendingImage.onload = () => __pendingEvents.push('load');
            __pendingImage.onerror = () => __pendingEvents.push('error');
            __pendingImage.src = '/pending.gif';
            if ({attribute:?} !== 'src') __pendingImage.srcset = '/pending.gif 1x';
            if ({attribute:?} === 'sizes') __pendingImage.sizes = '100vw';
            __pendingImage.decode().then(() => __pendingDecodes.push('before'),
              error => __pendingDecodes.push(error.name));
            "#
        ))
        .unwrap();
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1, "{assignment}");
        assert_eq!(
            vm.eval(&format!(
                r#"
                {assignment};
                __pendingImage.decode().then(() => __pendingDecodes.push('after'),
                  error => __pendingDecodes.push(error.name));
                [__pendingImage.complete, __pendingEvents.length, __pendingDecodes.length].join(':')
                "#
            ))
            .unwrap(),
            "false:0:0",
            "{assignment}"
        );
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "{assignment}: keep the accepted network request"
        );
        vm.fulfill_pending_subresource_fetch(
            pending[0].internal_id,
            200,
            vec![("Content-Type".into(), b"image/gif".to_vec())],
            one_by_one_gif_response_body(),
        )
        .unwrap();
        run_next_image_event_task(&mut vm, &loader, assignment).await;
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("__pendingEvents.join('|')").unwrap(),
            "load",
            "{assignment}"
        );
        finish_image_decodes(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("__pendingDecodes.sort().join('|')").unwrap(),
            "after|before",
            "{assignment}"
        );
        assert_eq!(
            vm.eval("__pendingImage.complete").unwrap(),
            "true",
            "{assignment}"
        );
        assert!(
            vm.take_pending_subresource_fetch_infos().is_empty(),
            "{assignment}: no duplicate request after completion"
        );
    }
}

#[tokio::test]
async fn srcset_auto_selects_from_published_content_width_and_updates_density_once() {
    use crate::native_bridge::element::image_selected_source;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://auto-width.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r#"
        globalThis.photo = document.createElement('img');
        globalThis.events = [];
        photo.id = 'photo';
        photo.loading = 'lazy';
        photo.sizes = 'auto';
        photo.style.cssText = 'flex:0 0 120px;min-width:0;height:60px;box-sizing:border-box;padding:20px;transform:scale(2)';
        photo.onload = () => events.push(photo.currentSrc.split('#').pop());
        document.body.style.cssText = 'display:flex;width:600px';
        document.body.append(photo);
        photo.srcset = [100,300,600].map(w => 'data:image/svg+xml,' +
            encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="'+w+'" height="10"/>') +
            '#' + w + ' ' + w + 'w').join(', ');
    "#).unwrap();
    let viewport = moli_layout::LayoutViewport::new(800, 600, 1.0);
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    run_next_image_event_task(&mut vm, &loader, "first published width").await;
    assert_eq!(
        vm.eval("events + '|' + photo.naturalWidth").unwrap(),
        "100|80"
    );
    let handle = vm.element_handle_by_id_for_test("photo").unwrap();
    let builds = vm.layout_pass_observability_for_test().1;
    for _ in 0..3 {
        assert!(
            image_selected_source(&vm._context_host.borrow(), handle)
                .unwrap()
                .ends_with("#100")
        );
    }
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    vm.eval("photo.style.flexBasis = '140px'").unwrap();
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    assert_eq!(
        vm.eval("events + '|' + photo.naturalWidth").unwrap(),
        "100|100"
    );
    assert!(
        !vm.has_ready_dom_manipulation_family_for_test(
            PageDomManipulationTestFamily::ImageLoadEvent
        )
    );
    vm.eval("photo.style.marginTop = '6000px'; photo.style.flexBasis = '520px'")
        .unwrap();
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    assert_eq!(
        vm.eval("events + '|' + photo.currentSrc.split('#').pop()")
            .unwrap(),
        "100|100"
    );
    vm.eval("photo.style.marginTop = '0px'").unwrap();
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    run_next_image_event_task(&mut vm, &loader, "changed URL").await;
    assert_eq!(
        vm.eval("events + '|' + photo.naturalWidth").unwrap(),
        "100,600|480"
    );
}

#[tokio::test]
async fn auto_size_density_change_keeps_an_in_flight_decode() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    loader.set_image_fetch_enabled(true);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://auto-width.test/", &loader);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Image,
        ),
    );
    vm.eval(
        r#"
        globalThis.photo = new Image();
        photo.loading = 'lazy';
        photo.sizes = 'auto';
        photo.style.cssText = 'width:60px;height:20px';
        photo.srcset = '/small.gif 100w, /large.gif 600w';
        document.body.append(photo);
    "#,
    )
    .unwrap();
    let viewport = moli_layout::LayoutViewport::new(800, 600, 1.0);
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    vm.eval(
        r#"
        globalThis.outcome = 'pending';
        photo.decode().then(() => outcome = 'decoded', error => outcome = error.name);
        photo.style.width = '90px';
    "#,
    )
    .unwrap();
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    vm.eval("photo.style.marginTop = '6000px'; photo.style.width = '80px'")
        .unwrap();
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    assert!(vm.take_pending_subresource_fetch_infos().is_empty());
    vm.fulfill_pending_subresource_fetch(
        pending[0].internal_id,
        200,
        vec![("Content-Type".to_owned(), b"image/gif".to_vec())],
        one_by_one_gif_response_body(),
    )
    .unwrap();
    run_next_image_event_task(&mut vm, &loader, "resized image load").await;
    finish_image_decodes(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("outcome + '|' + photo.currentSrc").unwrap(),
        "decoded|https://auto-width.test/small.gif"
    );
}
