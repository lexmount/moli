use super::*;

#[tokio::test(flavor = "current_thread")]
async fn blob_url_response_headers_match_bytes_and_type_in_window_and_worker() {
    let fixture = include_str!("../../../tests/fixtures/blob-response-headers.js");
    for worker in [false, true] {
        let loader = static_http_loader(std::iter::empty::<String>());
        let mut vm = new_page_task_executor_test_vm_with_loader(
            "https://blob-response-headers.test/",
            &loader,
        );
        vm.eval("globalThis.blobHeadersResult = null;").unwrap();
        let script = if worker {
            let source = format!(
                "{fixture}\nblobResponseHeaderProbe().then(postMessage, error => postMessage({{error: String(error.stack || error)}}));"
            );
            format!(
                r#"
                const workerUrl = URL.createObjectURL(new Blob([{}], {{type: 'text/javascript'}}));
                const worker = new Worker(workerUrl);
                const finish = value => {{
                    blobHeadersResult = value;
                    worker.terminate();
                    URL.revokeObjectURL(workerUrl);
                }};
                worker.onmessage = event => finish(event.data);
                worker.onerror = event => {{
                    finish({{error: event.message}});
                    event.preventDefault();
                }};
                "#,
                serde_json::to_string(&source).unwrap()
            )
        } else {
            format!(
                "{fixture}\nblobResponseHeaderProbe().then(value => {{ blobHeadersResult = value; }}, error => {{ blobHeadersResult = {{error:String(error.stack || error)}}; }});"
            )
        };
        vm.eval(&script).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while vm.eval("blobHeadersResult === null").unwrap() == "true" {
                wait_for_one_selected_page_task_executor_test_turn(&mut vm, &loader)
                    .await
                    .unwrap();
            }
        })
        .await
        .expect("Blob URL responses should settle locally");
        let result: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(blobHeadersResult)").unwrap()).unwrap();
        let checks = result["checks"]
            .as_array()
            .unwrap_or_else(|| panic!("worker={worker}: {result}"));
        let failures: Vec<_> = checks
            .iter()
            .filter(|check| check["pass"] != true)
            .collect();
        assert_eq!(result["state"], "pass", "worker={worker}: {failures:?}");
        assert_eq!(checks.len(), 490, "worker={worker}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn blob_url_fetch_and_xhr_require_the_creators_storage_key_and_partition() {
    use crate::runtime::{PageVmTaskExecutorTestHarness as Page, RendererBrowserContextRuntime};

    async fn check_reads(vm: &mut Page, loader: &ResourceRequestClient, url: &str, allowed: bool) {
        vm.eval(&format!(
            r#"(() => {{
                const url = "{url}#part";
                globalThis.readResult = null;
                const xhr = new XMLHttpRequest();
                xhr.open('GET', url, false);
                let text;
                try {{ xhr.send(); text = xhr.responseText; }} catch (e) {{ text = e.name; }}
                fetch(url).then(r => r.text(), e => e.name)
                    .then(body => {{ readResult = [text, body].join(','); }});
            }})()"#
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            vm,
            loader,
            "readResult !== null",
            "true",
            url,
        )
        .await;
        let expected = if allowed {
            "body,body"
        } else {
            "NetworkError,TypeError"
        };
        assert_eq!(vm.eval("readResult").unwrap(), expected, "{url}");
    }

    let loader = static_http_loader(std::iter::empty::<String>());
    let context = RendererBrowserContextRuntime::new();
    let other = RendererBrowserContextRuntime::new();
    let page = |url: &str, runtime| {
        Page::new_with_browser_context_runtime(Url::parse(url).unwrap(), &loader, runtime)
    };
    for origin in ["https://owner.test/", "data:text/html,opaque"] {
        let mut creator = page(origin, context.handle());
        let url = creator
            .eval("URL.createObjectURL(new Blob(['body']))")
            .unwrap();
        check_reads(&mut creator, &loader, &url, true).await;
        // Separate data: documents have distinct opaque origins even with identical URLs.
        let mut peer = page(origin, context.handle());
        check_reads(&mut peer, &loader, &url, origin.starts_with("https:")).await;
        if origin.starts_with("https:") {
            peer.set_main_navigation_policy_container(
                crate::document_runtime::DocumentPolicyContainer {
                    response_content_security_policies: vec!["sandbox allow-scripts".into()],
                    ..Default::default()
                },
            );
            check_reads(&mut peer, &loader, &url, false).await;
        }
        let mut foreign = page("https://other.test/", context.handle());
        check_reads(&mut foreign, &loader, &url, false).await;
        let mut partition = page(origin, other.handle());
        check_reads(&mut partition, &loader, &url, false).await;
        creator
            .eval(&format!("URL.revokeObjectURL({url:?})"))
            .unwrap();
        check_reads(&mut creator, &loader, &url, false).await;
    }
}

