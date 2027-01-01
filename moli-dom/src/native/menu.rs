use super::{DomHost, Element, NativeNodeId};
use crate::NodeData;

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";

impl DomHost {
    /// All nested menus share the content model of the outermost menu.
    pub fn outermost_menu(&self, id: NativeNodeId) -> Option<NativeNodeId> {
        std::iter::successors(Some(id), |&node| self.parent_node(node))
            .filter(|&node| {
                self.element(node)
                    .is_some_and(|e| e.is_html_element("menubar") || e.is_html_element("menulist"))
            })
            .last()
    }

    /// Inspect the current subtree, including closed submenus. Callers may
    /// reuse the answer within a single focus or accessibility traversal.
    pub fn menu_has_valid_content(&self, root: NativeNodeId) -> bool {
        // Labels allow text and non-interactive markup. In the menu structure
        // itself, only inter-element whitespace can occur outside a label.
        let mut pending = vec![(root, false)];
        while let Some((parent, in_label)) = pending.pop() {
            for id in self.child_ids(parent) {
                let Some(node) = self.node(id) else {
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
                        if self.is_html_element_named(parent, "fieldset")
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
