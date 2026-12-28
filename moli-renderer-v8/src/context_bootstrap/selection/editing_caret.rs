use std::collections::HashMap;

use crate::document_runtime::DomHandle;
use crate::dom::native::{Element, NodeType};
use crate::native_bridge::PageScriptHost;
use crate::native_bridge::document::{MATHML_NS, XHTML_NS};
use crate::native_bridge::element::ComputedStyleRead;
fn computed(runtime: &PageScriptHost, node: DomHandle, property: &str) -> String {
    ComputedStyleRead::new(runtime, node).property(property)
}

pub(super) fn is_collapsible_space(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

pub(super) fn is_replaced_element(element: &Element) -> bool {
    element.namespace() == XHTML_NS
        && matches!(
            element.local_name(),
            "img"
                | "input"
                | "textarea"
                | "select"
                | "iframe"
                | "object"
                | "embed"
                | "canvas"
                | "audio"
                | "video"
        )
}

fn is_inline_container(display: &str) -> bool {
    matches!(display, "inline" | "contents")
}

/// Inspect the neighboring inline stream, including content outside an inline
/// editor. Stop at formatting-context boundaries; skip comments and display:none
/// subtrees. Hidden text still participates in whitespace collapsing.
pub(super) fn adjacent_inline_content(
    runtime: &PageScriptHost,
    node: DomHandle,
    forward: bool,
) -> bool {
    find_inline_content(runtime, node, forward, false, |_| None)
}

/// Memoize both scans for one immutable editing selection.
#[derive(Default)]
pub(super) struct InlineWhitespaceNeighbors {
    before: HashMap<DomHandle, bool>,
    after: HashMap<DomHandle, bool>,
}

impl InlineWhitespaceNeighbors {
    pub(super) fn has_content(
        &mut self,
        runtime: &PageScriptHost,
        node: DomHandle,
        forward: bool,
    ) -> bool {
        let known = if forward {
            &mut self.after
        } else {
            &mut self.before
        };
        let mut visited = Vec::new();
        let found = find_inline_content(runtime, node, forward, true, |node| {
            if let Some(&found) = known.get(&node) {
                Some(found)
            } else {
                visited.push(node);
                None
            }
        });
        known.extend(visited.into_iter().map(|node| (node, found)));
        found
    }
}

fn find_inline_content(
    runtime: &PageScriptHost,
    mut node: DomHandle,
    forward: bool,
    cross_collapsible_space: bool,
    mut cached_content: impl FnMut(DomHandle) -> Option<bool>,
) -> bool {
    let dom = runtime.dom_host();
    loop {
        if let Some(found) = cached_content(node) {
            return found;
        }
        let mut adjacent = loop {
            let sibling = if forward {
                dom.next_sibling(node)
            } else {
                dom.previous_sibling(node)
            };
            if let Some(sibling) = sibling {
                break sibling;
            }
            let Some(parent) = dom.parent_node(node) else {
                return false;
            };
            // SVG and MathML have their own text layout; HTML's surrounding
            // inline stream cannot preserve their leading collapsed space.
            if dom
                .node(parent)
                .and_then(|node| node.as_element())
                .is_none_or(|element| element.namespace() != XHTML_NS)
                || !is_inline_container(&computed(runtime, parent, "display"))
            {
                return false;
            }
            node = parent;
        };
        loop {
            node = adjacent;
            let Some(candidate) = dom.node(node) else {
                return false;
            };
            if matches!(
                candidate.node_type(),
                NodeType::Text | NodeType::CDataSection
            ) {
                let text = candidate.data_value().unwrap_or_default();
                let Some(parent) = dom.parent_node(node) else {
                    return false;
                };
                let collapse = computed(runtime, parent, "white-space-collapse");
                let preserve = matches!(collapse.as_str(), "preserve" | "break-spaces");
                let preserve_breaks = preserve || collapse == "preserve-breaks";
                let ends_line = |byte| preserve_breaks && matches!(byte, b'\n' | b'\r');
                let has_content = |byte| preserve || !is_collapsible_space(u16::from(byte));
                let is_significant = |&byte: &u8| ends_line(byte) || has_content(byte);
                let nearest = if forward {
                    text.bytes().find(is_significant)
                } else if cross_collapsible_space {
                    text.bytes().rev().find(is_significant)
                } else {
                    text.as_bytes().last().copied()
                };
                if let Some(byte) = nearest {
                    return !ends_line(byte) && has_content(byte);
                }
                break;
            }
            let Some(element) = candidate.as_element() else {
                break;
            };
            let display = computed(runtime, node, "display");
            if display == "none"
                || matches!(
                    computed(runtime, node, "position").as_str(),
                    "absolute" | "fixed"
                )
            {
                break;
            }
            if element.is_html_element("br") {
                return false;
            }
            if !is_inline_container(&display) {
                return display.starts_with("inline");
            }
            // A foreign root occupies an inline box in the surrounding HTML,
            // although an initial caret can enter its text descendants.
            if is_replaced_element(element)
                || element.is_svg_element("svg")
                || (element.namespace() == MATHML_NS && element.local_name() == "math")
            {
                return true;
            }
            let child = if forward {
                dom.first_child(node)
            } else {
                dom.last_child(node)
            };
            let Some(child) = child else {
                break;
            };
            adjacent = child;
        }
    }
}
