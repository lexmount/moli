use super::*;

const HISTORY_REPLACE_FORWARD: &str =
    include_str!("../../../tests/fixtures/history-replace-forward.js");

#[tokio::test]
async fn cross_document_replace_preserves_forward_entries_and_states() {
    for method in ["location", "navigation"] {
        let server = StaticHttpServer::spawn(7).await;
        let base = server.base_url().origin().ascii_serialization();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(&format!("{base}/parent"), &loader);
        vm.eval(&format!(
            "{HISTORY_REPLACE_FORWARD}\n\
             globalThis.replaceForwardResult = 'pending';\n\
             historyReplaceForward({base:?}, {method:?}).then(\n\
               value => replaceForwardResult = value,\n\
               error => replaceForwardResult = String(error));"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(replaceForwardResult !== 'pending')",
            "true",
            method,
        )
        .await;
        let result: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(replaceForwardResult)").unwrap())
                .unwrap();
        assert_eq!(
            result,
            serde_json::json!({
                "paths": ["/a", "/replaced", "/c"],
                "backwardIdentity": true,
                "replacementIdentity": true,
                "forwardIdentity": true,
                "savedState": {"navigation": "forward"},
                "forwardPath": "/c",
                "classicState": {"classic": "forward"},
                "navigationState": {"navigation": "forward"},
                "replacementPath": "/replaced",
            }),
            "{method}"
        );
        assert_eq!(
            server.finish_targets().await,
            ["/a", "/b", "/c", "/b", "/replaced", "/c", "/replaced"],
            "{method}"
        );
    }
}

#[test]
fn history_snapshots_restore_structured_state_after_source_vm_is_dropped() {
    let mut source = new_storage_test_vm("https://history-snapshot.test/current");
    source
        .eval(
            r#"
        const buffer = new ArrayBuffer(4);
        new Uint8Array(buffer).set([1, 2, 3, 4]);
        const state = {
          map: new Map(), bytes: new Uint8Array(buffer), view: new DataView(buffer),
          bigint: 123n, date: new Date(123), blob: new Blob(['state']),
          exception: new DOMException('message', 'DataError'), point: new DOMPoint(1, 2)
        };
        state.map.set(state, state);
        history.replaceState(state, '');
        navigation.updateCurrentEntry({state});
        location.reload();
        "queued"
    "#,
        )
        .unwrap();
    let seed = source
        .take_pending_location_navigation_with_seed()
        .unwrap()
        .entry_seed
        .unwrap();
    drop(source);

    let mut restored = new_storage_test_vm("https://history-snapshot.test/current");
    restored.install_navigation_bootstrap_entry(Some(seed));
    assert_eq!(
        restored
            .eval(
                r#"
        [history.state, navigation.currentEntry.getState()].every(state =>
          state.map instanceof Map && state.map.get(state) === state &&
          state.bytes instanceof Uint8Array && state.view instanceof DataView &&
          state.bytes.buffer === state.view.buffer && state.view.getUint8(2) === 3 &&
          state.bigint === 123n && state.date instanceof Date && +state.date === 123 &&
          state.blob instanceof Blob && state.blob.size === 5 &&
          state.exception instanceof DOMException && state.exception.name === 'DataError' &&
          state.point instanceof DOMPoint && state.point.x === 1 && state.point.y === 2)
    "#
            )
            .unwrap(),
        "true"
    );
}
