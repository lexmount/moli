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
        let url = markup_url(&server, &markup)?;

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
    let url = markup_url(&server, &markup)?;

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

fn markup_url(server: &FixtureServer, markup: &str) -> Result<Url> {
    let mut url = Url::parse(&server.url("/compat/child-dynamic-markup-document"))?;
    url.query_pairs_mut()
        .append_pair("type", "text/html")
        .append_pair("markup", markup);
    Ok(url)
}

// Run each action and its synchronous observations in one script. Separate
// evaluations would let the navigation completion microtask run in between.
async fn frame_scroll_trace(initial_fragment: Option<&str>, actions: &str) -> Result<String> {
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let mut child = markup_url(
        &server,
        r##"<!doctype html><style>*{margin:0}body{height:5000px}</style>
        <a id="go" href="#c">go</a>
        <p id="c" style="position:absolute;top:1000px;height:30px">target</p>
        <script>addEventListener("load", () => window.atLoad = scrollY)</script>"##,
    )?;
    child.set_fragment(initial_fragment);
    let markup = format!(
        r#"<!doctype html><style>*{{margin:0}}body{{height:5000px}}
        iframe{{display:block;border:0;width:400px;height:220px}}</style>
        <div style="height:2200px"></div>
        <iframe id="child" name="dest" src="{}"></iframe>
        <a id="outer" target="dest">outer link</a>
        <script>
          addEventListener("load", () => setTimeout(async () => {{
            const frame = document.getElementById("child");
            const w = frame.contentWindow;
            const link = w.document.getElementById("go");
            const outer = document.getElementById("outer");
            const next = (target, name) => new Promise(resolve =>
                target.addEventListener(name, resolve, {{once:true}}));
            const results = [];
            {actions}
            window.trace = results.join();
          }}, 0), {{once:true}});
        </script>"#,
        child.as_str().replace('&', "&amp;")
    );
    let url = markup_url(&server, &markup)?;
    let mut page = browser.fetch(url.as_str()).await?;
    browser
        .wait_for_script_truthy(
            &mut page,
            "typeof window.trace === 'string'",
            Duration::from_secs(3),
        )
        .await?;
    let result = page
        .evaluate_runtime_expression_async("window.trace")
        .await?;
    server.shutdown().await;
    Ok(result["value"]
        .as_str()
        .context("missing scroll trace")?
        .to_owned())
}

#[tokio::test]
async fn frame_fragment_scroll_happens_once_between_popstate_and_return() -> Result<()> {
    for action in ["link.click()", "outer.click()", "w.location.hash = 'c'"] {
        let trace = frame_scroll_trace(
            None,
            &format!(
                r#"
            outer.href = link.href;
            w.scrollTo(0, 150);
            w.onpopstate = () => results.push(w.scrollY);
            const changed = next(w, "hashchange");
            {action};
            results.push(w.scrollY, scrollY);
            w.scrollTo(0, 345);
            await changed;
            results.push(w.scrollY);
        "#
            ),
        )
        .await?;
        assert_eq!(trace, "150,1000,2200,345", "{action}");
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_frame_fragments_leave_both_windows_in_place() -> Result<()> {
    let trace = frame_scroll_trace(
        None,
        r#"
        w.scrollTo(0, 150);
        w.navigation.onnavigate = e => e.preventDefault();
        link.click();
        await Promise.resolve();
        results.push(w.location.hash, w.scrollY, scrollY);
        w.navigation.onnavigate = null;
        w.location.hash = "top";
        results.push(w.scrollY, scrollY);
    "#,
    )
    .await?;
    assert_eq!(trace, ",150,0,0,2200");
    Ok(())
}

#[tokio::test]
async fn frame_history_rechecks_a_moved_anchor_and_restores_a_saved_offset() -> Result<()> {
    let trace = frame_scroll_trace(
        None,
        r#"
        w.scrollTo(0, 175);
        link.click();
        w.scrollTo(0, 200);
        w.location.hash = "missing";
        w.document.getElementById("c").style.top = "1600px";
        for (let i = 0; i < 2; ++i) {
            const back = next(w, "popstate");
            w.history.back();
            await back;
            await new Promise(resolve => setTimeout(resolve, 0));
            results.push(w.location.hash, w.scrollY);
        }
    "#,
    )
    .await?;
    assert_eq!(trace, "#c,1600,,175");
    Ok(())
}

#[tokio::test]
async fn child_load_scrolls_before_load_and_reload_keeps_the_saved_position() -> Result<()> {
    let trace = frame_scroll_trace(
        Some("c"),
        r#"
        results.push(w.atLoad, w.scrollY, scrollY);
        w.scrollTo(0, 250);
        const loaded = next(frame, "load");
        w.location.reload();
        await loaded;
        results.push(frame.contentWindow.atLoad, frame.contentWindow.scrollY);
        frame.contentWindow.history.scrollRestoration = "manual";
        const manual = next(frame, "load");
        frame.contentWindow.location.reload();
        await manual;
        results.push(frame.contentWindow.atLoad);
    "#,
    )
    .await?;
    assert_eq!(trace, "1000,1000,2200,250,250,1000");
    Ok(())
}

#[tokio::test]
async fn same_url_link_replaces_the_entry_and_loads_a_document() -> Result<()> {
    let trace = frame_scroll_trace(
        None,
        r#"
        const original = frame.contentDocument;
        const length = w.history.length;
        w.navigation.onnavigate = e => results.push(e.navigationType, e.destination.sameDocument);
        const loaded = next(frame, "load");
        outer.href = w.location.href;
        outer.click();
        await loaded;
        results.push(frame.contentDocument === original, frame.contentWindow.history.length - length);
    "#,
    )
    .await?;
    assert_eq!(trace, "replace,false,false,0");
    Ok(())
}
