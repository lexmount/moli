use super::{DomHandle, DomHost};
use crate::native::NodeRef;

struct ShadowIncludingSubtree<'a> {
    host: &'a DomHost,
    root: DomHandle,
    next: Option<NodeRef<'a>>,
}

impl<'a> ShadowIncludingSubtree<'a> {
    fn following(&self, mut current: NodeRef<'a>) -> Option<NodeRef<'a>> {
        if let Some(shadow) = self.host.shadow_root_handle(current.id()) {
            return self.host.dom().node_ref(shadow);
        }
        if let Some(child) = current.first_child() {
            return Some(child);
        }
        while current.id() != self.root {
            if let Some(host) = self.host.shadow_root_host(current.id()) {
                // Shadow roots have no ordinary parent/sibling links. Return
                // to the host once, then continue along its light tree.
                current = self.host.dom().node_ref(host)?;
                if let Some(child) = current.first_child() {
                    return Some(child);
                }
            } else {
                if let Some(sibling) = current.next_sibling() {
                    return Some(sibling);
                }
                current = current.parent()?;
            }
        }
        None
    }
}

impl Iterator for ShadowIncludingSubtree<'_> {
    type Item = DomHandle;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next?;
        self.next = self.following(current);
        Some(current.id())
    }
}

impl std::iter::FusedIterator for ShadowIncludingSubtree<'_> {}

impl DomHost {
    /// The author scope used for fragment ID lookup.
    pub fn author_tree_scope(&self, node: DomHandle) -> Option<DomHandle> {
        if let Some(root) = self.containing_shadow_root(node) {
            return self.author_shadow_root_host(root).map(|_| root);
        }
        self.owner_document_handle(node)
    }

    /// ID keys contributed by a subtree in its old or new outer scope.
    /// Shadow roots within the subtree keep their own scopes on a move.
    pub fn visit_subtree_id_bindings(
        &self,
        root: DomHandle,
        outer_scope: DomHandle,
        mut visit: impl FnMut(DomHandle, &str),
    ) {
        let mut stack = vec![(root, outer_scope)];
        while let Some((node, scope)) = stack.pop() {
            if let Some(id) = self.element(node).and_then(|element| element.id()) {
                visit(scope, id);
            }
            if let Some(shadow) = self.author_shadow_root_handle(node) {
                stack.push((shadow, shadow));
            }
            stack.extend(self.child_handles(node).map(|child| (child, scope)));
        }
    }

    /// Iterate a subtree in shadow-including tree order, including its root.
    /// Shadow trees precede light children; template contents are separate trees.
    /// Parent links bound traversal without recursion or an allocated worklist.
    pub fn shadow_including_subtree(
        &self,
        root: DomHandle,
    ) -> impl std::iter::FusedIterator<Item = DomHandle> + '_ {
        ShadowIncludingSubtree {
            host: self,
            root,
            next: self.dom().node_ref(root),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::NativeDom;

    fn host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://subtree.test/").unwrap(),
        ))
    }

    #[test]
    fn shadow_including_subtree_orders_nested_shadows_and_stays_within_root() {
        let mut host = host();
        let parent = host.create_element("div");
        let root = host.create_element("div");
        let outside = host.create_element("p");
        assert!(host.append_child(parent, root));
        assert!(host.append_child(parent, outside));
        let shadow = host.attach_shadow_root(root, "open").unwrap();
        let shadow_child = host.create_element("div");
        let shadow_tail = host.create_text_node("shadow tail");
        assert!(host.append_child(shadow, shadow_child));
        assert!(host.append_child(shadow, shadow_tail));
        let nested_shadow = host.attach_shadow_root(shadow_child, "closed").unwrap();
        let nested_leaf = host.create_text_node("nested");
        assert!(host.append_child(nested_shadow, nested_leaf));
        let inner_light = host.create_element("span");
        assert!(host.append_child(shadow_child, inner_light));
        let light = host.create_element("span");
        let light_tail = host.create_text_node("light tail");
        assert!(host.append_child(root, light));
        assert!(host.append_child(root, light_tail));
        assert_eq!(
            host.shadow_including_subtree(root).collect::<Vec<_>>(),
            [
                root,
                shadow,
                shadow_child,
                nested_shadow,
                nested_leaf,
                inner_light,
                shadow_tail,
                light,
                light_tail,
            ]
        );
        assert_eq!(
            host.shadow_including_subtree(shadow).collect::<Vec<_>>(),
            [
                shadow,
                shadow_child,
                nested_shadow,
                nested_leaf,
                inner_light,
                shadow_tail
            ]
        );
        assert_eq!(
            host.shadow_including_subtree(shadow_child)
                .collect::<Vec<_>>(),
            [shadow_child, nested_shadow, nested_leaf, inner_light]
        );
    }

    #[test]
    fn shadow_including_subtree_keeps_template_contents_separate_and_fuses() {
        let mut host = host();
        let template = host.create_element("template");
        let contents = host.parser_template_contents_handle(template).unwrap();
        let hidden = host.create_element("p");
        let light = host.create_element("span");
        assert!(host.append_child(contents, hidden));
        assert!(host.append_child(template, light));
        assert_eq!(
            host.shadow_including_subtree(template).collect::<Vec<_>>(),
            [template, light]
        );
        {
            let mut subtree = host.shadow_including_subtree(contents);
            assert_eq!(subtree.next(), Some(contents));
            assert_eq!(subtree.next(), Some(hidden));
            assert_eq!(subtree.next(), None);
            assert_eq!(subtree.next(), None);
        }

        let root = host.create_element("div");
        let shadow = host.attach_shadow_root(root, "open").unwrap();
        assert_eq!(
            host.shadow_including_subtree(root).collect::<Vec<_>>(),
            [root, shadow]
        );
    }
}
