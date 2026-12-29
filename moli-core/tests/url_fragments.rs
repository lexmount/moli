use std::time::Duration;

use anyhow::{Context, Result};
use moli_core::{
    LayoutPolicy,
    runtime::{Browser, BrowserConfig},
};
use moli_test_support::FixtureServer;
use serde_json::json;
use url::Url;

/// The element `c` starts at 1000 px.
const FRAME: &str = "<!doctype html><style>body, p { margin:0 }</style>
    <a id=link href='#c'>c</a>
    <div style='position:absolute; top:1000px; height:4000px'><p id=c>Part</div>
    <script>
      addEventListener('load', () => {
        link.click();
        parent.postMessage(String(scrollY), '*');
      });
    </script>";

/// The elements `c` and `d` start at 1000 px and 2000 px. After each `hashchange` the
/// frame notes its address, position, target and number of new history entries.
const OPAQUE_FRAME: &str = "<!doctype html>
    <style>body, p { margin:0 } p { position:absolute }</style>
    <p id=c style='top:1000px'>c</p><p id=d style='top:2000px; height:4000px'>d</p>
    <script>
      const steps = [];
      let initialLength;
      addEventListener('load', () => setTimeout(() => {
        initialLength = history.length;
        location.hash = 'c';
      }));
      addEventListener('hashchange', () => {
        const target = document.querySelector(':target');
        const added = history.length - initialLength;
        steps.push([location.hash, scrollY, target && target.id, added].join(' '));
        if (steps.length === 1) {
          // The base URL of a srcdoc document is that of its parent.
          location.href = location.protocol === 'data:' ? '#d' : 'about:srcdoc#d';
        } else {
          parent.postMessage(steps.join(), '*');
        }
      });
    </script>";

#[tokio::test]
async fn location_scrolls_a_frame_with_an_opaque_origin() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let encoded: String = url::form_urlencoded::byte_serialize(OPAQUE_FRAME.as_bytes()).collect();
    let data_url = format!("data:text/html,{}", encoded.replace('+', "%20"));
    let srcdoc = serde_json::to_string(OPAQUE_FRAME)?.replace("</", "<\\/");

    for frame_setup in [
        format!("frame.src = {}", serde_json::to_string(&data_url)?),
        format!("frame.sandbox = 'allow-scripts'; frame.srcdoc = {srcdoc}"),
    ] {
        let markup = format!(
            "<!doctype html><iframe id=frame style='height:200px'></iframe>
             <script>
               let steps = '';
               onmessage = event => {{ steps = event.data }};
               {frame_setup};
             </script>"
        );
        let mut url = Url::parse(&server.url("/compat/child-dynamic-markup-document"))?;
        url.query_pairs_mut()
            .append_pair("type", "text/html")
            .append_pair("markup", &markup);

        let mut page = browser.fetch(url.as_str()).await?;
        browser
            .wait_for_script_truthy(&mut page, "steps !== ''", Duration::from_secs(3))
            .await?;
        let result = page.evaluate_runtime_expression_async("steps").await?;
        let steps = result.get("value").context("script value")?;
        assert_eq!(steps, &json!("#c 1000 c 1,#d 2000 d 2"), "{frame_setup}");
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_fragment_in_a_frame_does_not_scroll_a_page_of_another_origin() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let encoded: String = url::form_urlencoded::byte_serialize(FRAME.as_bytes()).collect();
    let frame_url = format!("data:text/html,{}", encoded.replace('+', "%20"));
    let markup = format!(
        "<!doctype html><body style='margin:0'><div style='height:3000px'></div>
         <iframe id=frame style='display:block; height:200px; border:0'></iframe>
         <div style='height:4000px'></div>
         <script>
           let framePosition = 'none';
           onmessage = event => {{ framePosition = event.data }};
           frame.src = {};
         </script>",
        serde_json::to_string(&frame_url)?
    );
    let mut url = Url::parse(&server.url("/compat/child-dynamic-markup-document"))?;
    url.query_pairs_mut()
        .append_pair("type", "text/html")
        .append_pair("markup", &markup);

    let mut page = browser.fetch(url.as_str()).await?;
    browser
        .wait_for_script_truthy(
            &mut page,
            "framePosition !== 'none'",
            Duration::from_secs(3),
        )
        .await?;
    let result = page
        .evaluate_runtime_expression_async("[framePosition, scrollY].join()")
        .await?;
    let positions = result.get("value").context("script value")?;
    assert_eq!(positions, &json!("1000,0"));

    server.shutdown().await;
    Ok(())
}
