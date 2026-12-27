use super::*;

const JOINT_HISTORY_TRAVERSAL: &str =
    include_str!("../../../tests/fixtures/joint-history-traversal.js");

#[tokio::test]
async fn joint_history_traversal_uses_commit_order_and_shared_positions() {
    for mode in [
        "back",
        "multi",
        "child",
        "queued",
        "fork",
        "cross-document",
        "cross-document-queued",
        "navigation",
        "navigation-cross-document",
        "navigation-cross-document-queued",
    ] {
        let request_count = match mode {
            "cross-document" => 10,
            "cross-document-queued"
            | "navigation-cross-document"
            | "navigation-cross-document-queued" => 9,
            _ => 2,
        };
        let server = StaticHttpServer::spawn(request_count).await;
        let base = server.base_url().origin().ascii_serialization();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(&format!("{base}/parent"), &loader);
        vm.eval(&format!(
            "{JOINT_HISTORY_TRAVERSAL}\n\
             globalThis.jointHistoryResult = 'pending';\n\
             jointHistoryTraversal({base:?}, {mode:?}).then(\n\
               value => jointHistoryResult = value,\n\
               error => jointHistoryResult = String(error));"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(jointHistoryResult !== 'pending')",
            "true",
            mode,
        )
        .await;
        let result: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(jointHistoryResult)").unwrap()).unwrap();
        let steps = result
            .as_array()
            .unwrap_or_else(|| panic!("{mode}: {result}"));
        for step in steps {
            let length = if step["label"] == "fork" { 2 } else { 3 };
            assert_eq!(step["length"], length, "{mode}: {step}");
            assert_eq!(
                step["childLengths"],
                serde_json::json!([length, length]),
                "{mode}: {step}"
            );
        }
        let expected = match mode {
            "back" => serde_json::json!(["/a0#a1", "/b0#b1"]),
            "fork" => serde_json::json!(["/a0#fork", "/b0"]),
            "cross-document"
            | "cross-document-queued"
            | "navigation-cross-document"
            | "navigation-cross-document-queued" => {
                serde_json::json!(["/a2", "/b1"])
            }
            _ => serde_json::json!(["/a0#a2", "/b0#b1"]),
        };
        let last = steps.last().unwrap();
        assert_eq!(last["paths"], expected, "{mode}: {result}");
        if mode == "fork" {
            assert_eq!(
                last["entries"],
                serde_json::json!([["/a0", "/a0#a1", "/a0#fork"], ["/b0"]])
            );
        }
        assert_eq!(server.finish_targets().await.len(), request_count, "{mode}");
    }
}
