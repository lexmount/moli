use super::*;

#[tokio::test(flavor = "current_thread")]
async fn cache_keys_returns_dense_arrays_without_calling_inherited_setters() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://cache-array-results.test/",
        &loader,
    );
    vm.exec(include_str!("cache_array_results.js"), None)
        .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__cacheKeyResults?.complete===true)",
        "true",
        "storage-result-array-prototype-fixture",
    )
    .await;
    assert_eq!(vm.eval("__cacheKeyResults.total").unwrap(), "96");
    assert_eq!(
        vm.eval("JSON.stringify(__cacheKeyResults.checks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
}
