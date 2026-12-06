use std::{collections::HashSet, sync::Arc};

use crate::native::document::SvgUseResourceDocument;

use super::{
    DomHandle, DomHost, MutationScope, Node, ShadowRootInit, ShadowRootKind, ShadowRootState,
    SvgUseInstance, types::SvgUseHostsBySource,
};

impl DomHost {
    /// Construct a resource Document in this arena. XML parsing is synchronous,
    /// so its entire allocation range belongs to the inert resource, including
    /// nodes the parser never inserted and any template contents.
    pub fn install_svg_use_resource_document(
        &mut self,
        url: url::Url,
        parse: impl FnOnce(&mut Self, DomHandle) -> Option<()>,
    ) -> Option<DomHandle> {
        let document = self.create_detached_xml_document_with_url(url);
        let parse_errors_before = self.dom.parse_errors.len();
        let parsed = parse(self, document).is_some();
        let well_formed = self.dom.parse_errors.len() == parse_errors_before;
        self.dom.parse_errors.truncate(parse_errors_before);
        let svg_root = self
            .dom
            .document_element_handle_for_document(document)
            .filter(|&root| {
                self.element(root)
                    .is_some_and(|root| root.is_svg_element("svg"))
            });
        let mut targets_by_id = std::collections::HashMap::new();
        if parsed
            && well_formed
            && let Some(root) = svg_root
        {
            let mut work = vec![root];
            while let Some(node) = work.pop() {
                if let Some(id) = self.element(node).and_then(|element| element.id()) {
                    targets_by_id.entry(id.to_owned()).or_insert(node);
                }
                work.extend(self.dom.child_ids_reversed(node));
            }
        }
        let allocations_end = self.dom.len();
        self.dom
            .node_mut(document)
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("an SVG resource has a Document node")
            .set_svg_use_resource(SvgUseResourceDocument {
                allocations_end,
                targets_by_id,
            });
        if parsed && well_formed && svg_root.is_some() {
            Some(document)
        } else {
            self.retire_svg_use_resource_document(document);
            None
        }
    }

    pub fn is_svg_use_resource_document(&self, document: DomHandle) -> bool {
        self.svg_use_resource_document(document).is_some()
    }

    fn svg_use_resource_document(&self, document: DomHandle) -> Option<&SvgUseResourceDocument> {
        self.node(document)?.as_document()?.svg_use_resource()
    }

    pub fn svg_use_resource_target(&self, document: DomHandle, id: &str) -> Option<DomHandle> {
        self.svg_use_resource_document(document)?
            .targets_by_id
            .get(id)
            .copied()
    }

    /// The caller first retires all consumers of this resource document.
    pub fn retire_svg_use_resource_document(&mut self, document: DomHandle) {
        let Some(resource) = self.svg_use_resource_document(document) else {
            return;
        };
        debug_assert!(!self.shadow_roots_by_host.borrow().values().any(|root| {
            matches!(&root.kind, ShadowRootKind::SvgUse(binding) if binding.source_document == document)
        }));
        let range = document.index()..resource.allocations_end;
        self.dom.retire_stylesheet_candidate_tree_scope(document);
        self.document_layout_versions.borrow_mut().remove(&document);
        self.document_tree_scope_versions
            .borrow_mut()
            .remove(&document);
        self.child_browsing_context_host_candidates
            .borrow_mut()
            .retain(|handle| !range.contains(&handle.index()));
        self.retire_private_nodes(&range.map(DomHandle::new).collect::<Vec<_>>());
    }

    pub fn svg_use_source_for_node(&self, node: DomHandle) -> Option<(DomHandle, DomHandle)> {
        if self.node(node)?.flags().in_document_tree() {
            return None;
        }
        let root = self.containing_shadow_root(node)?;
        let host = self.shadow_root_host(root)?;
        let states = self.shadow_roots_by_host.borrow();
        let ShadowRootKind::SvgUse(instance) = &states.get(&host)?.kind else {
            return None;
        };
        Some((instance.source_document(), instance.source_for_node(node)?))
    }

