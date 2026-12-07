use anyhow::Result;
use moli_core::runtime::{Browser, BrowserConfig};
use moli_test_support::FixtureServer;
use tokio::time::Duration;
use url::Url;

fn markup_url(server: &FixtureServer, markup: &str) -> String {
    let mut url = Url::parse(&server.url("/compat/child-dynamic-markup-document")).unwrap();
    url.query_pairs_mut().append_pair("markup", markup);
    url.into()
}

#[tokio::test(flavor = "multi_thread")]
async fn main_form_navigation_events_use_submission_time_load_state() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    for method in ["get", "post"] {
        for phase in [
            "parser",
            "DOMContentLoaded",
            "load",
            "pageshow",
            "after-load",
        ] {
            let browser = Browser::new(BrowserConfig::default())?;
            let markup = format!(
                r#"<!doctype html><body><form action='/net/echo' method='{}'>
                  <input name='q' value='submitted'></form><script>
                  window.finished = new Promise(resolve => window.finish = resolve);
                  navigation.onnavigate = e => {{
                    e.preventDefault();
                    finish({{type: e.navigationType, data: e.formData && e.formData.get('q')}});
                  }};
                  function go() {{ document.forms[0].submit(); }}
                  const phase = {};
                  if (phase === 'parser') go();
                  else if (phase === 'after-load') addEventListener('load', () => setTimeout(go, 0));
                  else if (phase === 'DOMContentLoaded') document.addEventListener(phase, go);
                  else addEventListener(phase, go);
                </script>"#,
                method,
                serde_json::to_string(phase)?
            );
            let result = tokio::time::timeout(Duration::from_secs(10), async {
                let mut page = browser.fetch(&markup_url(&server, &markup)).await?;
                page.evaluate_runtime_expression_with_await_async(
                    "finished.then(value => JSON.stringify(value))",
                    true,
                )
                .await
            })
            .await??;
            assert!(
                result["exceptionDetails"].is_null(),
                "{phase}/{method}: {result}"
            );
            let result: serde_json::Value = serde_json::from_str(
                result["value"]
                    .as_str()
                    .expect("form navigation result must be JSON"),
            )?;
            assert_eq!(
                result,
                serde_json::json!({
                    "type": if phase == "after-load" { "push" } else { "replace" },
                    "data": if method == "post" { Some("submitted") } else { None },
                }),
                "{phase}/{method}"
            );
        }
    }
    server.shutdown().await;
    Ok(())
}
