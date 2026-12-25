use std::collections::HashMap;

use crate::{
    NodeData, NodeId,
    native::{DomHost, Element},
};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";

/// All branches of a menu share the outermost container's fallback. Keep the
/// result only for this AX request so that moves and edits need no counters.
#[derive(Default)]
pub(super) struct MenuRoles {
    valid: HashMap<NodeId, bool>,
}

impl MenuRoles {
    pub(super) fn role(
        &mut self,
        document: &DomHost,
        id: NodeId,
        element: &Element,
    ) -> Option<&'static str> {
        let (role, fallback) = match element.local_name() {
            "menubar" => ("menubar", "group"),
            "menulist" => ("menu", "group"),
            "menuitem" => ("menuitem", "button"),
            "menuitemcheckbox" => ("menuitemcheckbox", "checkbox"),
            "menuitemradio" => ("menuitemradio", "radio"),
            _ => return None,
        };
        if element.namespace() != HTML_NS {
            return None;
        }
        let root = std::iter::successors(Some(id), |&node| document.parent_node(node))
            .filter(|&node| {
                document
                    .element(node)
                    .is_some_and(|e| e.is_html_element("menubar") || e.is_html_element("menulist"))
            })
            .last()?;
        let valid = self
            .valid
            .entry(root)
            .or_insert_with(|| valid_menu(document, root));
        Some(if *valid { role } else { fallback })
    }
}

fn valid_menu(document: &DomHost, root: NodeId) -> bool {
    // Labels allow text and non-interactive markup. In the menu structure
    // itself, only inter-element whitespace can occur outside a label.
    let mut pending = vec![(root, false)];
    while let Some((parent, in_label)) = pending.pop() {
        for id in document.child_ids(parent) {
            let Some(node) = document.node(id) else {
                continue;
            };
            let Some(element) = node.as_element() else {
                if !in_label
                    && matches!(node.kind(), NodeData::Text(_) | NodeData::CDataSection(_))
                    && node
                        .data_value()
                        .is_some_and(|text| !text.trim_ascii().is_empty())
                {
                    return false;
                }
                continue;
            };
            let label = match (element.namespace(), element.local_name()) {
                (HTML_NS, "script" | "template") => continue,
                _ if in_label && !allowed_in_label(element) => return false,
                _ if in_label => true,
                (HTML_NS, "menuitem" | "menuitemcheckbox" | "menuitemradio") => true,
                (HTML_NS, "menubar" | "menulist") => false,
                (HTML_NS, "legend")
                    if document.is_html_element_named(parent, "fieldset")
                        && !interactive_wrapper(element) =>
                {
                    true
                }
                (HTML_NS, "div" | "fieldset" | "hr" | "submenu")
                    if !interactive_wrapper(element) =>
                {
                    false
                }
                _ => return false,
            };
            pending.push((id, label));
        }
    }
    true
}

fn interactive_wrapper(element: &Element) -> bool {
    element.has_attribute("tabindex") || element.content_editable_state().is_editable()
}

fn allowed_in_label(element: &Element) -> bool {
    !interactive_wrapper(element)
        && !element.is_interactive_content()
        && !matches!(
            (element.namespace(), element.local_name()),
            (
                HTML_NS,
                "datalist"
                    | "object"
                    | "menubar"
                    | "menulist"
                    | "submenu"
                    | "menuitem"
                    | "menuitemcheckbox"
                    | "menuitemradio"
            )
        )
}