/// A Worker with a blob: script has the opaque origin of its creator. One with a
/// data: script has an opaque origin of its own.
#[tokio::test(flavor = "current_thread")]
async fn blob_urls_follow_the_opaque_origin_of_a_worker() {
    let loader = static_http_loader(std::iter::empty::<String>());
    for (worker_url, expected) in [
        (
            "URL.createObjectURL(new Blob([source], { type: 'text/javascript' }))",
            "page,worker,worker",
        ),
        (
            "'data:text/javascript,' + encodeURIComponent(source)",
            "TypeError,worker,TypeError",
        ),
    ] {
        let mut vm = new_page_task_executor_test_vm_with_loader("data:text/html,opaque", &loader);
        vm.eval(&format!(
            r#"
            globalThis.blobReads = null;
            const read = url => fetch(url).then(response => response.text(), error => error.name);
            const pageUrl = URL.createObjectURL(new Blob(['page']));
            const source = `
                const read = ${{read}};
                const workerUrl = URL.createObjectURL(new Blob(['worker']));
                Promise.all([read('${{pageUrl}}'), read(workerUrl)])
                    .then(reads => postMessage({{ workerUrl, reads }}));
            `;
            const worker = new Worker({worker_url});
            worker.onmessage = async ({{ data }}) => {{
                blobReads = [...data.reads, await read(data.workerUrl)].join();
                worker.terminate();
            }};
            worker.onerror = event => {{ blobReads = event.message; }};
            "#
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(blobReads !== null)",
            "true",
            worker_url,
        )
        .await;
        assert_eq!(vm.eval("blobReads").unwrap(), expected, "{worker_url}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn blob_url_subresources_use_the_top_level_site_but_navigation_does_not() {
    use crate::network_host::LocalUrlAccess;
    use crate::runtime::{PageVmTaskExecutorTestHarness as Page, RendererBrowserContextRuntime};
    let loader = static_http_loader(std::iter::empty::<String>());
    let context = RendererBrowserContextRuntime::new();
    let origin = Url::parse("https://owner.test/").unwrap();
    let mut page =
        Page::new_with_browser_context_runtime(origin.clone(), &loader, context.handle());
    let raw = page
        .eval("URL.createObjectURL(new Blob(['body']))")
        .unwrap();
    let url = Url::parse(&raw).unwrap();
    let read = |site: &str| {
        let key = crate::blob::ObjectUrlAccessKey::new(
            context.handle().storage_partition_identity(),
            moli_storage_key::MoliStorageKey::from_url_and_top_level_site(
                &origin,
                site.into(),
                None,
            ),
            None,
        );
        LocalUrlAccess::Resource(Some(&key))
            .resolve(&url, "GET")
            .unwrap()
    };
    assert_eq!(read("https://owner.test").unwrap().body_bytes(), b"body");
    assert!(matches!(
        read("https://other.test"),
        Err(crate::network_host::LocalUrlError::BlobUnavailable { .. })
    ));
    let navigate = || {
        LocalUrlAccess::TopLevelNavigation
            .resolve(&url, "GET")
            .unwrap()
    };
    assert_eq!(navigate().unwrap().body_bytes(), b"body");
    page.eval(&format!("URL.revokeObjectURL({raw:?})")).unwrap();
    assert!(navigate().is_err());
}

#[test]
fn null_and_stream_response_clones_detach_their_headers() {
    let mut vm = new_parsed_test_vm("https://fetch.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const rows = [];
  for (const body of [null, new ReadableStream({start(c) { c.close(); }})]) {
    const source = new Response(body, {headers: {'X-Test': 'old'}});
    const clone = source.clone();
    clone.headers.set('X-Test', 'new');
    rows.push(body === null ? clone.body === null : clone.body !== source.body,
      source.bodyUsed, source.headers.get('X-Test'), clone.headers.get('X-Test'));
  }
  return rows.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|false|old|new|true|false|old|new");
}
