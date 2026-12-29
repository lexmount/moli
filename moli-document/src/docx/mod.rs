//! Read a fixed set of WordprocessingML parts. Hyperlink targets can be
//! displayed, but relationships are never followed to open other resources.
mod numbering;
mod styles;
mod table;

use std::collections::HashMap;
use std::io::{Cursor, Read};

use anyhow::{Result, ensure};
use roxmltree::{Document, Node, ParsingOptions};
use zip::{ZipArchive, result::ZipError};

use crate::{Id, MAX_DEPTH, MAX_NODES, MAX_STREAM, Tree, tree::ROOT};
use numbering::{Lists, Numbering};
use styles::Styles;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_REL: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

type Xml<'a> = Node<'a, 'a>;

fn part(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    visit: impl FnOnce(Xml<'_>) -> Result<()>,
) -> Result<()> {
    let path = if name.ends_with(".rels") {
        format!("word/{name}")
    } else {
        format!("word/{name}.xml")
    };
    let file = match archive.by_name(&path) {
        Err(ZipError::FileNotFound) if name != "document" => return Ok(()),
        result => result?,
    };
    ensure!(
        file.size() <= MAX_STREAM as u64,
        "DOCX part exceeds the size limit"
    );
    let mut xml = String::new();
    file.take(MAX_STREAM as u64 + 1).read_to_string(&mut xml)?;
    ensure!(xml.len() <= MAX_STREAM, "DOCX part exceeds the size limit");
    let doc = Document::parse_with_options(
        &xml,
        ParsingOptions {
            nodes_limit: MAX_NODES as u32,
            ..Default::default()
        },
    )?;
    let root = doc.root_element();
    if !name.ends_with(".rels") {
        ensure!(tag(root) == name, "invalid WordprocessingML part");
    }
    visit(root)
}

pub(crate) fn read(bytes: &[u8], tree: &mut Tree) -> Result<()> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let mut reader = Reader {
        tree,
        styles: Styles::default(),
        numbering: Numbering::default(),
        links: HashMap::new(),
    };
    part(&mut archive, "styles", |root| {
        reader.styles.read_styles(root);
        Ok(())
    })?;
    part(&mut archive, "numbering", |root| {
        reader.numbering.read(root);
        Ok(())
    })?;
    for name in ["document", "footnotes", "endnotes"] {
        // Relationship IDs are scoped to their source part.
        reader.links.clear();
        reader.numbering.reset();
        part(&mut archive, &format!("_rels/{name}.xml.rels"), |root| {
            for rel in root.children().filter(Node::is_element) {
                if rel.tag_name().name() == "Relationship"
                    && let Some(kind) = rel
                        .attribute("Type")
                        .and_then(|s| s.strip_suffix("/hyperlink"))
                    && matches!(kind, REL | STRICT_REL)
                    && let (Some(id), Some(target)) = (rel.attribute("Id"), rel.attribute("Target"))
                {
                    reader.links.insert(id.to_owned(), target.to_owned());
                }
            }
            Ok(())
        })?;
        part(&mut archive, name, |root| reader.blocks(root, ROOT, 0))?;
    }
    Ok(())
}

fn tag<'a>(node: Xml<'a>) -> &'a str {
    let name = node.tag_name();
    if matches!(name.namespace(), Some(WORD | STRICT)) {
        name.name()
    } else {
        ""
    }
}

fn child<'a>(node: Xml<'a>, name: &str) -> Option<Xml<'a>> {
    node.children().find(|n| tag(*n) == name)
}

fn attr<'a>(node: Xml<'a>, name: &str) -> Option<&'a str> {
    node.attribute((node.tag_name().namespace()?, name))
}

fn value<'a>(node: Xml<'a>, name: &str) -> Option<&'a str> {
    attr(child(node, name)?, "val")
}

fn enabled(props: Xml<'_>, name: &str) -> bool {
    child(props, name).is_some_and(|n| !matches!(attr(n, "val"), Some("0" | "false" | "off")))
}

struct Reader<'a> {
    tree: &'a mut Tree,
    styles: Styles,
    numbering: Numbering,
    links: HashMap<String, String>,
}

