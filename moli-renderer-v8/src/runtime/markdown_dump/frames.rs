//! The converter emits a single Markdown document. Keep top-level anchors
//! unchanged and give each included Document its own fragment namespace.

use std::collections::HashSet;

use moli_html2md::NodeKind;

use super::{NativeNodeId, live_dom::MarkdownSource, visibility::MarkdownDom};

#[derive(Default)]
pub(super) struct FrameAnchors {
    reserved: HashSet<usize>,
    next: usize,
}

impl FrameAnchors {
    fn reserve(&mut self, id: &str) {
        if let Some(rest) = id.strip_prefix("frame-")
            && let Some((number, _)) = rest.split_once('-')
            && let Ok(number) = number.parse()
        {
            self.reserved.insert(number);
        }
    }

    pub(super) fn scope(
        &mut self,
        dom: &impl MarkdownSource,
        view: &mut MarkdownDom<'_, impl MarkdownSource>,
        top: bool,
        nodes: impl Iterator<Item = NativeNodeId>,
    ) {
        let prefix = if top {
            None
        } else {
            self.next += 1;
            while self.reserved.contains(&self.next) {
                self.next += 1;
            }
            Some(format!("frame-{}-", self.next))
        };
        for node in nodes {
            let NodeKind::Element(tag) = dom.node_kind(node) else {
                continue;
            };
            let named = (tag == "a").then_some("name");
            let cell = matches!(tag, "th" | "td");
            for attr in std::iter::once("id").chain(named) {
                if let Some(id) = dom.attribute(node, attr).filter(|id| !id.is_empty()) {
                    if let Some(prefix) = &prefix {
                        view.override_attribute(node, attr, Some(format!("{prefix}{id}")));
                    } else {
                        self.reserve(id);
                    }
                }
            }
            if let Some(fragment) = dom
                .attribute(node, "href")
                .and_then(|href| href.strip_prefix('#'))
                .filter(|v| !v.is_empty())
            {
                if let Some(prefix) = &prefix {
                    view.override_attribute(node, "href", Some(format!("#{prefix}{fragment}")));
                } else {
                    self.reserve(
                        &percent_encoding::percent_decode_str(fragment).decode_utf8_lossy(),
                    );
                }
            }
            if cell && let Some(headers) = dom.attribute(node, "headers") {
                let ids = headers.split_ascii_whitespace();
                if let Some(prefix) = &prefix {
                    let scoped = ids
                        .map(|id| format!("{prefix}{id}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    view.override_attribute(node, "headers", Some(scoped));
                } else {
                    for id in ids {
                        self.reserve(id);
                    }
                }
            }
        }
    }
}
