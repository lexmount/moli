use std::time::Duration;

use anyhow::{Context, Result};
use moli_core::{
    LayoutPolicy,
    runtime::{Browser, BrowserConfig},
};
use moli_test_support::FixtureServer;
use url::form_urlencoded;

const CHILD: &str = "<!doctype html><style>*{margin:0}body{height:6000px}</style>
    <a id=go href='#c'>go</a>
    <p id=c style='position:absolute;top:1000px;height:30px'>c</p>
    <p id=d style='position:absolute;top:2000px'>d</p>
    <script>
      addEventListener('load', () => window.atLoad = scrollY);
      addEventListener('pageshow', () => window.atShow = scrollY);
    </script>";

fn markup_path(markup: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("type", "text/html")
        .append_pair("markup", markup)
        .finish();
    format!("/compat/child-dynamic-markup-document?{query}")
}

async fn frame_trace(attributes: &str, script: &str) -> Result<String> {
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let markup = format!(
        r#"<!doctype html><style>*{{margin:0}}body{{height:5000px}}
        iframe{{display:block;border:0;width:400px;height:220px}}</style>
        <div style="height:2200px"></div>
        <iframe id="child" name="dest" {attributes}></iframe>
        <a id="outer" target="dest">outer link</a>
        <script>
          const frame = document.getElementById("child");
          {script}
        </script>"#
    );
    let mut page = browser.fetch(&server.url(&markup_path(&markup))).await?;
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

async fn opaque_frame_trace(actions: &str, sandboxed_srcdoc: bool) -> Result<String> {
    let child = format!("{CHILD}<script>{actions}</script>");
    let setup = if sandboxed_srcdoc {
        let srcdoc = serde_json::to_string(&child)?.replace("</", "<\\/");
        format!("frame.sandbox = 'allow-scripts'; frame.srcdoc = {srcdoc}")
    } else {
        let encoded: String = form_urlencoded::byte_serialize(child.as_bytes()).collect();
        format!(
            "frame.src = 'data:text/html,{}'",
            encoded.replace('+', "%20")
        )
    };
    let script = format!("onmessage = e => window.trace = [e.data, scrollY].join(); {setup}");
    frame_trace("", &script).await
}

#[tokio::test]
async fn location_scrolls_a_frame_with_an_opaque_origin() -> Result<()> {
    let actions = r#"
        const steps = [];
        let initialLength;
        addEventListener('load', () => setTimeout(() => {
          initialLength = history.length;
          location.hash = 'c';
        }));
        addEventListener('hashchange', () => {
          const target = document.querySelector(':target');
          steps.push([location.hash, scrollY, target?.id, history.length - initialLength].join(' '));
          if (steps.length === 1) {
            // A srcdoc document uses the parent URL as its base.
            location.href = location.protocol === 'data:' ? '#d' : 'about:srcdoc#d';
          } else {
            parent.postMessage(steps.join(), '*');
          }
        });
    "#;
    for sandboxed_srcdoc in [false, true] {
        let trace = opaque_frame_trace(actions, sandboxed_srcdoc).await?;
        assert_eq!(
            trace, "#c 1000 c 1,#d 2000 d 2,0",
            "srcdoc={sandboxed_srcdoc}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_fragment_in_a_frame_does_not_scroll_a_page_of_another_origin() -> Result<()> {
    let actions = r#"
        addEventListener('load', () => {
          document.getElementById('go').click();
          parent.postMessage(scrollY, '*');
        });
    "#;
    assert_eq!(opaque_frame_trace(actions, false).await?, "1000,0");
    Ok(())
}

// Keep the action and its synchronous observations in the same script, before
// the navigation completion microtask can run.
async fn frame_scroll_trace(fragment: &str, actions: &str) -> Result<String> {
    let path = markup_path(CHILD).replace('&', "&amp;");
    let script = format!(
        r#"
        addEventListener("load", () => setTimeout(async () => {{
            const w = frame.contentWindow;
            const link = w.document.getElementById("go");
            const outer = document.getElementById("outer");
            const next = (target, name) => new Promise(resolve =>
                target.addEventListener(name, resolve, {{once:true}}));
            const results = [];
            {actions}
            window.trace = results.join();
        }}), {{once:true}});
    "#
    );
    frame_trace(&format!("src=\"{path}{fragment}\""), &script).await
}

#[tokio::test]
async fn frame_fragment_scroll_happens_once_between_popstate_and_return() -> Result<()> {
    for action in ["link.click()", "outer.click()", "w.location.hash = 'c'"] {
        let actions = format!(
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
        );
        assert_eq!(
            frame_scroll_trace("", &actions).await?,
            "150,1000,2200,345",
            "{action}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_frame_fragments_leave_both_windows_in_place() -> Result<()> {
    let actions = r#"
        w.scrollTo(0, 150);
        w.navigation.onnavigate = e => e.preventDefault();
        link.click();
        await Promise.resolve();
        results.push(w.location.hash, w.scrollY, scrollY);
        w.navigation.onnavigate = null;
        w.location.hash = "top";
        results.push(w.scrollY, scrollY);
    "#;
    assert_eq!(frame_scroll_trace("", actions).await?, ",150,0,0,2200");
    Ok(())
}

#[tokio::test]
async fn frame_history_rechecks_a_moved_anchor_and_restores_a_saved_offset() -> Result<()> {
    let actions = r#"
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
    "#;
    assert_eq!(frame_scroll_trace("", actions).await?, "#c,1600,,175");
    Ok(())
}

#[tokio::test]
async fn reload_exposes_the_anchor_until_pageshow_then_restores_the_saved_position() -> Result<()> {
    let actions = r#"
        results.push(w.atLoad, w.scrollY, scrollY);
        for (const [before, after] of [
            ["auto", null], ["manual", null], ["auto", "manual"], ["manual", "auto"]
        ]) {
            const child = frame.contentWindow;
            child.history.scrollRestoration = before;
            child.scrollTo(0, 250);
            const loaded = next(frame, "load");
            child.location.reload();
            await loaded;
            const page = frame.contentWindow;
            const duringLoad = page.scrollY;
            if (after) page.history.scrollRestoration = after;
            await new Promise(resolve => setTimeout(resolve, 0));
            results.push([page.atLoad, duringLoad, page.atShow, page.scrollY].join(" "));
        }
    "#;
    let trace = frame_scroll_trace("#c", actions).await?;
    assert_eq!(
        trace,
        concat!(
            "1000,1000,2200,",
            "1000 1000 1000 250,",
            "1000 1000 1000 1000,",
            "1000 1000 1000 1000,",
            "1000 1000 1000 250"
        )
    );
    Ok(())
}

#[tokio::test]
async fn reload_tracks_the_document_across_a_parser_replacement() -> Result<()> {
    let actions = r#"
        w.scrollTo(0, 321);
        const loaded = next(frame, "load");
        w.location.reload();
        await loaded;
        const page = frame.contentWindow;
        results.push(page.scrollY);
        const doc = page.document;
        doc.open();
        doc.write("<!doctype html><style>*{margin:0}body{height:5000px}</style>fresh");
        doc.close();
        page.scrollTo(0, 543);
        await new Promise(resolve => setTimeout(resolve, 0));
        results.push(page.scrollY, scrollY);
    "#;
    assert_eq!(frame_scroll_trace("#c", actions).await?, "1000,321,2200");
    Ok(())
}

#[tokio::test]
async fn cross_document_traversal_restores_each_frame_entry_independently() -> Result<()> {
    for (fragment, mode, expected) in [
        ("", "auto", "321,321,auto,432,432,auto"),
        ("#c", "auto", "1000,321,auto,432,432,auto"),
        ("#c", "manual", "0,0,manual,432,432,auto"),
    ] {
        let actions = format!(
            r##"
            if ("{mode}" === "manual") w.history.scrollRestoration = "manual";
            w.scrollTo(0, 321);
            const loaded = next(frame, "load");
            w.location.assign(w.location.href.split("#")[0] + "&second");
            await loaded;
            await new Promise(resolve => setTimeout(resolve, 0));
            frame.contentWindow.scrollTo(0, 432);
            for (const step of ["back", "forward"]) {{
                const changed = next(frame, "load");
                frame.contentWindow.history[step]();
                await changed;
                await new Promise(resolve => setTimeout(resolve, 0));
                const page = frame.contentWindow;
                results.push(page.atLoad, page.scrollY, page.history.scrollRestoration);
            }}
        "##
        );
        let trace = frame_scroll_trace(fragment, &actions).await?;
        assert_eq!(trace, expected, "{fragment} {mode}");
    }
    Ok(())
}

#[tokio::test]
async fn same_url_link_replaces_the_entry_and_loads_a_document() -> Result<()> {
    let actions = r#"
        const original = frame.contentDocument;
        const length = w.history.length;
        w.navigation.onnavigate = e => results.push(e.navigationType, e.destination.sameDocument);
        const loaded = next(frame, "load");
        outer.href = w.location.href;
        outer.click();
        await loaded;
        results.push(frame.contentDocument === original, frame.contentWindow.history.length - length);
    "#;
    assert_eq!(
        frame_scroll_trace("", actions).await?,
        "replace,false,false,0"
    );
    Ok(())
}

/// The nested frame holds `load` back until the timer of `afterParsing` has run.
/// `c` starts at 1000 px.
const SLOW_FRAME: &str = "<!doctype html>
    <style>* { margin:0 } body { height:6000px } p { position:absolute }</style>
    <p id=c style='top:1000px'>c</p><p id=d style='top:2000px'>d</p>
    <div id=box style='position:absolute; top:3000px; width:200px; height:100px; overflow:auto'>
      <p id=e style='top:700px'>e</p><p style='top:2000px'>end</p>
    </div>
    <details id=fold><p id=f style='top:1200px'>f</p></details>
    <iframe src='/wait-until-very-slow-data' style='position:absolute; top:0'></iframe>
    <script>
      const positions = [];
      let position = () => scrollY;
      const note = () => positions.push(document.readyState, position());
      const inContentLoaded = action => document.addEventListener('DOMContentLoaded', action);
      const afterParsing = action => inContentLoaded(() => setTimeout(() => { note(); action() }));
      addEventListener('load', () => {
        note();
        parent.postMessage([NAME, positions.join(' ')], '*');
      });
    </script>";

// The expected positions are those of Chrome 156, also for a main document.
#[tokio::test]
async fn a_frame_goes_to_its_fragment_after_parsing_and_again_at_load_if_nothing_scrolled()
-> Result<()> {
    let cases = [
        ("plain", "#c", "afterParsing(() => {})", 1000, 1000),
        (
            "scroll in DOMContentLoaded",
            "#c",
            "inContentLoaded(() => scrollTo(0, 345)); afterParsing(() => {})",
            1000,
            1000,
        ),
        (
            "scroll after parsing",
            "#c",
            "afterParsing(() => scrollTo(0, 345))",
            1000,
            345,
        ),
        (
            "top with a scroll in DOMContentLoaded",
            "#top",
            "inContentLoaded(() => scrollTo(0, 345)); afterParsing(() => {})",
            0,
            0,
        ),
        (
            "top with a scroll after parsing",
            "#top",
            "afterParsing(() => scrollTo(0, 345))",
            0,
            345,
        ),
        (
            "hash and scroll in DOMContentLoaded",
            "",
            "inContentLoaded(() => { location.hash = 'c'; scrollTo(0, 345) }); afterParsing(() => {})",
            1000,
            1000,
        ),
        (
            "replaceState in DOMContentLoaded",
            "",
            "inContentLoaded(() => history.replaceState(null, '', '#c')); afterParsing(() => {})",
            1000,
            1000,
        ),
        (
            "replaceState after parsing",
            "",
            "afterParsing(() => history.replaceState(null, '', '#c'))",
            0,
            0,
        ),
        (
            "target moves",
            "#c",
            "afterParsing(() => { c.style.top = '1500px' })",
            1000,
            1500,
        ),
        (
            "target moves after a scroll",
            "#c",
            "afterParsing(() => { scrollTo(0, 345); c.style.top = '1500px' })",
            1000,
            345,
        ),
        (
            "target moves after a scroll away and back",
            "#c",
            "afterParsing(() => { scrollTo(0, 0); scrollTo(0, 1000); c.style.top = '1500px' })",
            1000,
            1000,
        ),
        (
            "target in a box",
            "#e",
            "position = () => box.scrollTop; afterParsing(() => { e.style.top = '900px' })",
            700,
            900,
        ),
        (
            "scroll of the box of the target",
            "#e",
            "position = () => box.scrollTop; afterParsing(() => { box.scrollTop = 50 })",
            700,
            50,
        ),
        (
            "target moves after a scroll of another box",
            "#c",
            "afterParsing(() => { box.scrollTop = 50; c.style.top = '1500px' })",
            1000,
            1000,
        ),
        (
            "target moves after a scroll of the page around the frame",
            "#c",
            "afterParsing(() => { parent.scrollTo(0, 50); c.style.top = '1500px' })",
            1000,
            1500,
        ),
        (
            "target moves in a details element",
            "#f",
            "afterParsing(() => { f.style.top = '1500px' })",
            1200,
            1500,
        ),
        (
            "target moves after its details element is closed",
            "#f",
            "position = () => fold.open ? scrollY : -scrollY;
             afterParsing(() => { fold.open = false; f.style.top = '1500px' })",
            1200,
            -1200,
        ),
        (
            "target added after parsing",
            "#late",
            "afterParsing(() => { d.id = 'late' })",
            0,
            0,
        ),
    ];
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let mut markup = "<!doctype html><script>
          const traces = {};
          onmessage = event => { traces[event.data[0]] = event.data[1] };
        </script>"
        .to_owned();
    for (name, fragment, script, _, _) in cases {
        let frame = SLOW_FRAME.replace("NAME", &serde_json::to_string(name)?);
        let url = server.url(&markup_path(&format!("{frame}<script>{script}</script>")));
        let source = format!("{url}{fragment}").replace('&', "&amp;");
        markup.push_str(&format!(
            "<iframe src=\"{source}\" style='width:400px; height:220px; border:0'></iframe>"
        ));
    }

    let mut page = browser.fetch(&server.url(&markup_path(&markup))).await?;
    let is_done = format!("Object.keys(traces).length === {}", cases.len());
    browser
        .wait_for_script_truthy(&mut page, &is_done, Duration::from_secs(20))
        .await?;
    let result = page
        .evaluate_runtime_expression_async("JSON.stringify(traces)")
        .await?;
    let traces: serde_json::Value =
        serde_json::from_str(result["value"].as_str().context("missing traces")?)?;
    for (name, _, _, after_parsing, at_load) in cases {
        let expected = format!("interactive {after_parsing} complete {at_load}");
        assert_eq!(traces[name], expected, "{name}");
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_document_opened_by_a_script_during_the_scroll_at_load_stays_loading() -> Result<()> {
    // Following the target starts the lazy image, which the policy blocks.
    let frame = "<!doctype html>
        <meta http-equiv=Content-Security-Policy content=\"img-src 'none'\">
        <style>* { margin:0 } body { height:12000px } p, img { position:absolute }</style>
        <p id=c style='top:1000px'>c</p>
        <img src=/blocked.png loading=lazy width=10 height=10 style='top:10000px'>
        <iframe src='/wait-until-very-slow-data'></iframe>
        <script>
          document.addEventListener('securitypolicyviolation', () => {
            document.open();
            document.write('<p>new</p>');
            setTimeout(() => {
              parent.postMessage(document.readyState + ' ' + document.body.textContent, '*');
              document.close();
            }, 50);
          });
          document.addEventListener('DOMContentLoaded', () => setTimeout(() => {
            c.style.top = '10000px';
          }));
        </script>";
    let server = FixtureServer::spawn().await?;
    let browser =
        Browser::new(BrowserConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let source = server.url(&markup_path(frame)).replace('&', "&amp;");
    let markup = format!(
        "<!doctype html><script>onmessage = event => {{ window.result = event.data }}</script>
         <iframe src=\"{source}#c\" style='width:400px; height:220px'></iframe>"
    );

    let mut page = browser.fetch(&server.url(&markup_path(&markup))).await?;
    browser
        .wait_for_script_truthy(&mut page, "window.result", Duration::from_secs(20))
        .await?;
    let result = page
        .evaluate_runtime_expression_async("window.result")
        .await?;
    assert_eq!(result["value"], "loading new");

    server.shutdown().await;
    Ok(())
}
