//! Word counters belong to a numbering instance across the part. Each block
//! container maintains its own stack of open list elements.
use std::collections::HashMap;

use anyhow::Result;

use super::{Xml, attr, styles::Paragraph, tag, value};
use crate::{Id, Tree, tree::HEADINGS};

type Key = (u32, usize);

struct Level {
    format: String,
    start: u32,
    label: Option<String>,
    restart: Option<usize>,
}

#[derive(Default)]
pub(super) struct Numbering {
    instances: HashMap<u32, u32>,
    starts: HashMap<Key, u32>,
    levels: HashMap<Key, Level>,
    counters: HashMap<u32, [Option<u32>; 9]>,
}

struct Marker {
    tag: &'static str,
    number: u32,
}

impl Numbering {
    pub fn read(&mut self, root: Xml<'_>) {
        for node in root.children().filter(Xml::is_element) {
            if tag(node) == "num"
                && let Some(id) = attr(node, "numId").and_then(|s| s.parse().ok())
                && let Some(def) = value(node, "abstractNumId").and_then(|s| s.parse().ok())
            {
                self.instances.insert(id, def);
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
                    let depth = attr(level, "ilvl")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    self.levels.insert(
                        (id, depth),
                        Level {
                            format: value(level, "numFmt").unwrap_or("bullet").to_owned(),
                            start: value(level, "start")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(1),
                            label: value(level, "lvlText").map(str::to_owned),
                            restart: value(level, "lvlRestart").and_then(|v| v.parse().ok()),
                        },
                    );
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.counters.clear();
    }

    fn advance(&mut self, key @ (id, depth): Key) -> Option<Marker> {
        if id == 0 {
            return None;
        }
        let def = self.instances.get(&id);
        let level = def.and_then(|d| self.levels.get(&(*d, depth)));
        let tag = match level.map(|l| l.format.as_str()) {
            Some("none") => return None,
            None | Some("bullet") => "ul",
            _ => "ol",
        };
        let start = self
            .starts
            .get(&key)
            .copied()
            .or_else(|| level.map(|l| l.start))
            .unwrap_or(1);
        let counters = self.counters.entry(id).or_default();
        let number = counters[depth].map_or(start, |n| n.saturating_add(1));
        counters[depth] = Some(number);
        for (child, counter) in counters.iter_mut().enumerate().skip(depth + 1) {
            // lvlRestart is one-based. Zero explicitly keeps the counter.
            let restart = def
                .and_then(|d| self.levels.get(&(*d, child)))
                .and_then(|l| l.restart)
                .unwrap_or(child);
            if depth < restart {
                *counter = None;
            }
        }
        Some(Marker { tag, number })
    }

    fn heading_label(&self, (id, depth): Key, number: u32) -> String {
        let Some(label) = self
            .instances
            .get(&id)
            .and_then(|def| self.levels.get(&(*def, depth)))
            .and_then(|l| l.label.as_ref())
        else {
            return format!("{number}.");
        };
        let mut text = label.clone();
        for (level, count) in self.counters[&id].iter().enumerate().take(depth + 1) {
            text = text.replace(&format!("%{}", level + 1), &count.unwrap_or(1).to_string());
        }
        text
    }
}

struct Active {
    key: Key,
    list: Id,
    item: Id,
}

#[derive(Default)]
pub(super) struct Lists {
    stack: Vec<Active>,
}

impl Lists {
    pub fn paragraph(
        &mut self,
        tree: &mut Tree,
        parent: Id,
        style: Paragraph,
        numbering: &mut Numbering,
    ) -> Result<Id> {
        let tag = style.tag.unwrap_or("p");
        let Some((key, marker)) = style
            .list
            .and_then(|key| numbering.advance(key).map(|m| (key, m)))
        else {
            self.stack.clear();
            return tree.element(parent, tag);
        };
        if HEADINGS.contains(&tag) {
            self.stack.clear();
            let heading = tree.element(parent, tag)?;
            if marker.tag == "ol" {
                tree.text(heading, &numbering.heading_label(key, marker.number))?;
                tree.text(heading, " ")?;
            }
            return Ok(heading);
        }
        self.stack.retain(|l| l.key.1 < key.1 || l.key == key);
        if let Some(entry) = self.stack.last_mut().filter(|l| l.key == key) {
            entry.item = tree.element(entry.list, "li")?;
            return Ok(entry.item);
        }
        let parent = self.stack.last().map_or(parent, |entry| entry.item);
        let list = tree.element(parent, marker.tag)?;
        if marker.tag == "ol" && marker.number != 1 {
            tree.attr(list, "start", marker.number.to_string())?;
        }
        let item = tree.element(list, "li")?;
        self.stack.push(Active { key, list, item });
        Ok(item)
    }
}
