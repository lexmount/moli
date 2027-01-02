use super::*;
use crate::runtime::RendererPageAccessError;

const TEST_HEAP_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Fills the heap from a function, so that nothing keeps the memory afterwards.
const FILL_THE_HEAP: &str = "(() => { const kept = []; for (;;) kept.push([1, 2, 3]); })()";

fn initialize_runtime_with_small_heaps() -> JsRuntimeOwner {
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .limit_document_isolate_heaps_for_testing(TEST_HEAP_LIMIT_BYTES);

    runtime
}

async fn evaluate(
    page: &RendererPageHandle,
    expression: &str,
    await_promise: bool,
) -> anyhow::Result<Option<serde_json::Value>> {
    let command = page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: expression.to_owned(),
        await_promise,
    });
    let (reply, _) = tokio::time::timeout(Duration::from_secs(60), command)
        .await
        .expect("a command must not wait for a crashed page")?;

    Ok(renderer_json_value(reply))
}

fn assert_page_is_gone(result: anyhow::Result<Option<serde_json::Value>>) {
    let error = result.expect_err("a crashed page must refuse its commands");
    assert!(
        matches!(
            error.downcast_ref::<RendererPageAccessError>(),
            Some(
                RendererPageAccessError::Missing { .. } | RendererPageAccessError::Retiring { .. }
            )
        ),
        "{error:#}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_with_a_full_heap_ends_without_a_protocol_client() {
    let runtime = initialize_runtime_with_small_heaps();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/full-heap").unwrap(),
        "<!doctype html><body>page</body>",
    )
    .await;

    // A task of the page fills the heap while this command waits.
    let waiting = evaluate(
        &page,
        &format!("new Promise(() => setTimeout(() => {FILL_THE_HEAP}, 0))"),
        true,
    )
    .await;
    assert_page_is_gone(waiting);

    assert_page_is_gone(evaluate(&page, "1 + 1", false).await);
    page.close_async()
        .await
        .expect("the owner of a crashed page can still close it");
}

async fn heap_size_limit(page: &RendererPageHandle) -> usize {
    let (reply, _) = page
        .run_async_command(RendererPageCommand::RuntimeHeapUsage)
        .await
        .expect("a related page keeps running");
    match reply {
        RendererPageReply::RuntimeHeapUsage(usage) => usage.heap_size_limit,
        _ => panic!("expected the heap usage of the page"),
    }
}

/// A popup shares the isolate of its opener, and with it the heap limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crashes_of_related_pages_do_not_raise_their_shared_heap_limit() {
    let runtime = initialize_runtime_with_small_heaps();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut opener = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/opener").unwrap(),
        "<!doctype html><body>opener</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    let original_limit = heap_size_limit(&opener).await;

    for _ in 0..2 {
        rx.drain();
        let opened = evaluate(&opener, "!!open('about:blank', '_blank')", false).await;
        assert_eq!(opened.unwrap(), Some(serde_json::json!(true)));
        let activations = popup_activations_for_page(&rx.drain(), &opener);
        assert_eq!(activations.len(), 1);
        let pending = activations[0].pending_auxiliary_page().unwrap();
        let crate::RendererPopupActivationParts {
            session_storage_store,
            initial_empty_document_storage_key,
            ..
        } = activations[0].clone().into_parts();
        let blank = url::Url::parse("about:blank").unwrap();
        let (popup, _, _, _, _) = runtime
            .start_create_html_page_from_response(
                pending.page_reservation(),
                blank.clone(),
                blank,
                None,
                false,
                0,
                200,
                vec![("content-type".to_owned(), b"text/html".to_vec())],
                &loader,
                crate::RendererWebStorageHandles::new(
                    moli_web_storage::new_test_web_storage_store(),
                    session_storage_store.unwrap(),
                ),
                "<!doctype html><body>popup</body>".to_owned(),
                initial_empty_document_storage_key,
                RendererTopLevelNavigationDispatch::DelegateToBrowser,
                crate::RendererDocumentOptions::default(),
            )
            .unwrap()
            .await_ready()
            .await
            .unwrap();

        // The page still answers this command; its crash follows the answer.
        let _ = evaluate(&popup, FILL_THE_HEAP, false).await;

        assert_eq!(heap_size_limit(&opener).await, original_limit);
        assert_page_is_gone(evaluate(&popup, "1 + 1", false).await);
    }

    opener.close_async().await.unwrap();
}