    pub fn svg_use_resource_source_for_node(
        &self,
        node: DomHandle,
    ) -> Option<(DomHandle, DomHandle)> {
        self.svg_use_source_for_node(node)
            .filter(|&(document, _)| self.is_svg_use_resource_document(document))
    }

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
                self.owner_document_handle(handle)
                    .is_some_and(|document| !self.is_svg_use_resource_document(document))
                    && !self.is_svg_use_instance_member(handle)
            })
            .collect()
    }

    /// Binding sources include nested instances. Reconcile them through the
    /// author use that owns the expansion and its budget.
    pub fn svg_use_hosts_affected_by_sources(&self, changes: &[DomHandle]) -> Vec<DomHandle> {
        if changes.is_empty() {
            return Vec::new();
        }
        let mut sources = self.svg_use_hosts_by_source.borrow_mut();
        let sources = sources.get_or_insert_with(|| {
            let mut sources = Box::<SvgUseHostsBySource>::default();
            for (&host, state) in self.shadow_roots_by_host.borrow().iter() {
                if let ShadowRootKind::SvgUse(instance) = &state.kind {
                    sources.entry(instance.source_root).or_default().push(host);
                }
            }
            sources
        });
        if sources.is_empty() {
            return Vec::new();
        }
        let mut visited = HashSet::new();
        let mut affected = HashSet::new();
        for &change in changes {
            let ancestors = std::iter::successors(Some(change), |&handle| {
                let node = self.node(handle)?;
                node.parent_node()
                    .or_else(|| node.as_document_fragment()?.host())
            });
            for source in ancestors.take_while(|&source| visited.insert(source)) {
                if let Some(hosts) = sources.get(&source) {
                    affected.extend(hosts.iter().map(|&host| self.svg_use_author_host(host)));
                }
            }
        }
        let mut affected = affected.into_iter().collect::<Vec<_>>();
        affected.sort_unstable_by_key(|host| host.index());
        affected
    }

    fn svg_use_author_host(&self, mut host: DomHandle) -> DomHandle {
        while let Some(root) = self.containing_shadow_root(host)
            && matches!(self.shadow_root_kind(root), Some(ShadowRootKind::SvgUse(_)))
            && let Some(parent) = self.shadow_root_host(root)
        {
            host = parent;
        }
        host
    }

    /// Create the private tree for one resolved SVG reference. Reusing the
    /// same binding preserves the instance identities. The caller retires an
    /// old binding before switching sources so it can also release its state.
    pub fn create_svg_use_instance_root(
        &mut self,
        host: DomHandle,
        source: DomHandle,
        node_limit: usize,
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
        let Some(cloned_source) = self.clone_svg_use_subtree(
            document,
            source,
            &mut source_by_instance,
            node_limit.checked_sub(1)?,
        ) else {
            self.retire_private_nodes(&source_by_instance.into_keys().collect::<Vec<_>>());
            return None;
        };
        let mut nested_uses = source_by_instance
            .iter()
            .filter(|&(_, source)| {
                self.element(*source)
                    .is_some_and(|tag| tag.is_svg_element("use"))
            })
            .map(|(&instance, &source)| (instance, source))
            .collect::<Vec<_>>();
        nested_uses.sort_unstable_by_key(|(instance, _)| instance.index());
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
                    nested_uses,
                })),
                declarative: false,
                available_to_element_internals: false,
            },
        );
        self.record_mutation(MutationScope::QueryState, [self.svg_use_author_host(host)]);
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
        let (root, binding) = self.svg_use_instance(host)?;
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
            // A sibling combinator or :has() can restyle the rest of the
            // instance when a single source node changes.
            let child = self.first_child(root)?;
            if !changed.contains(&child) {
                changed.push(child);
            }
            self.record_mutation(MutationScope::QueryState, [self.svg_use_author_host(host)]);
        }
        Some(changed)
    }

    /// Remove one private tree, including any nested instance bindings. The
    /// returned identities let the renderer release its style and task data.
    pub fn retire_svg_use_instance_root(&mut self, host: DomHandle) -> Vec<DomHandle> {
        let author = self.svg_use_author_host(host);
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
            pending.extend(instance.nested_uses().iter().map(|&(host, _)| host));
        }
        if !retired.is_empty() {
            self.retire_private_nodes(&retired);
            self.record_shadow_root_binding_mutation();
            if let Some(document) = document {
                self.record_document_tree_scope_mutation(document);
            }
            self.record_mutation(MutationScope::QueryState, [author]);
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
            .create_svg_use_instance_root(use_element, source, usize::MAX)
            .unwrap();
        assert_eq!(
            host.create_svg_use_instance_root(use_element, source, usize::MAX),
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
    fn svg_use_resource_ids_are_frozen_with_the_resource_document() {
        let mut host = new_host();
        let url = url::Url::parse("https://example.test/sprite.svg").unwrap();
        let source = host
            .install_svg_use_resource_document(url.clone(), |host, document| {
                let svg = create_svg(host, "svg");
                let first = create_svg(host, "rect");
                let second = create_svg(host, "circle");
                host.set_attribute(first, "id", "tile");
                host.set_attribute(first, "name", "private-tile");
                host.set_attribute(second, "id", "tile");
                assert!(host.append_child(document, svg));
                assert!(host.append_child(svg, first));
                assert!(host.append_child(svg, second));
                Some(())
            })
            .unwrap();
        let first = host.svg_use_resource_target(source, "tile").unwrap();
        assert_eq!(host.element(first).unwrap().local_name(), "rect");
        assert_eq!(host.element_handle_by_id("tile"), None);
        assert_eq!(host.element_handle_by_name("private-tile"), None);
        assert!(
            host.id_index
                .borrow()
                .as_ref()
                .unwrap()
                .value_by_handle
                .contains_key(&first)
        );
        assert!(
            host.name_index
                .borrow()
                .as_ref()
                .unwrap()
                .value_by_handle
                .contains_key(&first)
        );
        let retired = host.dom().nodes().len();
        let frozen = DomHost::from_dom(host.snapshot_document());
        host.retire_svg_use_resource_document(source);
        assert!(host.node(source).is_none());
        assert!(host.node(first).is_none());
        assert!(
            !host
                .id_index
                .borrow()
                .as_ref()
                .unwrap()
                .handles_by_value
                .contains_key("tile")
        );
        assert!(
            !host
                .name_index
                .borrow()
                .as_ref()
                .unwrap()
                .handles_by_value
                .contains_key("private-tile")
        );
        assert_eq!(host.dom().nodes().len(), retired - 4);
        assert_eq!(frozen.svg_use_resource_target(source, "tile"), Some(first));

        let authored_errors = host.dom().parse_errors().len();
        let failed = host.install_svg_use_resource_document(url, |host, _| {
            host.push_parse_error("malformed external SVG".into());
            Some(())
        });
        assert!(failed.is_none());
        assert_eq!(host.dom().parse_errors().len(), authored_errors);
        assert_eq!(host.dom().nodes().len(), retired - 4);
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
                .create_svg_use_instance_root(use_element, source, usize::MAX)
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
