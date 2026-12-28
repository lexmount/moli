use std::collections::HashMap;

use anyhow::Result;

use super::{Xml, attr, child, tag, value};
use crate::{Id, Tree, tree::HEADINGS};

#[derive(Clone, Copy, Default)]
struct Paragraph {
    tag: Option<&'static str>,
    list: Option<(u32, usize)>,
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

#[derive(Clone, Copy)]
struct ListFormat {
    tag: &'static str,
    start: u32,
}

#[derive(Default)]
pub(super) struct Styles {
    paragraphs: HashMap<String, (Paragraph, Option<String>)>,
    numbering: HashMap<u32, u32>,
    starts: HashMap<(u32, usize), u32>,
    levels: HashMap<(u32, usize), Option<ListFormat>>,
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

    pub fn read_numbering(&mut self, root: Xml<'_>) {
        for node in root.children().filter(Xml::is_element) {
            if tag(node) == "num"
                && let Some(id) = attr(node, "numId").and_then(|s| s.parse().ok())
                && let Some(def) = value(node, "abstractNumId").and_then(|s| s.parse().ok())
            {
                self.numbering.insert(id, def);
                for level in node.children().filter(|n| tag(*n) == "lvlOverride") {
                    if let Some(depth) = attr(level, "ilvl").and_then(|s| s.parse().ok())
                        && let Some(start) =
                            value(level, "startOverride").and_then(|s| s.parse().ok())
                    {
                        self.starts.insert((id, depth), start);
                    }
                }
            }
            if tag(node) == "abstractNum"
                && let Some(id) = attr(node, "abstractNumId").and_then(|s| s.parse().ok())
            {
                for level in node.children().filter(|n| tag(*n) == "lvl") {
                    let tag = match value(level, "numFmt") {
                        None | Some("bullet") => Some("ul"),
                        Some("none") => None,
                        _ => Some("ol"),
                    };
                    let start = value(level, "start")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1);
                    let depth = attr(level, "ilvl")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    self.levels
                        .insert((id, depth), tag.map(|tag| ListFormat { tag, start }));
                }
            }
        }
    }

    fn paragraph(&self, node: Xml<'_>) -> Paragraph {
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

    fn list_format(&self, key @ (id, level): (u32, usize)) -> Option<ListFormat> {
        if id == 0 {
            return None;
        }
        let mut format = self
            .numbering
            .get(&id)
            .and_then(|def| self.levels.get(&(*def, level)))
            .copied()
            .unwrap_or(Some(ListFormat {
                tag: "ul",
                start: 1,
            }))?;
        if let Some(start) = self.starts.get(&key) {
            format.start = *start;
        }
        Some(format)
    }
}

struct Level {
    key: (u32, usize),
    list: Id,
    item: Id,
}

#[derive(Default)]
pub(super) struct Lists {
    stack: Vec<Level>,
}

impl Lists {
    pub fn paragraph(
        &mut self,
        tree: &mut Tree,
        parent: Id,
        node: Xml<'_>,
        styles: &Styles,
    ) -> Result<Id> {
        let style = styles.paragraph(node);
        let Some((key, format)) = style
            .list
            .and_then(|key| Some((key, styles.list_format(key)?)))
        else {
            self.stack.clear();
            return tree.element(parent, style.tag.unwrap_or("p"));
        };
        // A document can begin at any level or skip levels. Compare the
        // declared level, not the position in our stack of visible ancestors.
        self.stack.retain(|l| l.key.1 < key.1 || l.key == key);
        if let Some(entry) = self.stack.last_mut().filter(|l| l.key == key) {
            entry.item = tree.element(entry.list, "li")?;
            return Ok(entry.item);
        }
        let parent = self.stack.last().map_or(parent, |entry| entry.item);
        let list = tree.element(parent, format.tag)?;
        if format.tag == "ol" && format.start != 1 {
            tree.attr(list, "start", format.start.to_string())?;
        }
        let item = tree.element(list, "li")?;
        self.stack.push(Level { key, list, item });
        Ok(item)
    }
}
