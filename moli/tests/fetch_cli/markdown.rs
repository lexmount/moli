use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::process::Command;

const HTML: &str = include_str!("../../../moli-html2md/tests/fixtures/hacker-news-layout.html");
fn assert_layout_table_dump(args: &[&str]) -> Result<()> {
    assert_markdown_dump(
        HTML,
        include_str!("../../../moli-html2md/tests/fixtures/hacker-news-layout.md"),
        args,
    )
}

fn assert_markdown_dump(html: &str, markdown: &str, args: &[&str]) -> Result<()> {
    let url = format!("data:text/html;base64,{}", STANDARD.encode(html));
    let output = Command::new(env!("CARGO_BIN_EXE_moli"))
        .args([
            "fetch",
            "--dump",
            "markdown",
            "--wait-until",
            "load",
            "--timeout",
            "10000",
        ])
        .args(args)
        .arg(url)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)?,
        markdown.trim_end_matches('\n')
    );
    Ok(())
}

#[test]
fn hacker_news_layout_tables_dump_markdown() -> Result<()> {
    assert_layout_table_dump(&[])
}

#[test]
fn hacker_news_layout_tables_dump_markdown_with_layout() -> Result<()> {
    assert_layout_table_dump(&["--layout"])
}

#[test]
fn markdown_keeps_panel_text_when_the_shadow_wrapper_hides_it() -> Result<()> {
    let html = r#"<main><h1>Example</h1>
        <x-panel role="tabpanel"><template shadowrootmode="open">
            <div style="display:none"><slot></slot><aside>Other UI</aside></div>
        </template><p>Business details<span hidden>Draft</span></p></x-panel>
    </main>"#;
    for args in [&[][..], &["--layout"][..]] {
        assert_markdown_dump(html, "# Example\n\nBusiness details", args)?;
    }
    Ok(())
}

#[test]
fn markdown_keeps_panel_text_beside_a_visible_toggle() -> Result<()> {
    let html = r#"<x-panel role="tabpanel">
        <template shadowrootmode="open"><slot name="toggle"></slot><div hidden><slot></slot></div></template>
        <button slot="toggle"><span>Show</span></button><p>Business details</p>
    </x-panel>"#;
    assert_markdown_dump(html, "Show\n\nBusiness details", &[])?;
    assert_markdown_dump(html, "Business details", &["--strip-mode", "ui"])
}

#[test]
fn data_tables_dump_gfm_markdown_with_and_without_layout() -> Result<()> {
    for args in [&[][..], &["--layout"][..]] {
        assert_markdown_dump(
            include_str!("../../../moli-html2md/tests/fixtures/data-table.html"),
            include_str!("../../../moli-html2md/tests/fixtures/data-table.md"),
            args,
        )?;
    }
    Ok(())
}

#[test]
fn headerless_tables_dump_gfm_markdown_with_and_without_layout() -> Result<()> {
    for args in [&[][..], &["--layout"][..]] {
        assert_markdown_dump(
            include_str!("../../../moli-html2md/tests/fixtures/headerless-data-table.html"),
            include_str!("../../../moli-html2md/tests/fixtures/headerless-data-table.md"),
            args,
        )?;
    }
    Ok(())
}

#[test]
fn http_markdown_dump_resolves_resource_urls() -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let server = runtime.block_on(moli_test_support::FixtureServer::spawn())?;
    let output = Command::new(env!("CARGO_BIN_EXE_moli"))
        .args(["fetch", "--http-no-proxy", "*", "--dump", "markdown", "--wait-until", "load", "--eval", "document.body.innerHTML='<a href=\"/docs\">Docs</a><img src=\"/image.png\" alt=\"Photo\">'"])
        .arg(server.url("/static")).output()?;
    let expected = format!(
        "[Docs]({})![Photo]({})",
        server.url("/docs"),
        server.url("/image.png")
    );
    runtime.block_on(server.shutdown());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout)?, expected);
    Ok(())
}

#[test]
fn markdown_with_frames_inlines_child_documents_with_their_own_base_url() -> Result<()> {
    let html = "<h1>Root</h1><p>Before frame</p><iframe srcdoc=\"<base href='https://child.example/dir/'><p>CHILD TEXT <a href='page.html'>child link</a></p><iframe srcdoc='<p>INNER</p>'></iframe>\"></iframe><p>After frame</p>";
    assert_markdown_dump(
        html,
        "# Root\n\nBefore frame\n\nCHILD TEXT [child link](https://child.example/dir/page.html)\n\nINNER\n\nAfter frame",
        &["--with-frames"],
    )?;
    assert_markdown_dump(html, "# Root\n\nBefore frame\n\nAfter frame", &[])
}

