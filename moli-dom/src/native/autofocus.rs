use super::{DomHost, NativeDom, NativeNodeId, Node};

impl NativeDom {
    pub(super) fn sync_autofocus_attribute(&mut self, handle: NativeNodeId) {
        let Some(node) = self.node(handle) else {
            return;
        };
        let Some(document) = autofocus_document(node) else {
            return;
        };
        let register = has_autofocus(node);
        self.update_autofocus_candidate(document, handle, register);
    }

    pub(super) fn set_node_tree_scope(
        &mut self,
        handle: NativeNodeId,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
    ) {
        let Some(node) = self.node_mut(handle) else {
            return;
        };
        let before = autofocus_document(node);
        node.set_tree_scope(owner_document, connected, in_document_tree);
        let after = autofocus_document(node);
        if before != after && has_autofocus(node) {
            if let Some(document) = before {
                self.update_autofocus_candidate(document, handle, false);
            }
            if let Some(document) = after {
                self.update_autofocus_candidate(document, handle, true);
            }
        }
    }

    fn update_autofocus_candidate(
        &mut self,
        document: NativeNodeId,
        handle: NativeNodeId,
        register: bool,
    ) {
        if let Some(document) = self
            .node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            if register {
                document.register_autofocus_candidate(handle);
            } else {
                document.unregister_autofocus_candidate(handle);
            }
        }
    }
}

fn autofocus_document(node: &Node) -> Option<NativeNodeId> {
    (node.is_connected() && node.flags().in_document_tree())
        .then(|| node.owner_document())
        .flatten()
}

fn has_autofocus(node: &Node) -> bool {
    node.as_element()
        .is_some_and(|element| element.has_attribute_ns("", "autofocus"))
}

impl DomHost {
    /// Live candidates in connection order for the Document's autofocus flush.
    pub fn autofocus_candidates(
        &self,
        document: NativeNodeId,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        self.node(document)
            .and_then(Node::as_document)
            .into_iter()
            .flat_map(|document| document.autofocus_candidates().iter().copied())
            .filter(move |&handle| self.root_node_handle(handle) == Some(document))
    }

    /// Navigation focus reset uses the Document's current tree order.
    pub fn autofocus_candidates_in_document_order(
        &self,
        document: NativeNodeId,
    ) -> Vec<NativeNodeId> {
        let mut candidates: Vec<_> = self.autofocus_candidates(document).collect();
        candidates.sort_by(|&left, &right| self.compare_handles_in_document_order(left, right));
        candidates
    }

    pub fn autofocus_processed(&self, document: NativeNodeId) -> bool {
        self.node(document)
            .and_then(Node::as_document)
            .is_some_and(|document| document.autofocus_processed())
    }

    pub fn mark_autofocus_processed(&mut self, document: NativeNodeId) {
        if let Some(document) = self
            .node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.mark_autofocus_processed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Attribute;

    #[test]
    fn autofocus_candidates_follow_registration_and_document_lifetimes() {
        let url = url::Url::parse("https://autofocus.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        let document = host.document_handle();
        let container = host.create_element("div");
        let first = host.create_element("button");
        let second = host.create_element("button");
        let late = host.create_element("button");
        assert!(host.append_child(document, container));
        assert!(host.set_attribute(first, "autofocus", ""));
        assert!(host.set_attribute(second, "autofocus", ""));
        assert!(host.autofocus_candidates(document).next().is_none());
        assert!(host.append_child(container, first));
        assert!(host.insert_before(container, second, Some(first)));
        assert!(host.append_child(container, late));
        host.add_attrs_if_missing_for_parser(
            late,
            vec![Attribute::new(
                "autofocus".to_owned(),
                String::new(),
                None,
                String::new(),
            )],
        );
        assert_eq!(
            host.autofocus_candidates(document).collect::<Vec<_>>(),
            [first, second, late]
        );
        assert_eq!(
            host.autofocus_candidates_in_document_order(document),
            [second, first, late]
        );

        assert!(host.set_attribute_ns(first, Some("urn:other"), Some("other"), "autofocus", ""));
        assert!(host.remove_attribute_ns(first, None, "autofocus"));
        assert!(host.remove_child(container, late));
        assert_eq!(
            host.autofocus_candidates(document).collect::<Vec<_>>(),
            [second]
        );

        let other = host.create_detached_html_document();
        host.mark_subtree_connected_preserving_owner_document(other);
        assert!(host.append_child(other, second));
        assert!(host.autofocus_candidates(document).next().is_none());
        assert_eq!(
            host.autofocus_candidates(other).collect::<Vec<_>>(),
            [second]
        );

        host.mark_autofocus_processed(document);
        assert!(host.autofocus_processed(document));
        assert!(!host.autofocus_processed(other));
        host.clear_document_contents();
        assert!(!host.autofocus_processed(document));
    }
}
