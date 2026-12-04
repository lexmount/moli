use std::sync::Arc;

use super::{
    DomHandle, DomHost, MutationScope, Node, ShadowRootInit, ShadowRootKind, ShadowRootState,
    SvgUseInstance,
};

impl DomHost {
    pub fn has_svg_use_candidates(&self) -> bool {
        self.svg_use_candidates
            .borrow()
            .as_ref()
            .is_some_and(|handles| !handles.is_empty())
    }

    pub fn svg_use_candidate_handles(&self) -> Vec<DomHandle> {
        self.svg_use_candidates
            .borrow()
            .iter()
            .flat_map(|handles| handles.iter().copied())
            .filter(|&handle| {
                self.node(handle).is_some() && !self.is_svg_use_instance_member(handle)
            })
            .collect()
    }

    /// Create the private tree for one resolved SVG reference. Reusing the
    /// same binding preserves the instance identities. The caller retires an
    /// old binding before switching sources so it can also release its state.
    pub fn create_svg_use_instance_root(
        &mut self,
        host: DomHandle,
        source: DomHandle,
    ) -> Option<DomHandle> {
        let host_node = self.node(host)?;
        if !host_node.as_element()?.is_svg_element("use") || host == source {
            return None;
        }
        let document = host_node.owner_document()?;
        let source_document = self.node(source)?.owner_document()?;
        self.svg_element(source)?;
        if let Some(root) = self.shadow_root_handle(host) {
            let ShadowRootKind::SvgUse(instance) = self.shadow_root_kind(root)? else {
                return None;
            };
            return (instance.source_document == source_document && instance.source_root == source)
                .then_some(root);
        }

        let mut source_by_instance = Default::default();
        let Some(cloned_source) =
            self.clone_svg_use_subtree(document, source, &mut source_by_instance)
        else {
            self.dom
                .retire_private_nodes(&source_by_instance.into_keys().collect::<Vec<_>>());
            return None;
        };
        let root = self.create_document_fragment_for_document(document);
        assert!(
            self.dom.append_child(root, cloned_source),
            "a new instance root can hold its cloned subtree"
        );
        let mut init = ShadowRootInit::new("closed");
        init.set_null_custom_element_registry(true);
        self.bind_shadow_root(
            host,
            ShadowRootState {
                handle: root,
                init,
                kind: ShadowRootKind::SvgUse(Arc::new(SvgUseInstance {
                    source_document,
                    source_root: source,
                    source_by_instance,
                })),
                declarative: false,
                available_to_element_internals: false,
            },
        );
        self.record_mutation(MutationScope::QueryState, [document]);
        Some(root)
    }

    pub fn svg_use_instance(&self, host: DomHandle) -> Option<(DomHandle, Arc<SvgUseInstance>)> {
        let roots = self.shadow_roots_by_host.borrow();
        let state = roots.get(&host)?;
        let ShadowRootKind::SvgUse(instance) = &state.kind else {
            return None;
        };
        Some((state.handle, instance.clone()))
    }

    pub fn is_svg_use_instance_member(&self, handle: DomHandle) -> bool {
        self.containing_shadow_root(handle)
            .and_then(|root| self.shadow_root_kind(root))
            .is_some_and(|kind| !kind.is_author())
    }