#[test]
fn markdown_with_frames_keeps_disclosures_in_their_document() -> Result<()> {
    let html = r#"
        <p>Top</p>
        <section id=more hidden>Unrelated parent</section>
        <iframe srcdoc="<button aria-expanded=false aria-controls=more>Open</button>
                        <section id=more hidden>First panel</section>
                        <section id=details hidden>Unrelated sibling</section>"></iframe>
        <iframe srcdoc="<button aria-expanded=false aria-controls=details>More</button>
                        <section id=details hidden>Second panel</section>"></iframe>"#;
    for args in [&["--with-frames"][..], &["--with-frames", "--layout"]] {
        assert_markdown_dump(
            html,
            "Top\n\nOpen\n\nFirst panel\n\nMore\n\nSecond panel",
            args,
        )?;
    }
    Ok(())
}

#[test]
fn markdown_with_frames_checks_the_owner_and_the_child_document_root() -> Result<()> {
    let html = r#"
        <pre>Code<iframe hidden srcdoc="<p>Hidden in source</p>"></iframe></pre>
        <iframe hidden srcdoc="<div hidden=until-found>Searchable</div>"></iframe>
        <iframe style="display:none" srcdoc="<section role=tabpanel>Panel</section>"></iframe>
        <iframe style="visibility:hidden" srcdoc="<p style='visibility:visible'>Restored</p>"></iframe>
        <iframe srcdoc="<style>html { display:none }</style><p>Hidden root</p>"></iframe>
        <iframe srcdoc="<section role=tabpanel hidden>Visible panel</section>"></iframe>"#;
    for args in [&["--with-frames"][..], &["--with-frames", "--layout"]] {
        assert_markdown_dump(html, "```text\nCode\n```\n\nVisible panel", args)?;
    }
    Ok(())
}

#[test]
fn markdown_with_frames_scopes_links_and_preserves_parent_anchors() -> Result<()> {
    let html = r##"<div id=x>Parent</div>
        <iframe srcdoc="<a href=#x>Jump</a><p id=x>Child</p>"></iframe>
        <iframe srcdoc="<a href=#x>Next</a><a name=x>Sibling</a>"></iframe>
        <p id=frame-1-x>Reserved</p><a href="#frame-1-x">Back</a>"##;
    assert_markdown_dump(
        html,
        concat!(
            "Parent\n\n",
            "[Jump](#frame-2-x)<span id=\"frame-2-x\"></span>\n\nChild\n\n",
            "[Next](#frame-3-x)<span id=\"frame-3-x\"></span>Sibling\n\n",
            "<span id=\"frame-1-x\"></span>\n\nReserved\n\n[Back](#frame-1-x)",
        ),
        &["--with-frames"],
    )
}

#[test]
fn markdown_with_frames_retains_list_and_quote_context() -> Result<()> {
    let html = r#"<blockquote><ol>
        <li>Before<iframe srcdoc="<p>Child</p><p>End</p>"></iframe>After</li>
        <li>Next</li>
    </ol></blockquote>"#;
    assert_markdown_dump(
        html,
        "> 1. Before\n>\n>    Child\n>\n>    End\n>\n>    After\n>\n> 2. Next",
        &["--with-frames"],
    )
}

#[test]
fn markdown_with_frames_keeps_table_header_references_local() -> Result<()> {
    let html = r#"<iframe srcdoc="<table>
        <tr><th id=x>Code</th><th>Count</th></tr>
        <tr><td headers=x>B</td><td>49</td></tr>
    </table>"></iframe>"#;
    assert_markdown_dump(
        html,
        r#"<table>
<tbody>
<tr>
<th id="frame-1-x">Code</th>
<th>Count</th>
</tr>
<tr>
<td headers="frame-1-x">B</td>
<td>49</td>
</tr>
</tbody>
</table>"#,
        &["--with-frames"],
    )
}

#[test]
fn markdown_with_frames_reads_live_slotted_content_after_redirect() -> Result<()> {
    use axum::{
        Router,
        response::{Html, Redirect},
        routing::get,
    };

    const PARENT: &str = r#"
        <div id=host><iframe src="/start" data-src="/unused"></iframe></div>
        <script>
          document.getElementById('host').attachShadow({mode:'open'}).innerHTML =
            '<p>Before</p><slot></slot><p>After</p>';
        </script>"#;
    const CHILD: &str = r#"
        <a href="page.html">Initial</a>
        <script>document.querySelector('a').textContent = 'Live'</script>"#;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let base = format!("http://{}", listener.local_addr()?);
    let app = Router::new()
        .route("/", get(async || Html(PARENT)))
        .route("/start", get(async || Redirect::temporary("/sub/document")))
        .route("/sub/document", get(async || Html(CHILD)));
    let server = runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (args, content) in [
        (&[][..], format!("[Embedded content]({base}/start)")),
        (&["--with-frames"], format!("[Live]({base}/sub/page.html)")),
    ] {
        let output = super::run_fetch_cli_with_dump_and_args(&base, "markdown", args)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout)?,
            format!("Before\n\n{content}\n\nAfter")
        );
    }
    server.abort();
    Ok(())
}
