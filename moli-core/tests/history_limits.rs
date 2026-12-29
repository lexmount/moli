use moli_core::runtime::{Browser, BrowserConfig};
use moli_test_support::FixtureServer;
use serde_json::{Value, json};
use tokio::time::Duration;

async fn evaluate(script: &str) -> Value {
    let server = FixtureServer::spawn().await.unwrap();
    let browser = Browser::new(BrowserConfig::default()).unwrap();
    let mut page = browser.fetch(&server.url("/static")).await.unwrap();
    let script = format!("{script}.then(value => JSON.stringify(value))");
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        page.evaluate_runtime_expression_with_await_async(&script, true),
    )
    .await
    .expect("history promises should settle")
    .expect("history probe");
    server.shutdown().await;
    assert!(result["exceptionDetails"].is_null(), "{result}");
    serde_json::from_str(result["value"].as_str().expect("history result as JSON")).unwrap()
}

const PROBE: &str = include_str!("fixtures/runtime/history_limits.js");

#[tokio::test(flavor = "multi_thread")]
async fn history_update_limits_preserve_conversion_order_and_pending_navigation() {
    let result = evaluate(&format!("{PROBE}\nprobeHistoryUpdateAdmission()")).await;
    assert_eq!(result["admitted"], 200);
    assert_eq!(result["conversion"], json!(["title", "url", "state"]));
    assert_eq!(
        result["errors"],
        json!(["marker", "DataCloneError", "SecurityError", "marker"])
    );
    assert_eq!(result["unchanged"], true);
    assert_eq!(result["events"], 0);
    assert_eq!(result["aborted"], false);
    assert_eq!(result["finished"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn history_update_limits_follow_the_receiver_browsing_context() {
    let result = evaluate(&format!("{PROBE}\nprobeHistoryUpdateOwners()")).await;
    assert_eq!(
        result,
        json!({
            "childLimited": true, "parentAllowed": true, "siblingAllowed": true,
            "popupAllowed": true, "retainedAcrossNavigation": true, "freshAfterRemoval": true,
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn history_update_limits_bound_reentrant_callbacks_and_release_on_return() {
    let result = evaluate(&format!("{PROBE}\nprobeHistoryUpdateRecursion()")).await;
    let rows = result.as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for row in rows {
        let count = row["count"].as_u64().unwrap();
        assert!((2..=65).contains(&count), "{row}");
        assert_eq!(row["errors"], json!([]), "{row}");
        assert_eq!(row["recovered"], true, "{row}");
        if row["mode"] == "cross-window" {
            assert_eq!(row["outcomes"], json!(["AbortError", "AbortError"]));
        }
    }
}
