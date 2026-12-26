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
    mut node: DomHandle,
    forward: bool,
) -> bool {
    let dom = runtime.dom_host();
    loop {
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
                if forward {
                    for unit in text.encode_utf16() {
                        if preserve_breaks && matches!(unit, 0x0a | 0x0d) {
                            return false;
                        }
                        if preserve || !is_collapsible_space(unit) {
                            return true;
                        }
                    }
                } else if let Some(byte) = text.as_bytes().last() {
                    return (preserve && !matches!(byte, b'\n' | b'\r'))
                        || !is_collapsible_space(u16::from(*byte));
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
