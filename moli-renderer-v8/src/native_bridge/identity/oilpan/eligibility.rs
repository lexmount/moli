//! Whether a detached node can release its construction/edit pin. The
//! caller holds the index page lock, so this must only read payload data.
use moli_dom::native::{Node, NodeType};

pub(super) fn ordinary(node: &Node) -> bool {
    match node.node_type() {
        NodeType::Element => node.as_element().is_some_and(|element| {
            // Tree links already keep siblings, descendants and ancestors
            // alive together. Built-in controls (including output) have
            // same-tree form owners. A mutation that splits the trees also
            // resets parser associations. External tasks publish their IDs
            // separately in PageScriptHost::detached_node_roots.
            // Construction, reactions, image loads and decode requests
            // publish their actual targets. A registered name, a ready
            // image or a canvas bitmap is not itself a pending task.
            match element.namespace() {
                "http://www.w3.org/1999/xhtml" => !matches!(
                    element.local_name(),
                    "object"
                        | "embed"
                        | "script"
                        | "style"
                        | "link"
                        | "meta"
                        | "audio"
                        | "video"
                        | "track"
                        | "source"
                ),
                // Resource documents have a different owner. Live <use>
                // instances have a private shadow root checked by the host.
                "http://www.w3.org/2000/svg" => !matches!(element.local_name(), "script" | "style"),
                _ => false,
            }
        }),
        // Author ShadowRoots and template contents also trace their hosts.
        // Private instance trees are managed separately by the host.
        NodeType::DocumentFragment => true,
        NodeType::Text | NodeType::Comment | NodeType::CDataSection | NodeType::DocumentType => {
            true
        }
        NodeType::Document | NodeType::ProcessingInstruction => false,
    }
}

// A factory HTML document or a retired frame has no active browsing
// context. Keep executable and external script elements on
// their existing path in case they were adopted from a loading document.
pub(super) fn inert(node: &Node) -> bool {
    ordinary(node)
        || node.as_element().is_some_and(|element| {
            match (element.namespace(), element.local_name()) {
                ("http://www.w3.org/1998/Math/MathML", _) => true,
                ("http://www.w3.org/1999/xhtml", "meta" | "style") => true,
                ("http://www.w3.org/1999/xhtml", "script") => {
                    !element.has_attribute("src")
                        && moli_script::classify_script_kind(element.attribute("type"))
                            == moli_page_types::ScriptKind::DataBlock
                }
                _ => false,
            }
        })
}
