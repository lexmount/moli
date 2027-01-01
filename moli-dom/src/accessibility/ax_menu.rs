use std::collections::HashMap;

use crate::{
    NodeId,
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
        let root = document.outermost_menu(id)?;
        let valid = self
            .valid
            .entry(root)
            .or_insert_with(|| document.menu_has_valid_content(root));
        Some(if *valid { role } else { fallback })
    }
}
