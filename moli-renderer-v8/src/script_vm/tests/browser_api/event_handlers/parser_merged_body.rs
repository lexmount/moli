use super::*;

const MERGED_BODY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/parser-merged-body-handlers.html"
));

fn expected_snapshot() -> serde_json::Value {
    serde_json::json!({ "sameHandler": true, "attributeRetained": true })
}

#[tokio::test]
async fn child_parser_merged_body_handlers_are_registered_once() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://merged-body-handlers.test/",
        "<!doctype html><body></body>",
        &loader,
    );
    vm.eval(&format!(
        r#"
const mergedMarkup = {};
globalThis.mergedFrame = document.createElement('iframe');
mergedFrame.srcdoc = mergedMarkup;
document.body.append(mergedFrame);
"#,
        serde_json::to_string(MERGED_BODY).unwrap()
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(!!mergedFrame.contentWindow.mergedBodyScriptDone)",
        "true",
        "merged body parser scripts",
    )
    .await;
    let snapshots: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify(mergedFrame.contentWindow.mergedBodySnapshot)")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snapshots, expected_snapshot());
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify(mergedFrame.contentWindow.mergedBodyTrace)",
        r#"["attribute:true"]"#,
        "merged body load handlers",
    )
    .await;
    vm.eval("mergedFrame.remove()").unwrap();
}

#[test]
fn document_write_parser_merged_body_handlers_are_registered_once() {
    let mut vm = new_storage_test_vm("https://merged-body-handlers.test/");
    vm.eval(&format!(
        "document.open(); document.write({}); document.close();",
        serde_json::to_string(MERGED_BODY).unwrap()
    ))
    .unwrap();
    let snapshot: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(mergedBodySnapshot)").unwrap()).unwrap();
    assert_eq!(snapshot, expected_snapshot());
}
