use thin_vec::ThinVec;

use super::{Document, DomHost, NativeDom, NativeNodeId, Node};

impl NativeDom {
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
        if let Some(document) = autofocus_document(node)
            && before != Some(document)
            && has_autofocus(node)
        {
            self.enqueue_autofocus_candidate(document, handle);
        }
    }

    fn enqueue_autofocus_candidate(&mut self, document: NativeNodeId, handle: NativeNodeId) {
        if self
            .node(document)
            .and_then(Node::as_document)
            .is_none_or(Document::autofocus_processed)
        {
            return;
        }
        if let Some(document) = self
            .node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.enqueue_autofocus_candidate(handle);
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
    pub fn has_pending_autofocus(&self, document: NativeNodeId) -> bool {
        self.node(document)
            .and_then(Node::as_document)
            .is_some_and(Document::has_autofocus_candidates)
    }

    /// Removes the pending candidates in insertion order.
    pub fn take_autofocus_candidates(&mut self, document: NativeNodeId) -> ThinVec<NativeNodeId> {
        self.node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
            .map(Document::take_autofocus_candidates)
            .unwrap_or_default()
    }

    /// Finds live autofocus attributes in light-tree order for focus delegation.
    pub fn autofocus_descendants(
        &self,
        root: NativeNodeId,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        self.dom()
            .light_subtree_handles(root, false)
            .filter(|&handle| self.node(handle).is_some_and(has_autofocus))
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

    #[test]
    fn pending_autofocus_tracks_insertions_and_document_lifetimes() {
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
        assert!(host.append_child(container, late));
        assert!(host.set_attribute(late, "autofocus", ""));
        assert!(!host.has_pending_autofocus(document));

        assert!(host.append_child(container, first));
        assert!(host.insert_before(container, second, Some(first)));
        assert!(host.insert_before(container, first, Some(late)));
        assert!(host.remove_attribute(first, "autofocus"));
        assert_eq!(
            host.autofocus_descendants(document).collect::<Vec<_>>(),
            [late, second]
        );
        assert_eq!(&*host.take_autofocus_candidates(document), &[second, first]);
        assert!(!host.has_pending_autofocus(document));

        let other = host.create_detached_html_document();
        host.mark_subtree_connected_preserving_owner_document(other);
        assert!(host.append_child(other, second));
        assert!(!host.has_pending_autofocus(document));
        assert_eq!(&*host.take_autofocus_candidates(other), &[second]);

        host.mark_autofocus_processed(document);
        assert!(host.append_child(container, second));
        assert!(!host.has_pending_autofocus(document));
        host.clear_document_contents();
        assert!(host.append_child(document, container));
        assert_eq!(&*host.take_autofocus_candidates(document), &[late, second]);
    }
}
