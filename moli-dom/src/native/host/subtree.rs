use super::{DomHandle, DomHost};
use crate::native::NodeRef;

struct ShadowIncludingSubtree<'a> {
    shadows: Option<&'a DomHost>,
    root: NodeRef<'a>,
    next: Option<NodeRef<'a>>,
}

impl<'a> ShadowIncludingSubtree<'a> {
    fn following(&self, mut current: NodeRef<'a>) -> Option<NodeRef<'a>> {
        if let Some(host) = self.shadows
            && current.is_element()
            && let Some(shadow) = host.shadow_root_handle(current.id())
        {
            return host.dom().node_ref(shadow);
        }
        if let Some(child) = current.first_child() {
            return Some(child);
        }
        while !current.same_node(self.root) {
            if let Some(tree) = self.shadows
                && current.data().is_document_fragment()
                && let Some(host) = tree.shadow_root_host(current.id())
            {
                // Shadow roots have no ordinary parent/sibling links. Return
                // to the host once, then continue along its light tree.
                current = tree.dom().node_ref(host)?;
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

impl<'a> Iterator for ShadowIncludingSubtree<'a> {
    type Item = NodeRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next?;
        self.next = self.following(current);
        Some(current)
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
        let Some(root) = self.dom().node_ref(root) else {
            return;
        };
        let mut stack = vec![(root, outer_scope)];
        while let Some((node, scope)) = stack.pop() {
            if let Some(element) = node.data().as_element() {
                if let Some(id) = element.id() {
                    visit(scope, id);
                }
                if let Some(shadow) = self.author_shadow_root_handle(node.id())
                    && let Some(root) = self.dom().node_ref(shadow)
                {
                    stack.push((root, shadow));
                }
            }
            stack.extend(
                node.children()
                    .filter(|child| child.can_have_children())
                    .map(|child| (child, scope)),
            );
        }
    }

    /// Iterate a subtree in shadow-including tree order, including its root.
    /// Shadow trees precede light children; template contents are separate trees.
    /// Parent links bound traversal without recursion or an allocated worklist.
    pub fn shadow_including_subtree(
        &self,
        root: DomHandle,
    ) -> impl std::iter::FusedIterator<Item = DomHandle> + '_ {
        self.shadow_including_subtree_refs(root).map(NodeRef::id)
    }

    /// Borrow nodes in the same preorder, without resolving each ID again.
    /// The root is included. Shadow trees precede their host's light children.
    pub fn shadow_including_subtree_refs(
        &self,
        root: DomHandle,
    ) -> impl std::iter::FusedIterator<Item = NodeRef<'_>> + '_ {
        let shadows = self.has_shadow_roots().then_some(self);
        self.dom()
            .node_ref(root)
            .into_iter()
            .flat_map(move |root| ShadowIncludingSubtree {
                shadows,
                root,
                next: Some(root),
            })
    }

    /// Visit roots in caller order and each light tree in preorder, with
    /// siblings visited from last to first. Do not cross fragment hosts.
    pub fn light_subtrees_last_child_first<'a>(
        &'a self,
        roots: &'a [DomHandle],
    ) -> impl Iterator<Item = NodeRef<'a>> + 'a {
        self.subtrees_last_child_first(roots, |_| None)
            .map(|(node, _)| node)
    }

    /// Like a light-tree walk, but visit each shadow tree after its host's
    /// light children. Template contents are not part of the shadow tree.
    pub fn shadow_including_subtrees_last_child_first<'a>(
        &'a self,
        roots: &'a [DomHandle],
    ) -> impl Iterator<Item = NodeRef<'a>> + 'a {
        let shadows = self.has_shadow_roots().then_some(self);
        self.subtrees_last_child_first(roots, move |node| {
            let host = shadows?;
            node.data().as_element()?;
            host.shadow_root_handle(node.id())
        })
        .map(|(node, _)| node)
    }

    /// Template contents can contain shadow hosts, but must not contribute
    /// candidates to the enclosing tree. The flag is true in the light tree.
    pub(super) fn insertion_subtrees_last_child_first<'a>(
        &'a self,
        roots: &'a [DomHandle],
    ) -> impl Iterator<Item = (NodeRef<'a>, bool)> + 'a {
        self.subtrees_last_child_first(roots, move |node| {
            node.data().as_element()?.template_contents()?;
            self.dom().template_contents_fragment(node.id())
        })
    }

    // Walk a stable, borrowed tree. Parent and fragment-host links replace
    // the pending sibling stack. Enter each associated fragment only after
    // finishing all light children and return directly to the host's sibling.
    fn subtrees_last_child_first<'a>(
        &'a self,
        roots: &'a [DomHandle],
        associated: impl Fn(NodeRef<'a>) -> Option<DomHandle> + Copy + 'a,
    ) -> impl Iterator<Item = (NodeRef<'a>, bool)> + 'a {
        self.dom()
            .root_refs(roots)
            .flat_map(move |root| {
                std::iter::successors(Some((root, 0usize)), move |&(mut node, mut depth)| {
                    if node.can_have_children()
                        && let Some(child) = node.last_child()
                    {
                        return Some((child, depth));
                    }
                    loop {
                        if let Some(fragment) =
                            associated(node).and_then(|id| self.dom().node_ref(id))
                        {
                            return Some((fragment, depth + 1));
                        }
                        if node.same_node(root) {
                            return None;
                        }
                        if depth != 0
                            && let Some(fragment) = node.data().as_document_fragment()
                        {
                            node = self.dom().node_ref(fragment.host()?)?;
                            depth -= 1;
                            if node.same_node(root) {
                                return None;
                            }
                        }
                        if let Some(sibling) = node.previous_sibling() {
                            return Some((sibling, depth));
                        }
                        node = node.parent()?;
                    }
                })
            })
            .map(|(node, depth)| (node, depth == 0))
    }

    /// Visit a batch of roots in caller order. The roots of an insertion can
    /// have moved independently since the batch was recorded. Check their
    /// current connectivity before following any child or shadow links.
    pub(super) fn connected_subtrees<'a>(
        &'a self,
        roots: &'a [DomHandle],
    ) -> impl Iterator<Item = NodeRef<'a>> + 'a {
        let shadows = self.has_shadow_roots().then_some(self);
        self.dom()
            .root_refs(roots)
            .filter(|root| root.value().is_connected())
            .flat_map(move |root| ShadowIncludingSubtree {
                shadows,
                root,
                next: Some(root),
            })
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
    fn borrowed_positions_distinguish_shared_snapshot_pages_and_stop_at_the_root() {
        let mut host = host();
        let parent = host.create_element("div");
        let root = host.create_element("section");
        let child = host.create_text_node("inside");
        let outside = host.create_text_node("outside");
        assert!(host.append_child(parent, root));
        assert!(host.append_child(root, child));
        assert!(host.append_child(parent, outside));
        let snapshot = host.dom().clone();
        let boundary = host.dom().node_ref(root).unwrap();
        assert!(boundary.same_node(boundary.first_child().unwrap().parent().unwrap()));
        assert!(!boundary.same_node(snapshot.node_ref(root).unwrap()));
        assert!(!boundary.same_node(boundary.next_sibling().unwrap()));
        assert!(boundary.descendants().map(NodeRef::id).eq([child]));
        assert!(host.shadow_including_subtree(root).eq([root, child]));
        assert!(
            host.shadow_including_subtree(DomHandle::new(snapshot.len()))
                .next()
                .is_none()
        );
    }

    #[test]
    fn last_child_first_walks_stop_at_each_root_and_defer_associated_trees() {
        let mut host = host();
        let parent = host.create_element("div");
        let outside = host.create_element("mark");
        let root = host.create_element("section");
        let first = host.create_text_node("first");
        let last = host.create_element("div");
        let template = host.create_element("template");
        let light = host.create_text_node("light");
        let contents = host.dom().template_contents_fragment(template).unwrap();
        let nested = host.create_element("template");
        let inert = host.create_element("div");
        assert!(host.append_child(parent, outside));
        assert!(host.append_child(parent, root));
        assert!(host.append_child(root, first));
        assert!(host.append_child(root, last));
        assert!(host.append_child(last, template));
        assert!(host.append_child(template, light));
        assert!(host.append_child(contents, nested));
        let inner = host.dom().template_contents_fragment(nested).unwrap();
        assert!(host.append_child(inner, inert));
        let shadow = host.attach_shadow_root(root, "open").unwrap();
        let closed = host.attach_shadow_root(last, "closed").unwrap();
        let deep = host.create_element("div");
        assert!(host.append_child(closed, deep));
        let deep_shadow = host.attach_shadow_root(deep, "open").unwrap();
        host.attach_shadow_root(inert, "closed").unwrap();

        assert!(
            host.light_subtrees_last_child_first(&[root, outside])
                .map(NodeRef::id)
                .eq([root, last, template, light, first, outside])
        );
        assert!(
            host.shadow_including_subtrees_last_child_first(&[root])
                .map(NodeRef::id)
                .eq([
                    root,
                    last,
                    template,
                    light,
                    closed,
                    deep,
                    deep_shadow,
                    first,
                    shadow
                ])
        );
        // Starting at a fragment must never return to its host.
        assert!(
            host.shadow_including_subtrees_last_child_first(&[closed])
                .map(NodeRef::id)
                .eq([closed, deep, deep_shadow])
        );
        assert!(
            host.insertion_subtrees_last_child_first(&[root])
                .map(|(node, light)| (node.id(), light))
                .eq([
                    (root, true),
                    (last, true),
                    (template, true),
                    (light, true),
                    (contents, false),
                    (nested, false),
                    (inner, false),
                    (inert, false),
                    (first, true)
                ])
        );
        assert!(
            host.insertion_subtrees_last_child_first(&[contents])
                .map(|(node, light)| (node.id(), light))
                .eq([
                    (contents, true),
                    (nested, true),
                    (inner, false),
                    (inert, false)
                ])
        );
        assert_eq!(
            host.record_inserted_subtree_candidates_in_subtrees(
                &[root],
                &mut crate::native::DomMutationEffects::default()
            ),
            [root, last, inert]
        );
    }

    #[test]
    fn last_child_first_walks_do_not_follow_redirected_parser_templates() {
        let mut host = host();
        let element = host.create_element("div");
        let shadow = host.attach_shadow_root(element, "open").unwrap();
        let template = host.create_element("template");
        // The declarative shadow parser can redirect a template's contents
        // slot to a ShadowRoot owned by a different element.
        host.node_mut(template)
            .unwrap()
            .data_mut()
            .as_element_mut()
            .unwrap()
            .set_template_contents(Some(shadow));
        assert!(
            host.insertion_subtrees_last_child_first(&[template])
                .map(|(node, _)| node.id())
                .eq([template])
        );
    }

    #[test]
    fn last_child_first_walks_handle_deep_and_wide_light_trees() {
        let mut host = host();
        let root = host.create_element("div");
        let mut node = root;
        let mut path = vec![root];
        let mut pending = Vec::new();
        // Wire unexposed nodes without running insertion followups at every depth.
        for _ in 0..4096 {
            let text = host.create_text_node("left");
            let child = host.create_element("b");
            host.dom.link_child_before(node, text, None);
            host.dom.link_child_before(node, child, None);
            pending.push(text);
            path.push(child);
            node = child;
        }
        for _ in 0..512 {
            let child = host.create_element("i");
            host.dom.link_child_before(node, child, None);
            pending.push(child);
        }
        path.extend(pending.into_iter().rev());
        assert!(
            host.light_subtrees_last_child_first(&[root])
                .map(NodeRef::id)
                .eq(path.iter().copied())
        );
        assert!(
            host.shadow_including_subtrees_last_child_first(&[root])
                .map(NodeRef::id)
                .eq(path.iter().copied())
        );
        assert!(
            host.insertion_subtrees_last_child_first(&[root])
                .map(|(node, _)| node.id())
                .eq(path)
        );
    }

    #[test]
    fn fragment_script_state_stays_in_light_tree_and_discovery_visits_shadows_first() {
        let mut host = host();
        let root = host.create_element("div");
        let shadow = host.attach_shadow_root(root, "closed").unwrap();
        let shadow_script = host.create_element("script");
        let light_script = host.create_element("script");
        let fragment = host.create_document_fragment();
        assert!(host.append_child(shadow, shadow_script));
        assert!(host.append_child(fragment, light_script));
        assert!(host.append_child(root, fragment));
        assert_eq!(
            host.script_handles_in_subtree(root),
            [shadow_script, light_script]
        );
        assert!(host.connected_script_handles(root).is_empty());

        host.set_subtree_script_already_started(root, true);
        assert!(host.element(light_script).unwrap().script_already_started());
        assert!(
            !host
                .element(shadow_script)
                .unwrap()
                .script_already_started()
        );
        assert!(host.append_child(host.document_handle(), root));
        assert_eq!(
            host.connected_script_handles(root),
            [shadow_script, light_script]
        );
    }

    #[test]
    fn queued_script_roots_follow_current_connectivity_and_preserve_batch_order() {
        let mut host = host();
        let parent = host.create_element("div");
        assert!(host.append_child(host.document_handle(), parent));
        let roots = std::array::from_fn::<_, 4, _>(|_| host.create_element("div"));
        let scripts = roots.map(|root| {
            let script = host.create_element("script");
            assert!(host.append_child(root, script));
            assert!(host.append_child(parent, root));
            script
        });
        let shadow = host.attach_shadow_root(roots[0], "open").unwrap();
        let shadow_script = host.create_element("script");
        assert!(host.append_child(shadow, shadow_script));

        // A callback removed one root and reordered its former siblings
        // between recording the roots and planning script preparation.
        assert!(host.remove_child(parent, roots[1]));
        assert!(host.append_child(parent, roots[2]));
        assert_eq!(
            host.connected_scripts_in_subtrees(&roots)
                .collect::<Vec<_>>(),
            [shadow_script, scripts[0], scripts[2], scripts[3]]
        );
        assert!(host.append_child(parent, roots[1]));
        assert_eq!(
            host.connected_scripts_in_subtrees(&roots)
                .collect::<Vec<_>>(),
            [
                shadow_script,
                scripts[0],
                scripts[1],
                scripts[2],
                scripts[3]
            ]
        );
    }

    #[test]
    fn fragment_roots_share_the_target_tree_scope_and_keep_slot_changes() {
        let mut host = host();
        let parent = host.create_element("div");
        assert!(host.append_child(host.document_handle(), parent));
        let light = host.create_element("span");
        assert!(host.append_child(parent, light));
        let shadow = host.attach_shadow_root(parent, "open").unwrap();
        let nested = host.create_element("section");
        assert!(host.append_child(shadow, nested));

        let fragment = host.create_document_fragment();
        let slot = host.create_element("slot");
        let sibling = host.create_element("i");
        assert!(host.append_child(fragment, slot));
        assert!(host.append_child(fragment, sibling));
        let effects = host.append_child_effects(nested, fragment);
        assert!(effects.slots().changed_slots().contains(&slot));
        assert_eq!(
            host.assigned_nodes_for_slot_with_options(slot, false),
            [light]
        );
        for node in [slot, sibling] {
            assert_eq!(host.containing_shadow_root(node), Some(shadow));
            assert!(host.is_connected(node));
            assert!(!host.node(node).unwrap().flags().in_document_tree());
        }

        assert!(host.append_child(fragment, slot));
        assert!(host.append_child(fragment, sibling));
        assert!(host.append_child(parent, fragment));
        assert!(
            host.assigned_nodes_for_slot_with_options(slot, false)
                .is_empty()
        );
        for node in [slot, sibling] {
            assert_eq!(host.containing_shadow_root(node), None);
            assert!(host.node(node).unwrap().flags().in_document_tree());
        }
    }

    #[test]
    fn detached_fragment_still_registers_styles_in_a_shadow_tree_and_adopts_descendants() {
        let mut host = host();
        let root = host.create_element("div");
        let shadow = host.attach_shadow_root(root, "open").unwrap();
        let fragment = host.create_document_fragment();
        let style = host.create_element("style");
        assert!(host.append_child(fragment, style));
        assert!(host.append_child(shadow, fragment));
        assert_eq!(
            host.stylesheet_candidate_handles_for_tree_scope(shadow)
                .as_slice(),
            [style]
        );

        let other = host.create_detached_html_document();
        let target = host.create_document_fragment_for_document(other);
        let row = host.create_element("li");
        let text = host.create_text_node("item");
        assert!(host.append_child(row, text));
        assert!(host.append_child(fragment, row));
        assert!(host.append_child(target, fragment));
        assert_eq!(host.owner_document_handle(row), Some(other));
        assert_eq!(host.owner_document_handle(text), Some(other));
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
