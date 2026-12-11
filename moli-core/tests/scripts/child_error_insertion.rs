use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn child_parser_fetch_error_handler_observes_loading_document() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    for source in [
        server.url("/missing-child-parser-script.js"),
        "no-such-script-scheme:missing".to_owned(),
    ] {
        let mut page = browser.fetch(&server.url("/static")).await?;
        let expression = r#"new Promise(resolve => {
          let during = null;
          globalThis.childErrorObserved = value => { during = value; };
          const frame = document.createElement('iframe');
          frame.onload = () => resolve(JSON.stringify({
            during, after: frame.contentDocument.readyState,
            tail: frame.contentDocument.getElementById('tail').textContent
          }));
          const handler = "function failed(event) { parent.childErrorObserved({"
            + "readyState: document.readyState, currentScriptIsNull: document.currentScript === null,"
            + "tailMissing: document.getElementById('tail') === null, eventType: event.type}); }";
          frame.srcdoc = '<!doctype html><head><script>' + handler + '<' + '/script></head>'
            + '<body><script src="' + SOURCE + '" onerror="failed(event)"><' + '/script>'
            + '<span id="tail">tail</span>';
          document.body.append(frame);
        })"#
        .replace("SOURCE", &serde_json::to_string(&source)?);
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            page.evaluate_runtime_expression_with_await_async(&expression, true),
        )
        .await??;
        let result: serde_json::Value =
            serde_json::from_str(result["value"].as_str().expect("child parser probe"))?;
        assert_eq!(
            result,
            serde_json::json!({
                "during": {
                    "readyState": "loading",
                    "currentScriptIsNull": true,
                    "tailMissing": true,
                    "eventType": "error",
                },
                "after": "complete",
                "tail": "tail",
            }),
            "{source}"
        );
    }
    server.shutdown().await;
    Ok(())
}
