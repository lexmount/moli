use std::io::{Cursor, Write};

use anyhow::Result;
use axum::{Router, response::Html, routing::get};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lopdf::{Document, Stream, dictionary};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{
    BinaryDocumentFixtureServer, clean_output, fixture_runtime, run_fetch_cli_with_dump_and_args,
    run_fetch_cli_without_dump,
};

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

fn pdf() -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let encoding = doc.add_object(dictionary! {
        "Type" => "Encoding", "Differences" => vec![0.into(), ".notdef".into(), "fi".into()]
    });
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => encoding
    });
    let mut kids = Vec::new();
    for text in [
        r"(First \001eld) Tj",
        "[(Second page at .5)] TJ 0 g [(.)] TJ",
    ] {
        let content = doc.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 12 Tf 10 100 Td {text} ET").into_bytes(),
        ));
        kids.push(
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => content,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } }
            })
            .into(),
        );
    }
    doc.objects.insert(
        pages,
        dictionary! {
            "Type" => "Pages", "Count" => 2, "Kids" => kids,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()]
        }
        .into(),
    );
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", root);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn docx(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (part, contents) in parts {
        zip.start_file(format!("word/{part}.xml"), SimpleFileOptions::default())
            .unwrap();
        write!(zip, r#"<w:{part} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{contents}</w:{part}>"#).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub(super) fn routes() -> Router {
    Router::new()
        .route("/report", get(|| async { ([("content-type", "application/pdf; charset=binary")], pdf()) }))
        .route("/report.PDF", get(|| async { ([("content-type", "application/octet-stream")], pdf()) }))
        .route("/book", get(|| async {
            ([("content-type", DOCX)], docx(&[
                ("document", "<w:body><w:p><w:pPr><w:pStyle w:val=\"Heading2\"/></w:pPr><w:r><w:t>Hello </w:t></w:r><w:r><w:t>reader</w:t></w:r></w:p>
                    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body>"),
                ("endnotes", "<w:endnote><w:p><w:r><w:t>End</w:t></w:r></w:p></w:endnote>"),
                ("footnotes", "<w:footnote><w:p><w:r><w:t>Note</w:t></w:r></w:p></w:footnote>"),
                ("settings", "<w:t>ignored</w:t>"),
            ]))
        }))
        .route("/book.html", get(|| async {
            Html("<h2>Hello reader</h2><table><tr><td>A</td><td>B</td></tr></table><p>Note</p><p>End</p>")
        }))
        .route("/empty", get(|| async { ([("content-type", DOCX)], docx(&[("document", "<w:body/>")])) }))
}

#[test]
fn markdown_reads_direct_documents_without_changing_downloads() -> Result<()> {
    let runtime = fixture_runtime()?;
    let server = runtime.block_on(BinaryDocumentFixtureServer::spawn())?;
    for (path, expected) in [
        ("/report", "First ﬁeld\n\nSecond page at .5."),
        ("/report.PDF", "First ﬁeld\n\nSecond page at .5."),
        (
            "/book",
            "## Hello reader\n\n|  |  |\n| --- | --- |\n| A | B |\n\nNote\n\nEnd",
        ),
    ] {
        let url = server.url(path);
        for args in [&[][..], &["--fail"], &["--fail-with-body"]] {
            let output = run_fetch_cli_with_dump_and_args(&url, "markdown", args)?;
            assert!(
                output.status.success(),
                "{path}: {}",
                clean_output(&output.stderr)
            );
            assert_eq!(String::from_utf8(output.stdout)?.trim(), expected);
        }
        let original = run_fetch_cli_without_dump(&url)?;
        let json = run_fetch_cli_with_dump_and_args(&url, "json", &[])?;
        assert!(original.status.success() && json.status.success());
        let envelope: serde_json::Value = serde_json::from_slice(&json.stdout)?;
        assert_eq!(
            STANDARD.decode(envelope["body_base64"].as_str().unwrap())?,
            original.stdout
        );
    }
    runtime.block_on(server.shutdown());
    Ok(())
}

#[test]
fn docx_and_equivalent_html_share_the_same_markdown_format() -> Result<()> {
    let runtime = fixture_runtime()?;
    let server = runtime.block_on(BinaryDocumentFixtureServer::spawn())?;
    let render = |path| run_fetch_cli_with_dump_and_args(&server.url(path), "markdown", &[]);
    let docx = render("/book")?;
    let html = render("/book.html")?;
    assert!(docx.status.success() && html.status.success());
    assert_eq!(clean_output(&docx.stdout), clean_output(&html.stdout));
    runtime.block_on(server.shutdown());
    Ok(())
}

#[test]
fn markdown_fails_without_text_or_on_unrelated_binary_downloads() -> Result<()> {
    let runtime = fixture_runtime()?;
    let server = runtime.block_on(BinaryDocumentFixtureServer::spawn())?;
    for (path, reason) in [
        ("/empty", "no extractable text"),
        ("/clip.mp4", "raw download output only supports"),
    ] {
        let output = run_fetch_cli_with_dump_and_args(&server.url(path), "markdown", &[])?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(clean_output(&output.stderr).contains(reason));
    }
    runtime.block_on(server.shutdown());
    Ok(())
}
