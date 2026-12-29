//! Convert a direct PDF or DOCX response without a browser, HTML parser, or
//! second fetch. Only the supplied bytes are available to the format readers.
//!
//! The readers translate format-specific structures into a small tree that
//! implements [`moli_html2md::Dom`]. The HTML renderer owns all Markdown syntax,
//! escaping and table fallbacks. No HTML is serialized or parsed along the way.
mod docx;
mod pdf;
mod tree;

use anyhow::{Context, Result, bail, ensure};
use tree::{Id, Tree};

pub const MIME_TYPES: &[&str] = &[
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
];

const MAX_FILE: usize = 64 * 1024 * 1024;
const MAX_STREAM: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_NODES: usize = 500_000;
const MAX_DEPTH: usize = 96;

/// Convert only after the whole document has been accepted. In particular,
/// malformed later pages must not leave partial output on the command line.
pub fn markdown(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        bytes.len() <= MAX_FILE,
        "document exceeds the Markdown input limit"
    );
    let mut tree = Tree::new();
    if bytes.starts_with(b"%PDF-") {
        pdf::read(bytes, &mut tree).context("could not extract PDF text")?;
    } else if bytes.starts_with(b"PK\x03\x04") {
        docx::read(bytes, &mut tree).context("could not extract DOCX text")?;
    } else {
        bail!("expected a PDF or DOCX download for --dump markdown");
    }
    tree.markdown()
}
