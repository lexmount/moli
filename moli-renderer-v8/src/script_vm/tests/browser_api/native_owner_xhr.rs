use super::*;

#[tokio::test]
async fn xhr_resolves_native_owners_in_window_dedicated_and_shared_workers() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        "http://localhost/",
        &loader,
    );
    vm.eval(&format!(
        "globalThis.nativeOwnerXhrChecks = null; const probe = {}; probe().then(result => {{nativeOwnerXhrChecks = result;}}, error => {{nativeOwnerXhrChecks = {{error: String(error), stack: error.stack}};}});",
        include_str!("native_owner_xhr.js"),
    ))
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while vm.eval("nativeOwnerXhrChecks !== null").unwrap() != "true" {
            runtime.drain_shared_worker_service_lane();
            super::service_worker_drain::drain_service_worker_test_turn(&mut vm, &runtime, &loader)
                .await;
        }
    })
    .await
    .expect("XHR owner checks must finish through normal Page and Worker tasks");
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(nativeOwnerXhrChecks)").unwrap()).unwrap();
    assert_eq!(result["total"], 18, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[tokio::test]
async fn document_open_navigation_abort_does_not_touch_a_reopened_xhr() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://document-open-reused-xhr.test/",
        "<!doctype html><body>parent",
        &loader,
    );
    vm.eval(
        r#"
globalThis.__documentAbortReuse = [];
const f = document.body.appendChild(document.createElement('iframe'));
const w = f.contentWindow, d = w.document;
w.fetch('/pending-fetch').catch(() => __documentAbortReuse.push('fetch'));
const xhr = new w.XMLHttpRequest();
xhr.open('GET', '/pending-xhr');
xhr.onabort = () => __documentAbortReuse.push('old xhr');
xhr.send();
w.location.href='/replacement';
d.open();
xhr.open('GET', '/new-xhr');
"#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify(__documentAbortReuse)",
        r#"["fetch"]"#,
        "reopened XHR ignores queued document abort",
    )
    .await;
    assert_eq!(vm.eval("String(xhr.readyState)").unwrap(), "1");
}

#[tokio::test]
async fn window_stop_queued_abort_does_not_change_a_reopened_xhr() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://window-stop-reopened-xhr.test/",
        "<!doctype html><body>parent",
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
globalThis.__windowStopReuse = [];
fetch('/pending-fetch').catch(() => __windowStopReuse.push('fetch'));
const xhr = new XMLHttpRequest();
xhr.open('GET', '/pending-xhr');
xhr.onabort = () => __windowStopReuse.push('stale abort');
xhr.send();
stop();
xhr.open('GET', '/replacement-xhr');
JSON.stringify([__windowStopReuse, xhr.readyState, xhr.status]);
"#,
        )
        .unwrap(),
        "[[],1,0]"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify(__windowStopReuse)",
        r#"["fetch"]"#,
        "reopened XHR suppresses the queued stop abort",
    )
    .await;
    assert_eq!(vm.eval("String(xhr.readyState)").unwrap(), "1");
}