    /// Synchronize values while the source and instance have the same topology.
    /// Structural changes require a new binding with a new correspondence map.
    pub fn synchronize_svg_use_instance(&mut self, host: DomHandle) -> Option<Vec<DomHandle>> {
        let (_, binding) = self.svg_use_instance(host)?;
        for (&instance, &source) in &binding.source_by_instance {
            let source_node = self.node(source)?;
            let instance_node = self.node(instance)?;
            if source_node.node_type() != instance_node.node_type()
                || !self.child_handles(source).map(Some).eq(self
                    .child_handles(instance)
                    .map(|child| binding.source_for_node(child)))
            {
                return None;
            }
        }

        let mut changed = Vec::new();
        for (&instance, &source) in &binding.source_by_instance {
            let source_node = self.node(source)?;
            let instance_node = self.node(instance)?;
            if let (Some(source_element), Some(instance_element)) =
                (source_node.as_element(), instance_node.as_element())
            {
                let source_attributes = source_element.attributes();
                let instance_attributes = instance_element.attributes();
                if source_attributes
                    .iter()
                    .map(attribute_identity)
                    .eq(instance_attributes.iter().map(attribute_identity))
                {
                    continue;
                }
                let source_attributes = source_attributes.to_vec();
                let removed_attributes = instance_attributes
                    .iter()
                    .filter(|attribute| {
                        source_element
                            .attribute_ns(attribute.namespace(), attribute.local_name())
                            .is_none()
                    })
                    .map(|attribute| {
                        (
                            attribute.namespace().to_owned(),
                            attribute.local_name().to_owned(),
                        )
                    })
                    .collect::<Vec<_>>();
                let instance_element = self.dom.node_mut(instance)?.data_mut().as_element_mut()?;
                for (namespace, local_name) in removed_attributes {
                    instance_element.remove_attribute_ns(&namespace, &local_name);
                }
                for attribute in source_attributes {
                    instance_element.set_attribute_ns(
                        attribute.local_name().to_owned(),
                        attribute.namespace().to_owned(),
                        attribute.prefix().map(str::to_owned),
                        attribute.value().to_owned(),
                    );
                }
                changed.push(instance);
            } else if source_node.data_value() != instance_node.data_value() {
                let data = source_node.data().clone();
                *self.dom.node_mut(instance)?.data_mut() = data;
                changed.push(instance);
            }
        }
        if !changed.is_empty() {
            self.record_mutation(MutationScope::QueryState, [host]);
        }
        Some(changed)
    }

    /// Remove one private tree, including any nested instance bindings. The
    /// returned identities let the renderer release its style and task data.
    pub fn retire_svg_use_instance_root(&mut self, host: DomHandle) -> Vec<DomHandle> {
        let document = self.node(host).and_then(Node::owner_document);
        let mut pending = vec![host];
        let mut retired = Vec::new();
        while let Some(host) = pending.pop() {
            let Some((root, instance)) = self.svg_use_instance(host) else {
                continue;
            };
            self.shadow_roots_by_host.borrow_mut().remove(&host);
            self.shadow_hosts_by_root.borrow_mut().remove(&root);
            retired.push(root);
            retired.extend(instance.source_by_instance.keys().copied());
            pending.extend(instance.source_by_instance.keys().copied());
        }
        if !retired.is_empty() {
            {
                let mut index = self.element_query_index.borrow_mut();
                if index.has_materialized_index() {
                    for &handle in &retired {
                        if let Some(element) = self.element(handle) {
                            index.forget_materialized(handle, element);
                        }
                    }
                }
            }
            if let Some(candidates) = self.svg_use_candidates.borrow_mut().as_mut() {
                for handle in &retired {
                    candidates.swap_remove(handle);
                }
            }
            self.dom.retire_private_nodes(&retired);
            self.record_shadow_root_binding_mutation();
            if let Some(document) = document {
                self.record_document_tree_scope_mutation(document);
            }
            self.record_mutation(MutationScope::QueryState, document);
        }
        retired
    }
}

