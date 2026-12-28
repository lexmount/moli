use std::collections::HashMap;

use super::{Xml, attr, child, tag, value};
use crate::tree::HEADINGS;

#[derive(Clone, Copy, Default)]
pub(super) struct Paragraph {
    pub tag: Option<&'static str>,
    pub list: Option<(u32, usize)>,
}

fn heading(name: &str) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    match name.as_str() {
        "title" => Some("h1"),
        "quote" | "intensequote" => Some("blockquote"),
        _ => {
            let level = name.strip_prefix("heading")?.trim().parse::<usize>().ok()?;
            HEADINGS.get(level.checked_sub(1)?).copied()
        }
    }
}

fn properties(node: Xml<'_>) -> Paragraph {
    let Some(props) = child(node, "pPr") else {
        return Paragraph::default();
    };
    let tag = value(props, "outlineLvl")
        .and_then(|s| s.parse::<usize>().ok())
        .map(|i| HEADINGS.get(i).copied().unwrap_or("p"));
    let list = child(props, "numPr").and_then(|p| {
        let id = value(p, "numId")?.parse().ok()?;
        let level = value(p, "ilvl")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        Some((id, level.min(8)))
    });
    Paragraph { tag, list }
}

#[derive(Default)]
pub(super) struct Styles {
    paragraphs: HashMap<String, (Paragraph, Option<String>)>,
}

impl Styles {
    pub fn read_styles(&mut self, root: Xml<'_>) {
        for node in root.children().filter(|n| tag(*n) == "style") {
            if let Some(id) = attr(node, "styleId") {
                let mut style = properties(node);
                style.tag = style
                    .tag
                    .or_else(|| value(node, "name").and_then(heading))
                    .or_else(|| heading(id));
                self.paragraphs.insert(
                    id.to_owned(),
                    (style, value(node, "basedOn").map(str::to_owned)),
                );
            }
        }
    }

    pub fn paragraph(&self, node: Xml<'_>) -> Paragraph {
        let mut result = properties(node);
        let mut style_id = child(node, "pPr").and_then(|p| value(p, "pStyle"));
        // Direct paragraph properties take precedence over inherited styles.
        for _ in 0..16 {
            let Some(id) = style_id else { break };
            let Some((style, base)) = self.paragraphs.get(id) else {
                result.tag = result.tag.or_else(|| heading(id));
                break;
            };
            result.tag = result.tag.or(style.tag);
            result.list = result.list.or(style.list);
            style_id = base.as_deref();
        }
        result
    }
}
