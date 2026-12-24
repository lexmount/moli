//! Text from direct document downloads. Only the bytes of the original response
//! are input. In particular, no external relationships or embedded files are opened.
use std::io::{Cursor, Read};

use anyhow::{Context, Result, bail, ensure};
use lopdf::{Document, LoadOptions, Object};
use regex::Regex;
use zip::{ZipArchive, result::ZipError};

pub(super) const MIME_TYPES: &[&str] = &[
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
];

// Bound the input to the decoders, decompressed streams and collected text separately.
const MAX_FILE: usize = 64 * 1024 * 1024;
const MAX_STREAM: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_PAGES: usize = 1024;

pub(super) fn markdown(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        bytes.len() <= MAX_FILE,
        "document exceeds the Markdown input limit"
    );
    let text = if bytes.starts_with(b"%PDF-") {
        pdf_text(bytes).context("could not extract PDF text")?
    } else if bytes.starts_with(b"PK\x03\x04") {
        docx_text(bytes).context("could not extract DOCX text")?
    } else {
        bail!("expected a PDF or DOCX download for --dump markdown");
    };
    ensure!(!text.trim().is_empty(), "document has no extractable text");
    Ok(text.into_bytes())
}

fn pdf_text(bytes: &[u8]) -> Result<String> {
    let mut pdf = Document::load_mem_with_options(
        bytes,
        LoadOptions::with_max_decompressed_size(MAX_STREAM),
    )?;
    ensure!(!pdf.is_encrypted(), "encrypted PDF is unsupported");
    let pages = pdf.page_iter().take(MAX_PAGES + 1).count();
    ensure!(pages <= MAX_PAGES, "PDF exceeds the page limit");

    // One undefined slot otherwise makes lopdf discard the entire font encoding.
    // Keep the slot in place so later glyphs (including ligatures) retain their codes.
    for object in pdf.objects.values_mut() {
        if let Object::Dictionary(dict) = object
            && dict.has_type(b"Encoding")
            && let Ok(Object::Array(entries)) = dict.get_mut(b"Differences")
        {
            for entry in entries {
                if let Object::Name(name) = entry
                    && name == b".notdef"
                {
                    *name = b"space".to_vec();
                }
            }
        }
    }

    // lopdf appends a space after each TJ array. A link color change often
    // puts its trailing punctuation in a new array. Join a single space
    // before a standalone period or comma, leaving decimals and line breaks alone.
    let punctuation = Regex::new(r"(\w) ([.,])(\s|$)")?;
    let mut out = String::new();
    for page in 1..=pages {
        let text = pdf.extract_text_with_limit(&[page as u32], MAX_STREAM)?;
        let text = text.trim();
        if !text.is_empty() {
            ensure!(
                out.len() + text.len() + 2 <= MAX_TEXT,
                "PDF text exceeds the output limit"
            );
            out.push_str(&punctuation.replace_all(text, "$1$2$3"));
            out.push_str("\n\n");
        }
    }
    Ok(out)
}

fn docx_text(bytes: &[u8]) -> Result<String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let mut out = String::new();
    for part in ["document", "footnotes", "endnotes"] {
        let file = match archive.by_name(&format!("word/{part}.xml")) {
            Err(ZipError::FileNotFound) if part != "document" => continue,
            result => result?,
        };
        ensure!(
            file.size() <= MAX_STREAM as u64,
            "DOCX part exceeds the size limit"
        );
        let mut xml = String::new();
        file.take(MAX_STREAM as u64 + 1).read_to_string(&mut xml)?;
        ensure!(xml.len() <= MAX_STREAM, "DOCX part exceeds the size limit");
        append_word_part(&xml, part, &mut out)?;
    }
    Ok(out)
}

fn append_word_part(xml: &str, part: &str, out: &mut String) -> Result<()> {
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 500_000,
            ..Default::default()
        },
    )?;
    let root = doc.root_element().tag_name();
    let ns = root.namespace();
    ensure!(
        root.name() == part
            && matches!(
                ns,
                Some("http://schemas.openxmlformats.org/wordprocessingml/2006/main")
                    | Some("http://purl.oclc.org/ooxml/wordprocessingml/main")
            ),
        "invalid WordprocessingML part"
    );
    // Walk once in document order, including paragraphs inside table cells.
    // A word can span several formatting runs. Preserve their original spacing.
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().namespace() == ns)
    {
        match node.tag_name().name() {
            "p" if !out.is_empty() && !out.ends_with("\n\n") => out.push_str("\n\n"),
            "t" => out.push_str(node.text().unwrap_or_default()),
            "tab" => out.push('\t'),
            "br" | "cr" => out.push('\n'),
            _ => continue,
        }
        ensure!(out.len() <= MAX_TEXT, "DOCX text exceeds the output limit");
    }
    Ok(())
}