fn attribute_identity(attribute: &crate::native::Attribute) -> (&str, &str, Option<&str>, &str) {
    (
        attribute.namespace(),
        attribute.local_name(),
        attribute.prefix(),
        attribute.value(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{NativeDom, ShadowRootInclusion, ShadowRootMarkupProfile};

    fn new_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/page").unwrap(),
        ))
    }

    fn create_svg(host: &mut DomHost, name: &str) -> DomHandle {
        host.create_element_ns(Some(moli_svg::SVG_NAMESPACE), name)
            .unwrap()
    }

    #[test]
    fn svg_use_instance_snapshots_preserve_source_identity_and_hide_private_nodes() {
        let mut host = new_host();
        let active_document = host.dom().document_node_id();
        let svg = create_svg(&mut host, "svg");
        let use_element = create_svg(&mut host, "use");
        assert!(host.append_child(active_document, svg));
        assert!(host.append_child(svg, use_element));
        assert_eq!(host.attach_shadow_root(use_element, "open"), None);

        let source_document =
            host.create_document(url::Url::parse("https://example.test/sprite.svg").unwrap());
        let source = create_svg(&mut host, "symbol");
        let text = host.create_text_node("label");
        assert!(host.set_attribute(source, "id", "tile"));
        assert!(host.append_child(source_document, source));
        assert!(host.append_child(source, text));

        let root = host
            .create_svg_use_instance_root(use_element, source)
            .unwrap();
        assert_eq!(
            host.create_svg_use_instance_root(use_element, source),
            Some(root)
        );
        let (_, binding) = host.svg_use_instance(use_element).unwrap();
        let clone = host.first_child(root).unwrap();
        let clone_text = host.first_child(clone).unwrap();
        assert_ne!(clone, source);
        assert_ne!(clone_text, text);
        assert_eq!(binding.source_document(), source_document);
        assert_eq!(binding.source_root(), source);
        assert_eq!(binding.source_for_node(clone), Some(source));
        assert_eq!(binding.source_for_node(clone_text), Some(text));
        assert_eq!(
            host.node(clone).unwrap().owner_document(),
            Some(active_document)
        );
        assert!(host.is_connected(clone_text));
        assert_eq!(host.element_handle_by_id("tile"), None);
        assert_eq!(host.first_child(use_element), None);
        assert!(!host.set_shadow_root_available_to_element_internals(root, true));
        assert_eq!(
            host.get_html(use_element, &|_| true, true, &[root])
                .as_deref(),
            Some("")
        );
        assert!(
            !host
                .outer_html_with_shadow_roots(
                    svg,
                    &|_| true,
                    ShadowRootInclusion::AllAuthor,
                    ShadowRootMarkupProfile::Inspector,
                    None
                )
                .unwrap()
                .contains("tile")
        );
        let cloned_use = host.clone_node(use_element, true).unwrap();
        assert_eq!(host.shadow_root_handle(cloned_use), None);

        let snapshot = host.dom().clone();
        let shadow_bindings = host.snapshot_shadow_root_bindings();
        let retired = host.retire_svg_use_instance_root(use_element);
        assert_eq!(retired.len(), 3);
        assert!(retired.into_iter().all(|node| host.node(node).is_none()));
        assert_eq!(host.shadow_root_kind(root), None);
        assert!(host.node(text).is_some());

        let mut frozen = DomHost::from_dom(snapshot);
        frozen.restore_shadow_root_bindings(shadow_bindings);
        let (frozen_root, frozen_binding) = frozen.svg_use_instance(use_element).unwrap();
        assert_eq!(frozen_root, root);
        assert!(Arc::ptr_eq(&binding, &frozen_binding));
        assert_eq!(frozen_binding.source_for_node(clone_text), Some(text));
        assert_eq!(frozen.node(clone_text).unwrap().data_value(), Some("label"));
    }

    #[test]
    fn retiring_svg_use_releases_full_chunks_while_reserving_old_handles() {
        let mut host = new_host();
        let source = create_svg(&mut host, "g");
        let use_element = create_svg(&mut host, "use");
        for _ in 0..800 {
            let rect = create_svg(&mut host, "rect");
            assert!(host.append_child(source, rect));
        }
        let active_nodes = host.dom().nodes().len();
        let baseline = host.dom().nodes.chunks.iter().flatten().count();
        let mut prior = Vec::new();
        for _ in 0..4 {
            let root = host
                .create_svg_use_instance_root(use_element, source)
                .unwrap();
            assert!(
                prior
                    .iter()
                    .all(|&id| id != root && host.node(id).is_none())
            );
            prior.push(root);
            assert_eq!(host.retire_svg_use_instance_root(use_element).len(), 802);
            assert_eq!(host.dom().nodes().len(), active_nodes);
            assert_eq!(host.dom().nodes().rev().count(), active_nodes);
            assert!(host.dom().nodes.chunks.iter().flatten().count() <= baseline + 1);
        }
        assert!(host.dom().len() >= active_nodes + 4 * 802);
        assert!(host.dom().nodes.chunks.iter().any(Option::is_none));
    }
}
