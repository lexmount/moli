//! Append-only projection onto the same borrowed interface as the browser DOM.
//! Tags come from the readers' fixed vocabularies. Input text is always a text node.
use std::collections::HashMap;

use anyhow::{Result, ensure};
use moli_html2md::{Dom, NodeKind};

use crate::{MAX_NODES, MAX_TEXT};

pub(crate) type Id = usize;
pub(crate) const ROOT: Id = 0;
pub(crate) const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

enum Kind {
    Document,
    Element(&'static str),
    Text(String),
}

struct Node {
    kind: Kind,
    first: Option<Id>,
    last: Option<Id>,
    next: Option<Id>,
}

impl Node {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            first: None,
            last: None,
            next: None,
        }
    }
}

pub(crate) struct Tree {
    nodes: Vec<Node>,
    attributes: HashMap<Id, Vec<(&'static str, String)>>,
    bytes: usize,
    has_text: bool,
}

impl Tree {
    pub fn new() -> Self {
        Self {
            nodes: vec![Node::new(Kind::Document)],
            attributes: HashMap::new(),
            bytes: 0,
            has_text: false,
        }
    }

    fn append(&mut self, parent: Id, kind: Kind) -> Result<Id> {
        let id = self.nodes.len();
        ensure!(id < MAX_NODES, "document exceeds the node limit");
        if let Some(last) = self.nodes[parent].last.replace(id) {
            self.nodes[last].next = Some(id);
        } else {
            self.nodes[parent].first = Some(id);
        }
        self.nodes.push(Node::new(kind));
        Ok(id)
    }

    pub fn fragment(&mut self, parent: Id) -> Result<Id> {
        self.append(parent, Kind::Document)
    }

    pub fn element(&mut self, parent: Id, tag: &'static str) -> Result<Id> {
        self.append(parent, Kind::Element(tag))
    }

    pub fn text(&mut self, parent: Id, value: &str) -> Result<()> {
        if value.is_empty() {
            return Ok(());
        }
        self.bytes += value.len();
        ensure!(self.bytes <= MAX_TEXT, "document exceeds the text limit");
        self.has_text |= !value.trim().is_empty();
        if let Some(id) = self.nodes[parent].last
            && let Kind::Text(previous) = &mut self.nodes[id].kind
        {
            previous.push_str(value);
        } else {
            self.append(parent, Kind::Text(value.to_owned()))?;
        }
        Ok(())
    }

    pub fn attr(&mut self, node: Id, name: &'static str, value: String) -> Result<()> {
        self.bytes += value.len();
        ensure!(self.bytes <= MAX_TEXT, "document exceeds the text limit");
        self.attributes.entry(node).or_default().push((name, value));
        Ok(())
    }

    pub fn link(&mut self, parent: Id, href: &str) -> Result<Id> {
        // Targets are metadata only. Never resolve paths against the local filesystem.
        if !href.starts_with('#')
            && !url::Url::parse(href)
                .is_ok_and(|u| matches!(u.scheme(), "https" | "http" | "mailto"))
        {
            return Ok(parent);
        }
        let node = self.element(parent, "a")?;
        self.attr(node, "href", href.to_owned())?;
        Ok(node)
    }

    pub fn markdown(&self) -> Result<Vec<u8>> {
        ensure!(self.has_text, "document has no extractable text");
        let output = moli_html2md::convert(self, ROOT);
        ensure!(
            !output.trim().is_empty(),
            "document has no extractable text"
        );
        ensure!(
            output.len() <= MAX_TEXT,
            "document exceeds the Markdown output limit"
        );
        Ok(output.into_bytes())
    }
}

impl Dom for Tree {
    type NodeId = Id;

    fn node_kind(&self, node: Id) -> NodeKind<'_> {
        match &self.nodes[node].kind {
            Kind::Document => NodeKind::Document,
            Kind::Element(tag) => NodeKind::Element(tag),
            Kind::Text(text) => NodeKind::Text(text),
        }
    }

    fn first_child(&self, node: Id) -> Option<Id> {
        self.nodes[node].first
    }
    fn next_sibling(&self, node: Id) -> Option<Id> {
        self.nodes[node].next
    }
    fn attribute(&self, node: Id, name: &str) -> Option<&str> {
        self.attributes
            .get(&node)?
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }
}
