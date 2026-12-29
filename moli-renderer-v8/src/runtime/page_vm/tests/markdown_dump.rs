use super::*;
use crate::runtime::page_surface::{RendererContentStripOptions, RendererMarkdownOptions};

mod shadow_dom;

fn options(strip_css: bool) -> RendererMarkdownOptions {
    RendererMarkdownOptions {
        strip: RendererContentStripOptions {
            css: strip_css,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_computed_outer_display_preserves_text_boundaries() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        for (display, expected) in [
            ("flow-root", "Before\n\nItem\n\nAfter"),
            ("list-item", "Before\n\nItem\n\nAfter"),
            ("inline list-item", "Before Item After"),
            ("inline flow list-item", "Before Item After"),
            ("inline-block", "BeforeItemAfter"),
            ("-webkit-inline-box", "Before\n\nItem\n\nAfter"),
            ("inline flow", "BeforeItemAfter"),
            ("contents", "BeforeItemAfter"),
        ] {
            page.vm_mut().eval(&format!(
                "document.body.innerHTML = 'Before<span style=\"display:{display}\">Item</span>After'"
            )).unwrap();
            assert_eq!(page.render_markdown(options(false)), expected, "{display}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_samples_animation_values_and_refreshes_after_stylesheet_changes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.test/").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = `<div style="display:flex"><span>A</span><span>B</span></div>
                <p style="visibility:visible">C</p>`;
            document.head.innerHTML = `<style>
                @keyframes stack { from, to { flex-direction:column-reverse } }
                @keyframes hide { from, to { visibility:hidden } }
                div { animation: stack 10s both paused }
                p { animation: hide 10s both paused }
            </style>`;
        "#,
            )
            .unwrap();
        assert_eq!(page.render_markdown(options(false)), "A\n\nB");
        page.vm_mut().eval("document.head.innerHTML = ''").unwrap();
        assert_eq!(page.render_markdown(options(false)), "A B\n\nC");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_content_visibility_excludes_locked_contents() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval("document.head.innerHTML = '<style>.locked{content-visibility:hidden}</style>'").unwrap();
        for (source, expected) in [
            ("<div class=locked>Hidden text<p>Hidden child</p></div><p>Visible article</p>", "Visible article"),
            ("<div class=locked><p style='content-visibility:visible'>Still locked</p></div><p>Visible article</p>", "Visible article"),
            ("<span class=locked>Inline content</span>", "Inline content"),
            ("<div class=locked style='display:contents'>Contents content</div>", "Contents content"),
            ("<div style='content-visibility:auto'>Auto content</div>", "Auto content"),
            ("<div class=locked style='display:inline-block'><span>Hidden atomic content</span></div><p>Visible article</p>", "Visible article"),
            ("<pre class=locked><code>Hidden source</code></pre><p>Visible article</p>", "Visible article"),
            ("<table><tr><th>A</th><th>B</th><th>C</th></tr><tr><td>Left</td><td class=locked>Hidden cell</td><td>Right</td></tr></table>", "| A | B | C |\n| --- | --- | --- |\n| Left |  | Right |"),
        ] {
            page.vm_mut().eval(&format!("document.body.innerHTML = {}", serde_json::to_string(source).unwrap())).unwrap();
            for strip_css in [false, true] {
                assert_eq!(page.render_markdown(options(strip_css)), expected, "{source}; strip_css={strip_css}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_content_visibility_keeps_native_searchable_content() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.head.innerHTML = '<style>.locked{content-visibility:hidden}</style>';
            document.body.innerHTML = `
                <section role=tabpanel class=locked>Tab content</section>
                <div hidden=UNTIL-FOUND>Searchable content</div>
                <div class=locked><div hidden=until-found>Locked search result</div></div>
                <div hidden=until-found style="visibility:hidden">Invisible search result</div>
                <details><summary>Summary</summary>Native disclosure</details>
                <button aria-expanded=false aria-controls=more>More</button>
                <section id=more class=locked>Controlled disclosure</section>
                <div class=locked>Hidden ancestor text<div><section role=tabpanel>Nested panel</section></div><p>Hidden sibling</p></div>
                <pre><code>Source before<span class=locked style='display:block'>Collapsed source</span>Source after</code></pre>`;
        "#).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            for kept in ["Searchable content", "Native disclosure", "Source before", "Source after"] {
                assert!(output.contains(kept), "missing {kept}; strip_css={strip_css}: {output}");
            }
            for omitted in ["Tab content", "Controlled disclosure", "Nested panel", "Hidden ancestor text", "Hidden sibling", "Collapsed source", "Locked search result", "Invisible search result"] {
                assert!(!output.contains(omitted), "leaked {omitted}; strip_css={strip_css}: {output}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_aria_controls_cannot_override_css_visibility() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = `
                <button role="tab" aria-expanded="false" aria-controls="panel">Open</button>
                <section id="panel" role="tabpanel">Panel content</section>
                <p>Visible article</p>`;
            const panel = document.getElementById('panel');
        "#,
            )
            .unwrap();
        for css in [
            "visibility:hidden",
            "content-visibility:hidden",
            "display:none",
        ] {
            page.vm_mut()
                .eval(&format!("panel.style.cssText = '{css}'"))
                .unwrap();
            for strip_css in [false, true] {
                assert_eq!(
                    page.render_markdown(options(strip_css)),
                    "Open\n\nVisible article",
                    "{css}"
                );
            }
            page.vm_mut()
                .eval("panel.removeAttribute('style')")
                .unwrap();
            assert_eq!(
                page.render_markdown(options(false)),
                "Open\n\nPanel content\n\nVisible article"
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_preserves_large_json_in_visible_source() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        let payload = format!(r#"{{"value":"{}"}}"#, "a".repeat(600));
        for hidden in ["hidden", "style='display:none'"] {
            let source = format!("<pre><code>before\n{payload}<span {hidden}>{payload}</span>\nafter</code></pre><div hidden>{payload}</div>");
            page.vm_mut().eval(&format!("document.body.innerHTML = {}", serde_json::to_string(&source).unwrap())).unwrap();
            for strip_css in [false, true] {
                let output = page.render_markdown(options(strip_css));
                assert!(output.contains(&format!("before\n{payload}\nafter")), "source was changed; {hidden}; strip_css={strip_css}: {output}");
                assert_eq!(output.matches(&payload).count(), 1, "hidden source and page state must remain omitted: {output}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_uses_live_visibility_and_preserves_native_details() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r##"
            document.head.innerHTML = '<style>.off{display:none}.invisible{visibility:hidden}.restored{visibility:visible}#external-override{color:black}</style>';
            document.body.innerHTML = `
                <h1>Article</h1><p>Visible body</p>
                <div class="off" id="waiting">Translation pending</div>
                <div hidden>Share metadata</div>
                <div style="position:fixed;left:-9000px;top:-9000px">Parser trap</div>
                <span style="position:absolute;left:-1px;top:-1px">Accessible helper</span>
                <div style="opacity:0">Transparent parent <span style="opacity:1">Transparent child</span></div>
                <div ng-cloak>Published Angular article</div>
                <div v-cloak>Published Vue article</div>
                <p>Visible value <font id="legacy-hidden" color="white">hidden suffix</font> 8</p>
                <p>CSS override <font id="css-override" color="white" style="color:black">VISIBLE</font></p>
                <p>Stylesheet override <font id="external-override" color="white">ALSO VISIBLE</font></p>
                <p style="background:black;color:white">White on black stays visible</p>
                <p style="opacity:0.5">Faded text</p>
                <div><span style="display:inline-block">Active</span><span style="display:inline-block">Reviewed</span></div>
                <p>Mass 2.4 × 10<span style="vertical-align:super">−17</span> J; m<span style="vertical-align:sub">n</span></p>
                <p>Account <span style="position:relative;top:-2px">settings</span></p>
                <img style="width:1px;height:1px" src="/tracking.gif">
                <img style="width:1px;height:1px" src="/status.gif" alt="Upload complete">
                <img style="opacity:0" data-src="/article.jpg" src="" alt="Article photo">
                <div class="invisible">Hidden ancestor <span>Inherited hidden</span><span class="restored">Restored child</span></div>
                <button role="tab" aria-controls="panel">Specifications</button>
                <section role="tabpanel" id="panel" class="off"><p>Panel content</p></section>
                <section role="tabpanel" id="aria-panel" class="off" aria-hidden="true"><p>ARIA panel content</p></section>
                <button aria-expanded="false" aria-controls="more">More</button>
                <section id="more" class="off">Disclosure content</section>
                <details><summary>Details</summary>Closed details content</details>
                <button aria-expanded="false" aria-controls="dialog">Preferences</button>
                <div role="dialog" id="dialog" class="off">Cookie template</div>`;
        "##).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            for kept in ["Visible body", "Restored child", "Closed details content", "Parser trap", "Accessible helper", "Faded text", "Transparent parent", "Transparent child", "hidden suffix", "Published Angular article", "Published Vue article", "CSS override VISIBLE", "Stylesheet override ALSO VISIBLE", "White on black stays visible", "![Article photo](https://example.test/article.jpg)"] {
                assert!(output.contains(kept), "missing {kept}: {output}");
            }
            assert!(output.contains("10<sup>−17</sup>"), "{output}");
            assert!(output.contains("m<sub>n</sub>"), "{output}");
            assert!(output.contains("ActiveReviewed"), "{output}");
            assert!(output.contains("tracking.gif"), "{output}");
            assert!(output.contains("Upload complete"), "{output}");
            for omitted in ["Translation pending", "Share metadata", "Hidden ancestor", "Inherited hidden", "Cookie template", "Panel content", "ARIA panel content", "Disclosure content"] {
                assert!(!output.contains(omitted), "leaked {omitted}: {output}");
            }
            assert!(output.contains("Account settings"), "{output}");
            assert!(!output.contains("<sup>settings</sup>"), "{output}");
        }
        page.vm_mut().eval("document.getElementById('waiting').className = ''").unwrap();
        assert!(page.render_markdown(options(false)).contains("Translation pending"));
        assert_eq!(page.vm_mut().eval("document.querySelector('style').textContent.includes('.off')").unwrap(), "true");
        page.vm_mut().eval(r#"
            document.documentElement.style.opacity = '0';
            document.body.innerHTML = '<article>Whole-page loading veil</article>';
        "#).unwrap();
        assert!(page.render_markdown(options(false)).contains("Whole-page loading veil"));
        page.vm_mut().eval(r#"
            document.documentElement.style.opacity = '';
            document.body.style.visibility = 'hidden';
            document.body.innerHTML = '<article style="visibility:visible">Font loading veil<div style="visibility:hidden">Independent hidden text</div></article>';
        "#).unwrap();
        let root_visibility = page.render_markdown(options(false));
        assert!(root_visibility.contains("Font loading veil"), "{root_visibility}");
        assert!(!root_visibility.contains("Independent hidden text"), "{root_visibility}");
        page.vm_mut().eval("document.body.style.visibility = ''").unwrap();
        page.vm_mut().eval(r#"
            document.head.innerHTML = '<style>.action{display:block}</style>';
            document.body.innerHTML = '<a class="action" href="/accept">Accept</a><a class="action" href="/reject">Reject</a>';
        "#).unwrap();
        let actions = page.render_markdown(options(false));
        assert!(actions.contains("[Accept](https://example.test/accept)\n\n[Reject](https://example.test/reject)"), "{actions}");
        page.vm_mut().eval(r##"
            document.head.innerHTML = `<script>
                function revealElement(what) {
                    const target = typeof what === 'object' ? what : document.getElementById(what);
                    target.style.display = 'block';
                }
                function inspectElement(what) { console.log(what.textContent); }
                function revealUnrelated(what) { sidebar.style.display = 'block'; console.log(what); }
            </script>`;
            document.body.innerHTML = `
                <article><p>A detailed review starts... <a data-src="#complete" href="javascript:;">Read more</a></p>
                <div id="complete" style="display:none">A detailed review starts here and retains the final conclusion.</div></article>
                <article><p>A different excerpt... <a href="#unrelated">Read more</a></p>
                <div id="unrelated" style="display:none">Unrelated hidden template</div></article>
                <article><p>Complete short review.</p><div style="display:none">Complete short review.</div></article>
                <article><p>Complete short review.</p></article>
                <article><p>Privacy policy... <a data-target="#privacy">Read more</a></p>
                <div role="dialog" id="privacy" style="display:none">Privacy policy with cookie settings</div></article>`;
        "##).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert_eq!(output.matches("A detailed review starts").count(), 1, "{output}");
            assert!(!output.contains("retains the final conclusion."), "{output}");
            assert!(output.contains("A detailed review starts..."), "{output}");
            assert!(output.contains("A different excerpt..."), "{output}");
            assert!(!output.contains("Unrelated hidden template"), "{output}");
            assert_eq!(output.matches("Complete short review.").count(), 2, "{output}");
            assert!(output.contains("Privacy policy..."), "{output}");
            assert!(!output.contains("cookie settings"), "{output}");
        }
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <button aria-expanded="false" aria-controls="history">+</button>
                <div style="display:none">Hidden unrelated sibling<div><section id="history">Expandable history<div style="display:none">Nested hidden template</div><div role="dialog" style="display:none">Nested dialog template</div></section></div></div>
                <button aria-expanded="false" aria-controls="visibility-panel">Visibility panel</button>
                <section id="visibility-panel" style="visibility:hidden">Visibility disclosure</section>
                <section id="unreferenced" style="display:none">Hidden template</section>`;
        "##).unwrap();
        let expanded = page.render_markdown(options(false));
        assert!(!expanded.contains("Expandable history"), "{expanded}");
        assert!(!expanded.contains("Visibility disclosure"), "{expanded}");
        assert!(!expanded.contains("Hidden unrelated sibling"), "{expanded}");
        assert!(!expanded.contains("Nested hidden template"), "{expanded}");
        assert!(!expanded.contains("Nested dialog template"), "{expanded}");
        assert!(!expanded.contains("Hidden template"), "{expanded}");
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <button aria-expanded="false" aria-controls="nested-panel">Nested panel</button>
                <section id="nested-panel" style="visibility:hidden">Hidden lead <p style="visibility:visible"><span>Visible child</span></p><div style="visibility:hidden"><span>Nested hidden duplicate</span></div></section>`;
        "##).unwrap();
        let nested_visibility = page.render_markdown(options(false));
        assert!(!nested_visibility.contains("Hidden lead"), "{nested_visibility}");
        assert!(nested_visibility.contains("Visible child"), "{nested_visibility}");
        assert!(!nested_visibility.contains("Nested hidden duplicate"), "{nested_visibility}");
        page.vm_mut().eval(r#"
            document.head.innerHTML = '<style>.nested-hidden{visibility:hidden}.forced-baseline{vertical-align:baseline!important}</style>';
            document.body.innerHTML = `
                <button aria-expanded="false" aria-controls="styled-panel">Styled panel</button>
                <section id="styled-panel" style="visibility:hidden">Styled disclosure<div class="nested-hidden">Stylesheet hidden duplicate</div></section>
                <p>Account <span class="forced-baseline" style="vertical-align:super">settings</span></p>`;
        "#).unwrap();
        let cascaded_visibility = page.render_markdown(options(false));
        assert!(!cascaded_visibility.contains("Styled disclosure"), "{cascaded_visibility}");
        assert!(!cascaded_visibility.contains("Stylesheet hidden duplicate"), "{cascaded_visibility}");
        assert!(cascaded_visibility.contains("Account settings"), "{cascaded_visibility}");
        assert!(!cascaded_visibility.contains("<sup>settings</sup>"), "{cascaded_visibility}");
        page.vm_mut().eval(r#"
            document.body.style.visibility = 'hidden';
            document.body.innerHTML = '<main>Root veil text<div class="nested-hidden">Root stylesheet hidden duplicate</div><p style="visibility:visible">Explicitly visible</p></main>';
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "Explicitly visible");
        page.vm_mut().eval(r#"
            document.head.innerHTML = '<style>.reverted{visibility:hidden}.reverted{visibility:revert}@layer base{.layered{visibility:hidden}.layered{visibility:revert-layer}}</style>';
            document.body.innerHTML = `
                <main>
                    <p id="variable-hidden" style="--v:hidden;visibility:var(--v)">Independent variable hidden content</p>
                    <p id="fallback-hidden" style="visibility:var(--missing, hidden)">Hidden fallback content</p>
                    <p style="visibility:var(--missing)">Invalid variable inherits the veil</p>
                    <p style="visibility:var(--missing, inherit)">Variable fallback inherits the veil</p>
                    <p class="reverted">Origin revert inherits the veil</p>
                    <p class="layered">Layer revert inherits the veil</p>
                </main>`;
        "#).unwrap();
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('variable-hidden')).visibility").unwrap(), "hidden");
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('fallback-hidden')).visibility").unwrap(), "hidden");
        assert_eq!(page.render_markdown(options(false)), "");
        page.vm_mut().eval("document.body.style.visibility = ''").unwrap();
        let inherited_visibility = page.render_markdown(options(false));
        for text in ["Invalid variable inherits the veil", "Variable fallback inherits the veil", "Origin revert inherits the veil", "Layer revert inherits the veil"] {
            assert!(inherited_visibility.contains(text), "missing {text}: {inherited_visibility}");
        }
        for text in ["Independent variable hidden content", "Hidden fallback content"] {
            assert!(!inherited_visibility.contains(text), "leaked {text}: {inherited_visibility}");
        }
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <button onclick="console.log('tracking')">Save</button>
                <section id="tracking" style="display:none">Hidden telemetry state</section>
                <button onclick="console.log(&quot;document.getElementById('diagnostic')&quot;)">Log</button>
                <section id="diagnostic" style="display:none">Hidden diagnostic state</section>
                <button onclick="console.log(document.getElementById('readonly').textContent)">Read</button>
                <section id="readonly" style="display:none">Hidden read-only state</section>
                <button onclick="/* document.getElementById('commented') */ console.log('clicked')">Comment</button>
                <section id="commented" style="display:none">Hidden commented state</section>
                <button onclick="document.querySelector('#history').style.display='block'">History</button>
                <section id="history" style="display:none">Query-selected history</section>
                <button onclick="document.getElementById('records').style.display='block';return false">Records</button>
                <section id="records" style="display:none">Function-revealed records</section>
                <span class="hovl"><a href="#" onclick="document.getElementById('results').style.display='inline';return false">+</a> <a href="#" onclick="document.getElementById('results').style.display='none';return false">-</a></span><span id="results" style="display:none">Paired expandable results</span>
                <span><button onclick="console.log('analytics')">+</button><button onclick="console.log('analytics')">-</button></span><section id="analytics" style="display:none">Hidden analytics metadata</section>
                <button onclick="if(false) document.getElementById('unreachable').style.display='block'">Never</button>
                <section id="unreachable" style="display:none">Unreachable hidden state</section>
                <button onclick="showNext(document.getElementById('anchor'))">Next</button>
                <section id="anchor" style="display:none">Hidden anchor metadata</section>
                <section style="display:none">Actual next disclosure</section>
                <button onclick="inspectElement(document.getElementById('inspected'))">Inspect</button>
                <section id="inspected" style="display:none">Function-read hidden state</section>
                <button onclick="revealUnrelated(document.getElementById('unrelated-target'))">Other</button>
                <section id="unrelated-target" style="display:none">Unrelated mutation hidden state</section>`;
        "##).unwrap();
        let related = page.render_markdown(options(false));
        assert!(!related.contains("Hidden telemetry state"), "{related}");
        assert!(!related.contains("Hidden diagnostic state"), "{related}");
        assert!(!related.contains("Hidden read-only state"), "{related}");
        assert!(!related.contains("Hidden commented state"), "{related}");
        assert!(!related.contains("Query-selected history"), "{related}");
        assert!(!related.contains("Function-revealed records"), "{related}");
        assert!(!related.contains("Paired expandable results"), "{related}");
        assert!(!related.contains("Hidden analytics metadata"), "{related}");
        assert!(!related.contains("Unreachable hidden state"), "{related}");
        assert!(!related.contains("Hidden anchor metadata"), "{related}");
        assert!(!related.contains("Actual next disclosure"), "{related}");
        assert!(!related.contains("Function-read hidden state"), "{related}");
        assert!(!related.contains("Unrelated mutation hidden state"), "{related}");
        page.vm_mut().eval("document.querySelector('.hovl a').click()").unwrap();
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('results')).display").unwrap(), "inline");
        let shown_pair = page.render_markdown(options(false));
        assert!(shown_pair.contains("Paired expandable results"), "{shown_pair}");
        page.vm_mut().eval("document.querySelectorAll('.hovl a')[1].click()").unwrap();
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('results')).display").unwrap(), "none");
        assert!(!page.render_markdown(options(false)).contains("Paired expandable results"));
        page.vm_mut().eval("document.querySelector('button[onclick*=records]').click()").unwrap();
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('records')).display").unwrap(), "block");
        assert!(page.render_markdown(options(false)).contains("Function-revealed records"));
        page.vm_mut().eval(r#"
            document.body.innerHTML = `
                <p style="color:white;background-image:linear-gradient(black,black)">Visible gradient text</p>
                <div style="color:white;background-image:linear-gradient(black,black)"><p>Visible inherited gradient text</p></div>
                <div style="color:white;background:white"><img src="/photo.png" alt="Photo"></div>`;
        "#).unwrap();
        let painted = page.render_markdown(options(false));
        assert!(painted.contains("Visible gradient text"), "{painted}");
        assert!(painted.contains("Visible inherited gradient text"), "{painted}");
        assert!(painted.contains("![Photo](https://example.test/photo.png)"), "{painted}");
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <p style="color:white;background-color:rgba(0,0,0,0.5)">Visible on grey</p>
                <p style="color:white;background:white;text-shadow:0 0 2px black">Visible shadow</p>
                <div style="color:white;background-image:linear-gradient(black,black)"><p style="background:white">Hidden on opaque child</p></div>
                <article><p>A detailed review... <a href="#complete">Read more</a></p><div hidden><div id="complete" style="display:none">A detailed review includes the full conclusion.</div></div></article>`;
        "##).unwrap();
        let composite = page.render_markdown(options(false));
        assert!(composite.contains("Visible on grey"), "{composite}");
        assert!(composite.contains("Visible shadow"), "{composite}");
        assert!(composite.contains("Hidden on opaque child"), "{composite}");
        assert!(!composite.contains("full conclusion"), "{composite}");
        assert!(composite.contains("A detailed review..."), "{composite}");
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<input id="field" value="Initial"><input id="check" type="checkbox"><textarea id="notes">Original notes</textarea>';
            document.getElementById('field').value = 'Edited';
            document.getElementById('check').checked = true;
            document.getElementById('notes').value = 'Edited notes';
        "#).unwrap();
        let controls = page.render_markdown(options(false));
        assert!(controls.contains("Edited"), "{controls}");
        assert!(controls.contains("☑"), "{controls}");
        assert!(controls.contains("Edited notes"), "{controls}");
        assert!(!controls.contains("Initial"), "{controls}");
        assert!(!controls.contains("Original notes"), "{controls}");
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<div title="Group"><textarea id="notes">Old default</textarea></div>';
            document.getElementById('notes').value = '';
        "#).unwrap();
        let cleared = page.render_markdown(options(false));
        assert!(!cleared.contains("Old default"), "{cleared}");
        page.vm_mut().eval(r#"
            document.body.innerHTML = `
                <img srcset="small.png 1x, large.png 2x" alt="Responsive">
                <img srcset="https://cdn.example/c_fill,w_640/photo.jpg 1x" alt="Comma URL">
                <img data-srcset="lazy-small.png 1x, lazy-large.png 2x" alt="Lazy responsive">
                <img srcset="safe.jpg 1x, invalid.jpg +2x" alt="Invalid density">
                <img srcset="invalid.jpg test(a, phantom.jpg 4x, b), safe-parentheses.jpg 1x" alt="Parentheses">`;
        "#).unwrap();
        let responsive = page.render_markdown(options(false));
        assert!(responsive.contains("![Responsive](https://example.test/large.png)"), "{responsive}");
        assert!(responsive.contains("![Comma URL](https://cdn.example/c_fill,w_640/photo.jpg)"), "{responsive}");
        assert!(responsive.contains("![Lazy responsive](https://example.test/lazy-large.png)"), "{responsive}");
        assert!(responsive.contains("![Invalid density](https://example.test/safe.jpg)"), "{responsive}");
        assert!(responsive.contains("![Parentheses](https://example.test/safe-parentheses.jpg)"), "{responsive}");
        assert!(!responsive.contains("phantom.jpg"), "{responsive}");
        page.vm_mut().eval("document.documentElement.style.display = 'none'").unwrap();
        assert!(page.render_markdown(options(false)).is_empty());
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_preserves_text_without_guessing_paint_or_framework_state() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <article style="opacity:0">Scroll-entry article</article>
                <div style="position:relative;background:white">
                    <img style="position:absolute" src="data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22/%3E">
                    <p style="position:relative;color:white">Article over photograph</p>
                </div>
                <article v-cloak>Published framework article</article>
                <p>A detailed review... <a href="#full">Read more</a></p>
                <div id="full" style="display:none">A detailed review of the full conclusion</div>
                <div style="display:none">Hidden template</div>`;
        "##).unwrap();
        for strip_css in [false, true] {
            let result = page.render_markdown(options(strip_css));
            for kept in ["Scroll-entry article", "Article over photograph", "Published framework article", "A detailed review..."] {
                assert!(result.contains(kept), "missing {kept}: {result}");
            }
            for omitted in ["full conclusion", "Hidden template"] {
                assert!(!result.contains(omitted), "unexpected {omitted}: {result}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_omits_hidden_panels_and_navigation_but_keeps_native_details() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <button aria-expanded="false" aria-controls="drawer">Menu</button>
                <div id="drawer" style="display:none">Hidden drawer link</div>
                <nav><button aria-expanded="false" aria-controls="navigation">Products</button>
                    <section id="navigation" style="display:none">Hidden navigation entry</section></nav>
                <button role="tab" aria-controls="panel">Specifications</button>
                <section role="tabpanel" id="panel" style="display:none">Technical specifications</section>
                <details><summary>Details</summary>Native disclosure content</details>`;
        "##).unwrap();
        let result = page.render_markdown(options(false));
        assert!(result.contains("Native disclosure content"), "{result}");
        for omitted in ["Hidden drawer link", "Hidden navigation entry", "Technical specifications"] {
            assert!(!result.contains(omitted), "unexpected {omitted}: {result}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_omits_display_none_in_code_and_tables() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <pre>Overview<span style="display:none">Collapsed source line</span></pre>
                <table><tr><td><pre>Dataset<span style="display:none"><b>Detailed records</b></span></pre></td></tr></table>
                <pre style="display:none">Hidden outer source</pre>
                <pre style="visibility:hidden">Invisible outer source</pre>
                <pre>Code<button>Copy</button></pre>`;
        "##).unwrap();
        let result = page.render_markdown(options(false));
        for kept in ["Overview", "Dataset", "Code"] {
            assert!(result.contains(kept), "missing {kept}: {result}");
        }
        for omitted in ["Collapsed source line", "Detailed records", "Hidden outer source", "Invisible outer source", "Copy"] {
            assert!(!result.contains(omitted), "unexpected {omitted}: {result}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_code_respects_ancestor_and_inline_visibility() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = `
                <pre hidden><span>Draft</span><span hidden="until-found">Note</span></pre>
                <pre style="content-visibility:hidden"><code>Draft<span>Private</span><span hidden="until-found">Answer</span></code></pre>
                <div hidden><pre><span>Draft<span hidden="until-found">More</span></span></pre></div>
                <pre>Visible<span hidden> folded line</span><span style="visibility:hidden">Secret<span style="visibility:visible"> again</span></span></pre>`;
        "#).unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)),
                "```text\nVisible again\n```");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_live_textarea_and_hidden_content_survive_dump_options() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r#"
            document.head.innerHTML = '<style>.hidden{display:none}</style>';
            document.body.innerHTML = '<textarea value="Nonstandard attribute">Old default</textarea><p class="hidden">Private hidden copy</p><p>Published text</p>';
        "#).unwrap();
        let initial = page.render_markdown(options(false));
        assert!(initial.contains("Old default"), "{initial}");
        assert!(!initial.contains("Nonstandard attribute"), "{initial}");
        page.vm_mut().eval("document.querySelector('textarea').value = 'Live text'").unwrap();

                for strip_css in [false, true] {
                    let config = options(strip_css);

                    let output = page.render_markdown(config);
                    assert!(output.contains("Live text"), "{output}");
                    assert!(output.contains("Published text"), "{output}");
                    for excluded in ["Old default", "Nonstandard attribute", "Private hidden copy"] {
                        assert!(!output.contains(excluded), "{excluded}: {output}");
                    }
                }

        page.vm_mut().eval("document.querySelector('textarea').value = ''").unwrap();
        let output = page.render_markdown(options(false));
        assert!(!output.contains("Old default") && !output.contains("Live text"), "{output}");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_document_export_distinguishes_source_from_hidden_interface() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/article/").unwrap());
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <p>Article introduction</p>
                <button aria-expanded="false" aria-controls="details">Expand</button>
                <section id="details" hidden>Article disclosure</section>
                <p>Article conclusion</p>
                <p><code>inline<span style="display:none">Hidden inline menu</span></code></p>
                <pre>source<span style="display:none">Hidden source line</span><script>Private script payload</script><button>Private copy control</button></pre>
                <img style="width:1px;height:1px" src="small-diagram.png">
                <video data-original="movie.mp4"></video>
                <audio controls data-original="sound.ogg"></audio><audio data-original="background.ogg"></audio>
                <iframe data-original="embed.html"></iframe>
                <p><span style="display:table-row">Row one</span><span style="display:table-row">Row two</span></p>`;
        "##).unwrap();
        let output = page.render_markdown(options(false));
        for kept in ["Article introduction", "Article conclusion", "https://example.test/article/small-diagram.png", "https://example.test/article/movie.mp4", "https://example.test/article/sound.ogg", "https://example.test/article/embed.html", "Row one\n\nRow two"] {
            assert!(output.contains(kept), "missing {kept}: {output}");
        }
        for omitted in ["Article disclosure", "Hidden source line", "Hidden inline menu", "Private script payload", "Private copy control", "background.ogg"] {
            assert!(!output.contains(omitted), "leaked {omitted}: {output}");
        }
        page.vm_mut().eval(r##"
            document.body.innerHTML = '<button role=" TAB " aria-controls="duplicate">Tab</button><section id="duplicate" style="content-visibility:hidden">First target</section><section id="duplicate" style="content-visibility:hidden">Second target</section>';
        "##).unwrap();
        let output = page.render_markdown(options(false));
        assert!(!output.contains("First target"), "{output}");
        assert!(!output.contains("Second target"), "{output}");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_nested_disclosures_and_resource_urls() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/content").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = `
                <div style="display:none">Private sibling<section role="tabpanel">Nested specifications</section></div>
                <div style="display:none">Private ancestor<div hidden="until-found">Searchable article</div></div>
                <nav style="display:none"><section role="tabpanel">Private navigation panel</section><div hidden="until-found">Private navigation search</div></nav>
                <img data-lazy-src="../photo.png" alt="Lazy photograph">
                <video data-original="../movie.mp4"></video>`;
        "#).unwrap();
        for strip_css in [false, true] {
            let result = page.render_markdown(options(strip_css));
            for kept in ["https://example.test/photo.png", "https://example.test/movie.mp4"] {
                assert!(result.contains(kept), "missing {kept}: {result}");
            }
            for omitted in ["Nested specifications", "Searchable article", "Private sibling", "Private ancestor", "Private navigation panel", "Private navigation search"] {
                assert!(!result.contains(omitted), "unexpected {omitted}: {result}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_live_structure_and_visibility_have_exact_outputs() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/path/page").unwrap());
        for (source, expected) in [
            ("<ul><li>a</li><li>b</li></ul>", "- a\n- b"),
            ("<ul><li>a<ul><li>b</li><li>c</li></ul></li><li>d</li></ul>", "- a\n  - b\n  - c\n- d"),
            ("<select><optgroup label='Group'><option>x</option><option>y</option></optgroup></select>", "Group\nx\ny"),
            ("<p>Search <input value='q'> <button>Go</button></p>", "Search q Go"),
            ("<table><tr><th>Person</th></tr><tr><td>Alice <button>Edit</button></td></tr></table>", "| Person |\n| --- |\n| Alice Edit |"),
            ("<table><tr><th>Name</th><th>Status</th><th>Owner</th></tr><tr><td>A</td><td style='visibility:hidden'>private</td><td>alice</td></tr></table>", "| Name | Status | Owner |\n| --- | --- | --- |\n| A |  | alice |"),
            ("<a href='../docs'>Docs</a><img src='../a.png' alt='A'>", "[Docs](https://example.test/docs)![A](https://example.test/a.png)"),
            ("<dialog><section role=tabpanel>Cookie preferences</section></dialog><div popover><section role=tabpanel>Hidden menu</section></div><p>Article</p>", "Article"),
            ("<ul><li><a href='/a' style='display:block'>A</a></li><li><a href='/b' style='display:block'>B</a></li></ul>", "- [A](https://example.test/a)\n- [B](https://example.test/b)"),
            ("<table style='visibility:hidden'><tr><th>Plan</th><th>Price</th></tr><tr><td colspan=2>Loading</td></tr></table><p>After</p>", "After"),
            ("<table><tr><th>A</th><th>B</th></tr><tr style='visibility:collapse'><td>Secret</td><td>Hidden</td></tr><tr><td>X</td><td>Y</td></tr></table>", "| A | B |\n| --- | --- |\n| X | Y |"),
            ("<label>Volume <input type=range></label> <input type=color>", "Volume"),
            ("<input type=range value=30><input type=color value='#ff0000'>", "30 #ff0000"),
            ("<table><colgroup><col><col></colgroup><tr><th colspan=2>H</th></tr><tr><td>a</td><td>b</td></tr></table>", "<table>\n<colgroup>\n<col>\n<col></colgroup>\n<tbody>\n<tr>\n<th colspan=\"2\">H</th>\n</tr>\n<tr>\n<td>a</td>\n<td>b</td>\n</tr>\n</tbody>\n</table>"),
            ("<form role=search style='display:flex'><input name=q value=rust> <button>Search</button></form>", "rust Search"),
            ("<p>Click <button style='display:inline-flex'><svg></svg><span>Save</span></button> to continue.</p>", "Click Save to continue."),
            ("<a href='/p/1'>Read more<span style='position:absolute'> about Rust 2.0</span></a>", "[Read more about Rust 2.0](https://example.test/p/1)"),
            ("<ul><li style='display:flex'><a href='/a'>Title</a><span>3 comments</span></li><li>Other</li></ul>", "- [Title](https://example.test/a) 3 comments\n- Other"),
            ("<table><tr><th>Person</th></tr><tr><td><div style='display:flex'><span>Alice</span><button>Edit</button></div></td></tr></table>", "| Person |\n| --- |\n| Alice Edit |"),
            ("<a href='/p/1'>Read <span style='float:left'>more</span></a>", "[Read more](https://example.test/p/1)"),
            ("<div style='display:flex'><span style='float:left'>A</span><span>B</span></div>", "A B"),
            ("<h1><span style='display:inline-block'>H</span><span style='display:inline-block'>i</span></h1>", "# Hi"),
            ("<span style='display:inline-flex'>1</span><span style='display:inline-block'>2</span>", "12"),
            ("<label>Volume <input type=range value=''></label> <input type=color value=''>", "Volume"),
            ("<input type=range value='abc'> <input type=color value='invalid'>", "50 #000000"),
            ("<label>Volume <input type=range value=150></label> <input type=color value='#FF0000'>", "Volume 100 #ff0000"),
            ("<video style='display:none'><source src='/hidden.webm'></video><p>Body <source src='/stray.webm'>text</p><picture><source srcset='/p.webp'><img src='/p.png' alt='Pic'></picture>", "Body text\n\n![Pic](https://example.test/p.png)"),
            ("<video controls><source src='/a.webm'><source src='/a.mp4'>Sorry, no video.</video><audio controls><source src='/b.ogg'></audio>", "[Video](https://example.test/a.webm) [Video](https://example.test/a.mp4)\n\n[Audio](https://example.test/b.ogg)"),
            ("<div style='display:flex;flex-direction:column'><span>A</span><span>B</span></div>", "A\n\nB"),
            ("<p><span style='display:block'>A</span><span style='display:block'>B</span></p>", "A\n\nB"),
            ("<span style='display:inline-block'>Active</span> <span style='display:inline-block'>Reviewed</span>", "Active Reviewed"),
            ("<div style='display:grid'><span>A</span><span>B</span></div>", "A\n\nB"),
            ("<div style='display:inline-grid'><span>A</span><span>B</span></div>", "A B"),
        ] {
            page.vm_mut().eval(&format!("document.body.innerHTML={}", serde_json::to_string(source).unwrap())).unwrap();
            for strip_css in [false, true] {
                assert_eq!(page.render_markdown(options(strip_css)), expected, "{source}");
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_hidden_structure_keeps_restored_descendants_and_changed_controls() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r##"
            document.body.innerHTML = `
                <table style='visibility:hidden'>
                  <tr><th style='visibility:visible'>Visible</th></tr>
                  <tr><td colspan=2>Hidden</td></tr>
                </table><input id=r type=range><input id=c type=color>`;
            document.querySelector('#r').value='25';
            document.querySelector('#c').value='#00ff00';
        "##).unwrap();
        assert_eq!(page.render_markdown(options(false)),
            "<table>\n<tbody>\n<tr>\n<th>Visible</th>\n</tr>\n<tr>\n<td colspan=\"2\"></td>\n</tr>\n</tbody>\n</table>\n\n25 #00ff00");

    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_export_preserves_cssom_display_and_the_dom() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"document.body.innerHTML = `<div style='display:flex'><a href='/x'><span>A</span> B</a></div>`"#).unwrap();
        let snapshot = "JSON.stringify([document.body.innerHTML, getComputedStyle(document.querySelector('a')).display])";
        let before = page.vm_mut().eval(snapshot).unwrap();
        assert!(before.contains("block"), "{before}");
        assert_eq!(page.render_markdown(options(false)), "[A B](https://example.test/x)");
        assert_eq!(page.vm_mut().eval(snapshot).unwrap(), before);
    }).await;
}