impl Reader<'_> {
    fn blocks(&mut self, root: Xml<'_>, parent: Id, depth: usize) -> Result<()> {
        self.block_children(root, parent, depth, &mut Lists::default())
    }

    fn block_children(
        &mut self,
        root: Xml<'_>,
        parent: Id,
        depth: usize,
        lists: &mut Lists,
    ) -> Result<()> {
        ensure!(depth < MAX_DEPTH, "DOCX nesting exceeds the depth limit");
        for node in root.children().filter(Node::is_element) {
            match tag(node) {
                "p" => {
                    let block = lists.paragraph(
                        self.tree,
                        parent,
                        self.styles.paragraph(node),
                        &mut self.numbering,
                    )?;
                    self.inlines(node, block, depth + 1)?;
                }
                "tbl" => {
                    *lists = Lists::default();
                    self.table(node, parent, depth + 1)?;
                }
                // These wrappers contribute blocks to the same container.
                "sdt" | "sdtContent" | "customXml" | "ins" => {
                    self.block_children(node, parent, depth + 1, lists)?;
                }
                "footnote" | "endnote"
                    if matches!(
                        attr(node, "type"),
                        Some("separator" | "continuationSeparator")
                    ) => {}
                "body" | "footnote" | "endnote" => {
                    *lists = Lists::default();
                    self.blocks(node, parent, depth + 1)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn inlines(&mut self, root: Xml<'_>, parent: Id, depth: usize) -> Result<()> {
        ensure!(depth < MAX_DEPTH, "DOCX nesting exceeds the depth limit");
        for node in root.children().filter(Node::is_element) {
            match tag(node) {
                "r" => {
                    let mut styled = parent;
                    if let Some(props) = child(node, "rPr") {
                        if enabled(props, "vanish") {
                            continue;
                        }
                        for (key, tag) in [("b", "strong"), ("i", "em"), ("strike", "s")] {
                            if enabled(props, key) {
                                styled = self.tree.element(styled, tag)?;
                            }
                        }
                    }
                    self.inlines(node, styled, depth + 1)?;
                }
                "hyperlink" => {
                    let id = node
                        .attribute((REL, "id"))
                        .or_else(|| node.attribute((STRICT_REL, "id")));
                    let link = if let Some(target) = id.and_then(|id| self.links.get(id)) {
                        self.tree.link(parent, target)?
                    } else if let Some(anchor) = attr(node, "anchor") {
                        self.tree.link(parent, &format!("#{anchor}"))?
                    } else {
                        parent
                    };
                    self.inlines(node, link, depth + 1)?;
                }
                "bookmarkStart" => {
                    if let Some(name) = attr(node, "name") {
                        let anchor = self.tree.element(parent, "span")?;
                        self.tree.attr(anchor, "id", name.to_owned())?;
                    }
                }
                "ins" | "moveTo" | "fldSimple" | "smartTag" | "sdt" | "sdtContent"
                | "customXml" => {
                    self.inlines(node, parent, depth + 1)?;
                }
                "drawing" | "pict" | "object" => self.textboxes(node, parent, depth + 1)?,
                _ if node.has_tag_name((MC, "AlternateContent")) => {
                    self.textboxes(node, parent, depth + 1)?;
                }
                "t" => self.tree.text(parent, node.text().unwrap_or_default())?,
                "tab" => self.tree.text(parent, "\t")?,
                "noBreakHyphen" => self.tree.text(parent, "‑")?,
                "br" | "cr" => {
                    self.tree.element(parent, "br")?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    // A DrawingML shape and its VML fallback often contain the same text.
    // Pick one representation, then reuse the normal block reader inside it.
    fn textboxes(&mut self, node: Xml<'_>, parent: Id, depth: usize) -> Result<()> {
        ensure!(depth < MAX_DEPTH, "DOCX nesting exceeds the depth limit");
        if tag(node) == "txbxContent" {
            return self.blocks(node, parent, depth);
        }
        if node.has_tag_name((MC, "AlternateContent")) {
            if let Some(branch) = node.children().find(|n| {
                (n.has_tag_name((MC, "Choice")) || n.has_tag_name((MC, "Fallback")))
                    && n.descendants().any(|child| tag(child) == "txbxContent")
            }) {
                self.textboxes(branch, parent, depth + 1)?;
            }
            return Ok(());
        }
        for child in node.children().filter(Node::is_element) {
            self.textboxes(child, parent, depth + 1)?;
        }
        Ok(())
    }
}
