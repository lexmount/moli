//! Whether a detached node can release its construction/edit pin. The
//! caller holds the index page lock, so this must only read payload data.
use moli_dom::native::{CustomElementState, Node, NodeType};

pub(super) fn ordinary(node: &Node) -> bool {
    match node.node_type() {
        NodeType::Element => node.as_element().is_some_and(|element| {
            // Tree links already keep siblings, descendants and ancestors
            // alive together. Built-in controls (including output) have
            // same-tree form owners. A mutation that splits the trees also
            // resets parser associations. External tasks publish their IDs
            // separately in PageScriptHost::detached_node_roots.
            element.namespace() == "http://www.w3.org/1999/xhtml"
                && element.custom_element_state() == CustomElementState::Uncustomized
                && element.custom_element_is_name().is_none()
                && element.template_contents().is_none()
                // These subsystems still keep IDs outside the traced tree:
                // frame owners, script/style processing and visual resources.
                && !matches!(
                    element.local_name(),
                    "iframe" | "frame" | "object" | "embed"
                        | "script" | "style" | "link" | "meta"
                        | "img" | "canvas" | "audio" | "video" | "track" | "source"
                )
        }),
        // A fragment owns its children through the same edges as an element.
        // A ShadowRoot or template contents has an additional host link.
        NodeType::DocumentFragment => node
            .data()
            .as_document_fragment()
            .is_some_and(|fragment| fragment.host().is_none()),
        NodeType::Text | NodeType::Comment | NodeType::CDataSection | NodeType::DocumentType => {
            true
        }
        NodeType::Document | NodeType::ProcessingInstruction => false,
    }
}
