//! Decode page content once. An optional logical structure tree references
//! ranges of that content, sometimes in a different order from painting.
mod cid;
mod content;
mod encoding;
mod flow;
mod font;
mod layout;
mod structure;

use anyhow::{Result, ensure};
use lopdf::{Document, LoadOptions, Object, ObjectId};

use crate::{MAX_STREAM, Tree};

const MAX_PAGES: usize = 1024;

// MCIDs are local to the enclosing page content or Form XObject.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Mark {
    page: ObjectId,
    stream: ObjectId,
    id: i64,
}

struct Span {
    text: String,
    mark: Option<Mark>,
    x: f64,
    y: f64,
    size: f64,
    // The text cursor after the original glyphs, even with replacement text.
    end: f64,
    horizontal: bool,
}

pub(crate) fn read(bytes: &[u8], tree: &mut Tree) -> Result<()> {
    let mut pdf = Document::load_mem_with_options(
        bytes,
        LoadOptions::with_max_decompressed_size(MAX_STREAM),
    )?;
    ensure!(!pdf.is_encrypted(), "encrypted PDF is unsupported");
    let pages: Vec<_> = pdf.page_iter().take(MAX_PAGES + 1).collect();
    ensure!(pages.len() <= MAX_PAGES, "PDF exceeds the page limit");

    // lopdf rejects the whole encoding for an undefined slot. Preserve
    // subsequent character codes, including ligatures, in their original slots.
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

    let mut reader = content::Reader::new(&pdf);
    let mut ranges = Vec::new();
    for &page in &pages {
        let start = reader.spans.len();
        reader.page(page)?;
        ranges.push(start..reader.spans.len());
    }
    let plan = structure::read(&pdf, &reader.spans, &pages)?;
    plan.render(tree, &reader.spans, &ranges)
}
