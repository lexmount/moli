use super::*;

#[tokio::test(flavor = "current_thread")]
async fn markdown_keeps_code_after_custom_element_upgrade() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/docs/page").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<h1>Files</h1><mdn-code-example id="example"><pre><code class="language-js">const file = "note.txt";\nconsole.log(file);</code></pre></mdn-code-example>';
        "#).unwrap();
        let before = page.render_markdown(options(false));
        assert!(before.contains("```js\nconst file = \"note.txt\";\nconsole.log(file);\n```"), "{before}");
        page.vm_mut().eval(r#"
            customElements.define('mdn-code-example', class extends HTMLElement {
                connectedCallback() {
                    this.attachShadow({mode: 'open'}).append(this.querySelector('pre'));
                }
            });
        "#).unwrap();
        assert_eq!(page.vm_mut().eval("document.querySelectorAll('pre').length").unwrap(), "0");
        let snapshot = "JSON.stringify([document.body.innerHTML, document.getElementById('example').shadowRoot.innerHTML])";
        let live = page.vm_mut().eval(snapshot).unwrap();
        for strip_css in [false, true] {

                    let dump = options(strip_css);

                    assert_eq!(page.render_markdown(dump), before, "strip_css={strip_css}");
                    assert_eq!(page.vm_mut().eval(snapshot).unwrap(), live, "export must preserve the live light and shadow trees");

        }
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<p>Plain document after shadow removal</p>';
        "#).unwrap();
        for strip_css in [false, true] {
            assert_eq!(
                page.render_markdown(options(strip_css)),
                "Plain document after shadow removal"
            );
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_uses_slot_order_and_fallback_without_duplicate_light_content() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<p>Before</p><x-article id=host>
                <p>Default content</p><p slot=lead>Named content</p>
                <pre slot=unused>Unassigned code</pre>
            </x-article><p>After</p>`;
            document.getElementById('host').attachShadow({mode: 'open'}).innerHTML = `
                <h2>Shadow heading</h2>
                <slot name=lead>Wrong named fallback</slot>
                <slot>Wrong default fallback</slot>
                <slot name=absent><p>Empty slot fallback</p></slot>
                <slot name=lead><p>Second slot fallback</p></slot>`;
        "#).unwrap();
        let snapshot = "JSON.stringify([document.body.innerHTML, document.getElementById('host').shadowRoot.innerHTML])";
        let live = page.vm_mut().eval(snapshot).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            let mut previous = 0;
            for text in ["Before", "Shadow heading", "Named content", "Default content", "Empty slot fallback", "Second slot fallback", "After"] {
                assert_eq!(output.matches(text).count(), 1, "{text}: {output}");
                let position = output.find(text).unwrap();
                assert!(position >= previous, "slot composition order: {output}");
                previous = position;
            }
            for text in ["Wrong named fallback", "Wrong default fallback", "Unassigned code"] {
                assert!(!output.contains(text), "unrendered light/fallback content leaked: {output}");
            }
            assert_eq!(page.vm_mut().eval(snapshot).unwrap(), live);
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_reads_nested_closed_shadow_roots_and_resolves_resource_urls() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/docs/page").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-outer id=outer>Unassigned outer text</x-outer>';
            {
                const outer = document.getElementById('outer').attachShadow({mode: 'closed'});
                outer.innerHTML = '<section><x-inner>Unassigned inner text</x-inner></section>';
                const inner = outer.querySelector('x-inner').attachShadow({mode: 'closed'});
                inner.innerHTML = '<pre><code class=language-js>console.log("nested");</code></pre><p><a href=../reference>Reference</a></p>';
            }
        "#).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert!(output.contains("```js\nconsole.log(\"nested\");\n```"), "{output}");
            assert_eq!(output.matches("console.log").count(), 1, "{output}");
            assert!(output.contains("[Reference](https://example.test/reference)"), "{output}");
            assert!(!output.contains("Unassigned"), "{output}");
            assert_eq!(page.vm_mut().eval("document.getElementById('outer').shadowRoot === null").unwrap(), "true");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_uses_shadow_styles_and_live_host_visibility() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-example id=host></x-example><p>Outside</p>';
            document.getElementById('host').attachShadow({mode: 'open'}).innerHTML = `
                <style>.hidden { display: none }</style>
                <pre><code>Visible source</code></pre>
                <p class=hidden>Hidden shadow text</p>`;
        "#).unwrap();
        assert_eq!(page.vm_mut().eval("getComputedStyle(document.getElementById('host').shadowRoot.querySelector('.hidden')).display").unwrap(), "none");
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert!(output.contains("Visible source"), "{output}");
            assert!(!output.contains("Hidden shadow text"), "{output}");
        }
        page.vm_mut().eval("document.getElementById('host').style.display = 'none'").unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)), "Outside");
        }
        page.vm_mut().eval(r#"
            document.getElementById('host').style.display = 'block';
            document.getElementById('host').shadowRoot.querySelector('.hidden').style.display = 'block';
        "#).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert!(output.contains("Visible source"), "{output}");
            assert!(output.contains("Hidden shadow text"), "{output}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_tracks_manual_slot_reassignment() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-manual id=host><pre id=source>Assigned source</pre><p>Unassigned text</p></x-manual>';
            {
                const host = document.getElementById('host');
                const root = host.attachShadow({mode: 'open', slotAssignment: 'manual'});
                root.innerHTML = '<slot id=first><p>First fallback</p></slot><slot id=second><p>Second fallback</p></slot>';
                root.getElementById('first').assign(document.getElementById('source'));
            }
        "#).unwrap();
        let first = page.render_markdown(options(false));
        assert_eq!(first.matches("Assigned source").count(), 1, "{first}");
        assert!(first.contains("Second fallback"), "{first}");
        assert!(!first.contains("First fallback") && !first.contains("Unassigned text"), "{first}");
        page.vm_mut().eval("document.getElementById('host').shadowRoot.getElementById('second').assign(document.getElementById('source'))").unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert_eq!(output.matches("Assigned source").count(), 1, "{output}");
            assert!(output.contains("First fallback"), "{output}");
            assert!(!output.contains("Second fallback") && !output.contains("Unassigned text"), "{output}");
        }
        assert_eq!(page.vm_mut().eval("document.getElementById('source').parentNode.id").unwrap(), "host");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_reads_shadow_slots_and_live_updates_without_mutating_the_dom() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<div id=host><span slot=title>Title</span><p>Body</p><span slot=unused>Unassigned</span></div>`;
            globalThis.markdownShadow = document.querySelector('#host').attachShadow({mode:'closed'});
            markdownShadow.innerHTML = `<h2><slot name=title>Default title</slot></h2><main><slot>Default body</slot></main><p><slot name=empty>Fallback</slot></p>`;
        "#).unwrap();
        let snapshot = "JSON.stringify([document.body.innerHTML, markdownShadow.innerHTML, Array.from(markdownShadow.querySelectorAll('slot'), slot => slot.assignedNodes().map(node => node.textContent))])";
        let before = page.vm_mut().eval(snapshot).unwrap();
        let dom_version = page.vm().document_runtime.dom_host().dom_version();

                for strip_css in [false, true] {
                    let config = options(strip_css);

                    assert_eq!(page.render_markdown(config), "## Title\n\nBody\n\nFallback");
                    assert_eq!(page.vm().document_runtime.dom_host().dom_version(), dom_version);
                    assert_eq!(page.vm_mut().eval(snapshot).unwrap(), before);
                }

        page.vm_mut().eval(r#"
            document.querySelector('[slot=title]').slot = 'unused';
            document.querySelector('p').textContent = 'Updated body';
            markdownShadow.querySelector('[name=empty]').textContent = 'Updated fallback';
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "## Default title\n\nUpdated body\n\nUpdated fallback");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_shadow_visibility_follows_slots_and_shadow_hosts() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<div id=host><span slot=restored style="visibility:visible">Restored</span><span><span>Inherited hidden</span></span></div><p>Outside</p>`;
            globalThis.markdownShadow = document.querySelector('#host').attachShadow({mode:'open'});
            markdownShadow.innerHTML = `<section style="display:none"><slot name=restored></slot><slot></slot></section>`;
        "#).unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)), "Outside");
        }
        page.vm_mut().eval("markdownShadow.querySelector('section').style = 'visibility:hidden'").unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)), "Restored\n\nOutside");
        }
        page.vm_mut().eval("document.querySelector('#host').style = 'display:none'").unwrap();
        assert_eq!(page.render_markdown(options(false)), "Outside");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_manual_slots_preserve_order_nested_roots_and_fallback() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<div id=host><p id=first>First</p><p id=second>Second</p><div id=nested>Unassigned nested text</div><p>Unassigned</p></div>`;
            globalThis.markdownShadow = document.querySelector('#host').attachShadow({mode:'closed', slotAssignment:'manual'});
            markdownShadow.innerHTML = '<slot><p>Fallback</p></slot>';
            document.querySelector('#nested').attachShadow({mode:'open'}).innerHTML = '<p>Nested</p>';
            markdownShadow.querySelector('slot').assign(document.querySelector('#second'), document.querySelector('#nested'), document.querySelector('#first'));
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "Second\n\nNested\n\nFirst");
        page.vm_mut().eval("markdownShadow.querySelector('slot').assign(document.querySelector('#first'), document.querySelector('#second'))").unwrap();
        assert_eq!(page.render_markdown(options(true)), "First\n\nSecond");
        page.vm_mut().eval("markdownShadow.querySelector('slot').assign()").unwrap();
        assert_eq!(page.render_markdown(options(false)), "Fallback");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_shadow_strip_options_preserve_live_controls_and_attributes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), Url::parse("https://example.test/article/").unwrap());
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<div id=host></div>';
            globalThis.markdownShadow = document.querySelector('#host').attachShadow({mode:'open'});
            markdownShadow.innerHTML = `<nav>Navigation</nav><p><a href=docs style="display:block" onclick="return false">Docs</a></p><textarea>Default</textarea><p style="display:none">Hidden</p>`;
            markdownShadow.querySelector('textarea').value = 'Edited';
        "#).unwrap();
        let snapshot = "JSON.stringify([markdownShadow.innerHTML, markdownShadow.querySelector('textarea').value])";
        let before = page.vm_mut().eval(snapshot).unwrap();
        for strip_css in [false, true] {
            let output = page.render_markdown(options(strip_css));
            assert!(output.contains("Navigation"), "{output}");
            assert!(output.contains("[Docs](https://example.test/article/docs)"), "{output}");
            assert!(output.contains("Edited"), "{output}");
            assert!(!output.contains("Default") && !output.contains("Hidden"), "{output}");
            let mut config = options(strip_css);
            config.strip.ui = true;
            config.strip.js = true;
            assert_eq!(page.render_markdown(config), "[Docs](https://example.test/article/docs)");
            assert_eq!(page.vm_mut().eval(snapshot).unwrap(), before);
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_preserves_inactive_panel_slots_without_hidden_siblings() {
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
            document.body.innerHTML = `<main>
              <x-panel role="tabpanel"><p>Business details<span hidden>Draft</span></p></x-panel>
              <x-other><p>Private widget</p></x-other>
              <x-find role="tabpanel"><p>Result</p></x-find>
              <x-mixed role="tabpanel">
                <nav>Hidden links</nav><div><p>Body</p><span role="menu">Tools</span></div>
              </x-mixed>
              <x-visible role="tabpanel"><nav>Public links</nav></x-visible>
              <x-hidden role="tabpanel" style="display:none"><p>Summary</p></x-hidden>
              <x-actions role="tabpanel">
                <p>Article</p><span slot="links">Menu</span><span slot="tools">Options</span>
              </x-actions>
            </main>`;
            document.querySelector("x-find").attachShadow({mode:"open"}).innerHTML =
              '<section hidden="until-found"><p>Title</p><slot></slot></section>';
            document.querySelector("x-visible").attachShadow({mode:"open"}).innerHTML = '<slot></slot>';
            document.querySelector("x-hidden").attachShadow({mode:"open"}).innerHTML =
              '<p>Heading</p><slot></slot><slot name="empty"><p>Note</p></slot>';
            document.querySelector("x-actions").attachShadow({mode:"open"}).innerHTML =
              '<slot></slot><nav hidden><slot name="links"></slot></nav>' +
              '<dialog hidden><slot name="tools"></slot></dialog>';
            for (const el of document.querySelectorAll("x-panel,x-other,x-mixed")) {
              el.attachShadow({mode:"open"}).innerHTML =
                '<div style="display:none"><aside>Unrelated</aside><slot></slot></div>';
            }
        "#,
            )
            .unwrap();
        let output = page.render_markdown(options(false));
        assert_eq!(
            output.split_whitespace().collect::<Vec<_>>(),
            [
                "Business", "details", "Title", "Result", "Body", "Public", "links", "Heading", "Summary", "Note", "Article"
            ]
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_preserves_article_and_source_but_respects_hidden_slot() {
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
            document.body.innerHTML = `<main>
              <x-post role="tabpanel"><article hidden="until-found"><header>Headline</header>
                <p>Text</p><footer>Author</footer></article></x-post>
              <x-veil role="tabpanel">Secret</x-veil>
              <x-code role="tabpanel">value</x-code>
            </main>`;
            document.querySelector("x-post").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><slot></slot></div>';
            document.querySelector("x-veil").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><slot style="visibility:hidden"></slot></div>';
            document.querySelector("x-code").attachShadow({mode:"open"}).innerHTML =
              '<pre><span style="display:none">const msg = <slot></slot>;</span></pre>';
        "#,
            )
            .unwrap();
        let output = page.render_markdown(options(false));
        for expected in ["Headline", "Text", "Author", "const msg = value;"] {
            assert!(output.contains(expected), "{output}");
        }
        assert!(!output.contains("Secret"), "{output}");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_keeps_mixed_slot_content_and_surrounding_code() {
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
            document.body.innerHTML = `<main>
              <x-post role="tabpanel"><p>Body</p><article hidden="until-found">More</article>
                <menu><li>Actions</li></menu><span slot="menu">Controls</span></x-post>
              <x-code role="tabpanel">value</x-code>
              <pre><x-line role="tabpanel">other</x-line></pre>
            </main>`;
            document.querySelector("x-post").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><slot></slot><menu><slot name="menu"></slot></menu></div>';
            document.querySelector("x-code").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><pre>const x = <slot></slot>;</pre></div>';
            document.querySelector("x-line").attachShadow({mode:"open"}).innerHTML =
              '<span hidden>const y = <slot></slot>;</span>';
        "#,
            )
            .unwrap();
        let output = page.render_markdown(options(false));
        for expected in ["Body", "More", "const x = value;", "const y = other;"] {
            assert!(output.contains(expected), "{output}");
        }
        assert!(
            !output.contains("Actions") && !output.contains("Controls"),
            "{output}"
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_preserves_assigned_code_and_article_content_only() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.test/").unwrap(),
        );
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<main>
              <x-src role="tabpanel">one<span slot="extra">Secret</span><span slot="veil">Masked</span></x-src>
              <x-code role="tabpanel"><span hidden="until-found">two</span></x-code>
              <x-post role="tabpanel"><span slot="title">Headline</span>Body<span slot="author">Author</span><span slot="links">Menu</span></x-post>
            </main>`;
            document.querySelector("x-src").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><pre>let a = <slot></slot>;<slot name="extra" hidden></slot><slot name="missing">Fallback</slot><slot name="veil" style="visibility:hidden"></slot></pre></div>';
            document.querySelector("x-code").attachShadow({mode:"open"}).innerHTML =
              '<pre hidden>let b = <slot></slot>;</pre>';
            document.querySelector("x-post").attachShadow({mode:"open"}).innerHTML =
              '<header hidden><slot name="links"></slot></header><article hidden><header><slot name="title"></slot></header><slot></slot><footer><slot name="author"></slot></footer></article>';
        "#).unwrap();
        let output = page.render_markdown(options(false));
        for expected in ["let a = one;", "let b = two;", "Headline", "Body", "Author"] {
            assert!(output.contains(expected), "{output}");
        }
        for excluded in ["Secret", "Masked", "Fallback", "Menu"] {
            assert!(!output.contains(excluded), "{output}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_keeps_nested_component_slots_and_searchable_source_lines() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.test/").unwrap(),
        );
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<main>
              <x-post role="tabpanel"><article hidden="until-found"><x-example>42</x-example></article></x-post>
              <x-line role="tabpanel">7</x-line>
              <x-forward role="tabpanel">99</x-forward>
            </main>`;
            document.querySelector("x-post").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><slot></slot></div>';
            document.querySelector("x-example").attachShadow({mode:"open"}).innerHTML =
              '<pre>let a = <slot></slot>;</pre>';
            document.querySelector("x-line").attachShadow({mode:"open"}).innerHTML =
              '<div hidden><pre>let b = <slot></slot>;<span hidden="until-found"> // result</span></pre></div>';
            const root = document.querySelector("x-forward").attachShadow({mode:"open"});
            root.innerHTML = '<div hidden><x-code><slot></slot></x-code></div>';
            root.querySelector("x-code").attachShadow({mode:"open"}).innerHTML =
              '<pre>let c = <slot></slot>;<slot name="empty">Fallback</slot></pre>';
        "#).unwrap();
        let output = page.render_markdown(options(false));
        assert!(!output.contains("Fallback"), "{output}");
        for expected in ["let a = 42;", "let b = 7; // result", "let c = 99;"] {
            assert!(output.contains(expected), "{output}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_keeps_heading_and_link_but_omits_page_chrome() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.test/").unwrap(),
        );
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<main><x-post role="tabpanel"><span slot="title">Guide</span><span slot="link">Read</span><header>Menu</header><p>Body</p><footer>Links</footer></x-post></main>`;
            document.querySelector("x-post").attachShadow({mode:"open"}).innerHTML =
              '<div hidden>Unused<h2><slot name="title"></slot></h2><a href="/docs"><slot name="link"></slot></a><slot></slot></div>';
        "#).unwrap();
        let output = page.render_markdown(options(false));
        for expected in ["## Guide", "[Read](https://example.test/docs)", "Body"] {
            assert!(output.contains(expected), "{output}");
        }
        for excluded in ["Menu", "Links", "Unused"] {
            assert!(!output.contains(excluded), "{output}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_respects_hidden_forwarding_slots() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = '<x-panel role="tabpanel">Secret</x-panel><p>Outside</p>';
            const outer = document.querySelector("x-panel").attachShadow({mode:"open"});
            outer.innerHTML = '<x-inner><slot></slot></x-inner>';
            const inner = outer.querySelector("x-inner").attachShadow({mode:"open"});
            inner.innerHTML = '<slot></slot>';
            const forwarding = inner.querySelector("slot");
        "#,
            )
            .unwrap();
        for style in [
            "display:none",
            "content-visibility:hidden;display:block",
            "visibility:hidden",
            "visibility:collapse",
        ] {
            page.vm_mut()
                .eval(&format!("forwarding.style.cssText = '{style}'"))
                .unwrap();
            for strip_css in [false, true] {
                assert_eq!(
                    page.render_markdown(options(strip_css)),
                    "Outside",
                    "{style}"
                );
            }
        }
        page.vm_mut()
            .eval("inner.innerHTML = '<pre>ok<slot hidden></slot></pre>'")
            .unwrap();
        assert_eq!(
            page.render_markdown(options(false)),
            "```text\nok\n```\n\nOutside"
        );
        page.vm_mut()
            .eval("inner.innerHTML = '<div hidden><slot></slot></div>'")
            .unwrap();
        assert_eq!(page.render_markdown(options(false)), "Secret\n\nOutside");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_hidden_panel_keeps_independent_disclosures_and_ordinary_siblings() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-panel role="tabpanel" style="display:none"><article hidden="until-found">Body</article></x-panel>';
            const root = document.querySelector("x-panel").attachShadow({mode:"open"});
            root.innerHTML = '<div><slot></slot></div><section hidden="until-found">Note</section>';
        "#).unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)), "Body\n\nNote");
        }
        page.vm_mut().eval(r#"
            root.innerHTML = '<h2>Title</h2><div><slot></slot></div><div hidden>Draft<section hidden="until-found">Note</section></div>';
            document.querySelector("x-panel").insertAdjacentHTML("afterbegin", "<p>Intro</p>");
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "## Title\n\nIntro\n\nBody\n\nNote");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_preserves_only_authored_spacing_between_inline_slots() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-panel role="tabpanel"><span slot="first">Ada</span><span slot="last">Lovelace</span></x-panel>';
            const root = document.querySelector("x-panel").attachShadow({mode:"open"});
        "#).unwrap();
        for (gap, expected) in [(" ", "## Ada Lovelace"), ("", "## AdaLovelace")] {
            page.vm_mut().eval(&format!(r#"
                root.innerHTML = '<h2 hidden>Draft<slot name="first"></slot>{gap}<slot name="last"></slot></h2>';
            "#)).unwrap();
            for strip_css in [false, true] {
                assert_eq!(page.render_markdown(options(strip_css)), expected);
            }
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_does_not_restore_a_separately_hidden_slot_beside_visible_content() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-panel role="tabpanel"><p>Published</p><p slot="draft">Draft</p></x-panel>';
            const root = document.querySelector("x-panel").attachShadow({mode:"open"});
            root.innerHTML = '<slot></slot><aside hidden><slot name="draft"></slot></aside>';
        "#).unwrap();
        for strip_css in [false, true] {
            assert_eq!(page.render_markdown(options(strip_css)), "Published");
        }
        page.vm_mut().eval(r#"
            root.innerHTML = '<aside hidden><slot name="draft"></slot></aside><slot></slot>';
            document.querySelector("p").replaceWith("Still public");
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "Still public");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_rechecks_manual_assignments_and_ignores_empty_slots() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-panel role="tabpanel"> <p>Business details</p><nav>Links</nav></x-panel>';
            const host = document.querySelector("x-panel");
            const root = host.attachShadow({mode:"closed", slotAssignment:"manual"});
            root.innerHTML = '<slot></slot><div hidden><slot>Unused fallback</slot></div>';
            const [visible, folded] = root.querySelectorAll("slot");
            const body = host.querySelector("p");
            visible.assign(host.firstChild, host.querySelector("nav"));
            folded.assign(body);
        "#).unwrap();
        assert_eq!(page.render_markdown(options(false)), "Links\n\nBusiness details");
        page.vm_mut().eval("visible.assign(body)").unwrap();
        assert_eq!(page.render_markdown(options(true)), "Business details");
        page.vm_mut().eval("folded.assign(body)").unwrap();
        assert_eq!(page.render_markdown(options(false)), "Business details");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_panel_ignores_controls_and_empty_media_when_finding_visible_content() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<x-panel role="tabpanel"></x-panel>';
            const panel = document.querySelector("x-panel");
            panel.attachShadow({mode:"open"}).innerHTML =
                '<slot name="lead"></slot><div hidden><slot></slot></div>';
            function setPanel(lead, body) {
                panel.innerHTML = `<div slot="lead">${lead}</div><p>${body}</p>`;
            }
        "#).unwrap();
        let mut stripped = options(false);
        stripped.strip.ui = true;
        for (lead, expected) in [
            ("<div role='BUTTON'><span>Show</span></div>", "Show\n\nBusiness details"),
            ("<select><option>Show</option></select>", "Business details"),
            ("<aside>Tools</aside>", "Business details"),
            ("<style style='display:block'>p {color:blue}</style>", "Business details"),
            ("<img alt='' title='Decorative'>", "Business details"),
            ("<video></video>", "Business details"),
            ("<video><source hidden src='/clip.mp4'></video>", "Business details"),
            ("<video style='visibility:hidden'><source style='visibility:visible' src='/clip.mp4'></video>", "Business details"),
            ("<audio controls src='about:blank'></audio>", "Business details"),
        ] {
            page.vm_mut().eval(&format!("setPanel(`{lead}`, 'Business details')")).unwrap();
            assert_eq!(page.render_markdown(stripped), expected, "{lead}");
        }
        for (lead, expected) in [
            ("<img alt='Chart'>", "Chart"),
            ("<img data-src='/chart.png'>", "![](https://example.com/chart.png)"),
            ("<video poster='/cover.jpg'></video>", "![Video poster](https://example.com/cover.jpg)"),
            ("<audio controls><source data-src='/lecture.ogg'></audio>", "[Audio](https://example.com/lecture.ogg)"),
        ] {
            page.vm_mut().eval(&format!("setPanel(`{lead}`, 'Draft')")).unwrap();
            assert_eq!(page.render_markdown(options(false)), expected, "{lead}");
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn markdown_nested_panel_content_keeps_both_panels_drafts_hidden() {
    run_page_vm_async_test(async move {
        let mut page = test_page_vm();
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = `<x-outer role="tabpanel">
                <p slot="draft">Outer draft</p><x-inner role="tabpanel">
                    <p>Published</p><p slot="draft">Inner draft</p>
                </x-inner></x-outer>`;
            for (const panel of document.querySelectorAll("[role=tabpanel]")) {
                panel.attachShadow({mode:"open"}).innerHTML =
                    '<div hidden><slot name="draft"></slot></div><slot></slot>';
            }
        "#,
            )
            .unwrap();
        assert_eq!(page.render_markdown(options(false)), "Published");
    })
    .await;
}
