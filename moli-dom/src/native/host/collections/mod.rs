use super::*;

mod form;
mod live;
mod table;
mod validity;

impl DomHost {
    pub fn collect_matching_elements(
        &self,
        root: DomHandle,
        include_root: bool,
        mut predicate: impl FnMut(DomHandle) -> bool,
    ) -> Vec<DomHandle> {
        self.dom
            .collect_matching_elements(root, include_root, |_, handle| predicate(handle))
    }

    pub fn child_element_nodes(&self, root: DomHandle) -> Vec<DomHandle> {
        self.dom.child_element_nodes(root)
    }

    pub fn is_html_element_named(&self, handle: DomHandle, local_name: &str) -> bool {
        self.node(handle)
            .is_some_and(|node| node.is_html_element_named(local_name))
    }

    pub fn is_script_element(&self, handle: DomHandle) -> bool {
        self.node(handle).is_some_and(Node::is_script_element)
    }
}
