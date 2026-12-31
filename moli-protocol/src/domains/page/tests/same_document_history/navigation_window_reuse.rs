use super::*;

const PROBE: &str = include_str!("navigation_window_reuse.js");

async fn check_navigation_window_reuse(mode: &str, replace_again: bool) {
    let mut page = SameDocumentPage::new().await;
    let result = page
        .evaluate(&format!(
            "{PROBE}\nnavigationWindowReuseProbe({mode:?}, {replace_again})"
        ))
        .await;
    let reused = matches!(mode, "http" | "srcdoc");
    let mut expected = json!({
        "sameNavigation": reused,
        "newHistory": true,
        "oldHistoryState": "SecurityError",
        "currentState": null,
        "sameHistory": true,
        "sameRealm": reused,
        "documentChanged": true,
        "marker": reused,
        "entries": if mode == "document-open" { 2 } else { 1 },
        "currentURL": true,
        "events": if reused { vec!["property", "listener"] } else { vec![] },
        "canceled": reused,
    });
    if replace_again {
        expected["second"] = json!({
            "newNavigation": true,
            "newHistory": true,
            "oldHistoryState": "SecurityError",
            "newRealm": true,
            "marker": false,
            "oldEntries": 0,
            "oldCurrentEntry": true,
            "oldEvents": [],
            "fragmentCommitted": true,
        });
    }
    assert_eq!(result, expected, "{mode}/{replace_again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_preserves_initial_http_listeners() {
    run_history_test(navigation_window_reuse_preserves_initial_http_listeners_in_local_set()).await
}

async fn navigation_window_reuse_preserves_initial_http_listeners_in_local_set() {
    for replace_again in [false, true] {
        check_navigation_window_reuse("http", replace_again).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_preserves_initial_srcdoc_listeners() {
    run_history_test(navigation_window_reuse_preserves_initial_srcdoc_listeners_in_local_set())
        .await
}

async fn navigation_window_reuse_preserves_initial_srcdoc_listeners_in_local_set() {
    for replace_again in [false, true] {
        check_navigation_window_reuse("srcdoc", replace_again).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_ends_after_document_open() {
    run_history_test(navigation_window_reuse_ends_after_document_open_in_local_set()).await
}

async fn navigation_window_reuse_ends_after_document_open_in_local_set() {
    for replace_again in [false, true] {
        check_navigation_window_reuse("document-open", replace_again).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_ends_after_initial_blank_load() {
    run_history_test(navigation_window_reuse_ends_after_initial_blank_load_in_local_set()).await
}

async fn navigation_window_reuse_ends_after_initial_blank_load_in_local_set() {
    for replace_again in [false, true] {
        check_navigation_window_reuse("blank", replace_again).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_ends_after_initial_blank_fragment_navigation() {
    run_history_test(
        navigation_window_reuse_ends_after_initial_blank_fragment_navigation_in_local_set(),
    )
    .await
}

async fn navigation_window_reuse_ends_after_initial_blank_fragment_navigation_in_local_set() {
    for replace_again in [false, true] {
        check_navigation_window_reuse("fragment", replace_again).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_window_reuse_replaces_only_the_popups_history() {
    run_history_test(async {
        let mut page = SameDocumentPage::new().await;
        let result = page
            .evaluate(
                r#"(async () => {
            const parentHistory = history;
            const popup = open('/history.html?popup');
            const before = popup.history;
            await new Promise(resolve => popup.addEventListener('load', resolve, {once: true}));
            const current = popup.history;
            popup.document.open();
            const result = {
                newHistory: current !== before,
                sameAfterOpen: current === popup.history,
                sameOpenerHistory: history === parentHistory,
                distinct: current !== history,
            };
            popup.document.close();
            popup.close();
            return result;
        })()"#,
            )
            .await;
        assert_eq!(
            result,
            json!({
                "newHistory": true,
                "sameAfterOpen": true,
                "sameOpenerHistory": true,
                "distinct": true,
            })
        );
    })
    .await;
}
