use std::collections::HashMap;

use super::*;

#[derive(Clone, Copy)]
enum ForeignCloneSource<'a> {
    Dom(&'a NativeDom),
    Host(&'a DomHost),
}

#[derive(Clone, Copy)]
enum ForeignShadowRootMode {
    None,
    All,
    Clonable,
}

enum LocalCloneMode<'a> {
    Author,
    SvgUse {
        correspondence: &'a mut HashMap<DomHandle, DomHandle>,
        limit: usize,
    },
}

#[derive(Clone, Copy)]
enum CloneShellKind {
    Author { allow_document: bool },
    SvgUse,
}

impl<'a> ForeignCloneSource<'a> {
    fn dom(self) -> &'a NativeDom {
        match self {
            Self::Dom(dom) => dom,
            Self::Host(host) => host.dom(),
        }
    }

    fn shadow_root_binding(
        self,
        handle: DomHandle,
        mode: ForeignShadowRootMode,
    ) -> Option<(DomHandle, ShadowRootInit, bool, bool)> {
        if matches!(mode, ForeignShadowRootMode::None) {
            return None;
        }
        let Self::Host(host) = self else {
            return None;
        };
        let root = host.shadow_root_handle(handle)?;
        let (init, declarative, available_to_element_internals) = host
            .shadow_roots_by_host
            .borrow()
            .get(&handle)
            .filter(|state| state.kind.is_author())
            .map(|state| {
                (
                    state.init.clone(),
                    state.declarative,
                    state.available_to_element_internals,
                )
            })?;
        if matches!(mode, ForeignShadowRootMode::Clonable) && !init.clonable() {
            return None;
        }
        Some((root, init, declarative, available_to_element_internals))
    }
}

impl DomHost {
    pub fn clone_node(&mut self, handle: DomHandle, deep: bool) -> Option<DomHandle> {
        let document_handle = self.owner_document_handle(handle)?;
        self.clone_node_for_document(document_handle, handle, deep, None, |_, _| {})
    }

    /// Clones a node and records the source of each copy in the cloned tree.
    pub fn clone_node_with_sources(
        &mut self,
        handle: DomHandle,
        deep: bool,
    ) -> Option<(DomHandle, HashMap<DomHandle, DomHandle>)> {
        self.clone_node_with_sources_excluding(handle, deep, None)
    }

    /// Clones a node and records the sources of the surviving copies.
    pub fn clone_node_with_sources_excluding(
        &mut self,
        handle: DomHandle,
        deep: bool,
        exclude_descendant: Option<fn(&Node) -> bool>,
    ) -> Option<(DomHandle, HashMap<DomHandle, DomHandle>)> {
        let document_handle = self.owner_document_handle(handle)?;
        self.clone_node_for_document_with_sources(document_handle, handle, deep, exclude_descendant)
    }

    pub fn clone_selectedcontent_options(
        &mut self,
        selectedcontent: DomHandle,
        options: &[DomHandle],
        multiple: bool,
    ) -> Option<(DomHandle, HashMap<DomHandle, DomHandle>)> {
        let document = self.owner_document_handle(selectedcontent)?;
        let fragment = self.create_document_fragment_for_document(document);
        let mut sources = HashMap::new();
        for &option in options {
            let target = if multiple {
                let clone =
                    self.clone_node_for_document(document, option, false, None, |source, copy| {
                        sources.insert(copy, source);
                    })?;
                self.node_mut(clone)?
                    .data_mut()
                    .as_element_mut()?
                    .set_source_option(option);
                self.append_child_without_mutation_effects(fragment, clone)
                    .then_some(())?;
                clone
            } else {
                fragment
            };
            for child in self.child_handles(option).collect::<Vec<_>>() {
                if self.node(child).is_some_and(excluded_from_selectedcontent) {
                    continue;
                }
                let clone = self.clone_node_for_document(
                    document,
                    child,
                    true,
                    Some(excluded_from_selectedcontent),
                    |source, copy| {
                        sources.insert(copy, source);
                    },
                )?;
                self.append_child_without_mutation_effects(target, clone)
                    .then_some(())?;
            }
        }
        Some((fragment, sources))
    }

    pub fn populate_parsed_multiselect_without_runtime(
        &mut self,
        select: DomHandle,
    ) -> DomMutationEffects {
        let mut effects = DomMutationEffects::default();
        let ready = self
            .node(select)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_select()
                    && element.has_attribute_ns("", "multiple")
                    && !element.select_children_parsing()
            });
        if !ready {
            return effects;
        }
        let selectedcontents = self.select_selectedcontent_elements(select);
        if selectedcontents.is_empty() {
            return effects;
        }
        let options = self.select_option_elements(select);
        for selectedcontent in selectedcontents {
            let Some((fragment, _)) =
                self.clone_selectedcontent_options(selectedcontent, &options, true)
            else {
                continue;
            };
            for child in self.child_handles(selectedcontent).collect::<Vec<_>>() {
                effects.merge(self.remove_child_effects(selectedcontent, child));
            }
            effects.merge(self.append_child_effects(selectedcontent, fragment));
        }
        effects
    }

    pub fn import_node(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
        deep: bool,
    ) -> Option<DomHandle> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        self.clone_node_for_document(document_handle, handle, deep, None, |_, _| {})
    }

    /// Imports a node and records the source of each copy in the imported tree.
    pub fn import_node_with_sources(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
        deep: bool,
    ) -> Option<(DomHandle, HashMap<DomHandle, DomHandle>)> {
        self.node(document_handle)
            .filter(|node| node.is_document())?;
        self.clone_node_for_document_with_sources(document_handle, handle, deep, None)
    }

    pub fn import_foreign_node(
        &mut self,
        document_handle: DomHandle,
        foreign_dom: &NativeDom,
        handle: DomHandle,
        deep: bool,
    ) -> Option<DomHandle> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        self.clone_foreign_node_for_document(
            document_handle,
            ForeignCloneSource::Dom(foreign_dom),
            handle,
            deep,
            ForeignShadowRootMode::None,
            &mut HashMap::new(),
        )
    }

    pub fn import_foreign_node_with_shadow_roots(
        &mut self,
        document_handle: DomHandle,
        foreign_host: &DomHost,
        handle: DomHandle,
        deep: bool,
    ) -> Option<DomHandle> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        self.clone_foreign_node_for_document(
            document_handle,
            ForeignCloneSource::Host(foreign_host),
            handle,
            deep,
            ForeignShadowRootMode::All,
            &mut HashMap::new(),
        )
    }

    pub fn import_foreign_node_with_shadow_roots_and_handle_map(
        &mut self,
        document_handle: DomHandle,
        foreign_host: &DomHost,
        handle: DomHandle,
        deep: bool,
        cloned_handles: &mut HashMap<DomHandle, DomHandle>,
    ) -> Option<DomHandle> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        self.clone_foreign_node_for_document(
            document_handle,
            ForeignCloneSource::Host(foreign_host),
            handle,
            deep,
            ForeignShadowRootMode::All,
            cloned_handles,
        )
    }

    pub fn import_foreign_node_with_clonable_shadow_roots(
        &mut self,
        document_handle: DomHandle,
        foreign_host: &DomHost,
        handle: DomHandle,
        deep: bool,
    ) -> Option<DomHandle> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        self.clone_foreign_node_for_document(
            document_handle,
            ForeignCloneSource::Host(foreign_host),
            handle,
            deep,
            ForeignShadowRootMode::Clonable,
            &mut HashMap::new(),
        )
    }

    pub fn adopt_node(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
    ) -> Option<DomHandle> {
        self.adopt_node_with_stylesheet_owner_changes(document_handle, handle)
            .map(|(handle, _)| handle)
    }

    pub fn adopt_node_with_stylesheet_owner_changes(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
    ) -> Option<(DomHandle, Vec<DomStylesheetOwnerChange>)> {
        self.node(document_handle)
            .is_some_and(Node::is_document)
            .then_some(())?;
        let node = self.node(handle).filter(|node| !node.is_document())?;
        if node.owner_document() == Some(document_handle) {
            return Some((handle, Vec::new()));
        }
        // Adoption changes ownership. Removal and insertion own connection
        // changes; a ShadowRoot has no parent to remove and can remain live.
        let connected = node.flags().connected();
        let in_document_tree = node.flags().in_document_tree();
        let previous_document = self.layout_document_for_mutation_target(handle);
        let mut owners = self
            .dom
            .mark_subtree_tree_scope_collecting_stylesheet_owners(
                handle,
                Some(document_handle),
                connected,
                in_document_tree,
            );
        self.mark_shadow_tree_scope_for_subtree(
            handle,
            Some(document_handle),
            connected,
            &mut owners,
        );
        let owner_changes = owners
            .into_iter()
            .map(|owner| {
                DomStylesheetOwnerChange::owner_document_changed(
                    owner,
                    self.dom.stylesheet_candidate_tree_scope_for_node(owner),
                )
            })
            .collect();
        self.record_mutation(MutationScope::QueryState, previous_document);
        Some((handle, owner_changes))
    }

    fn clone_node_for_document_with_sources(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
        deep: bool,
        exclude_descendant: Option<fn(&Node) -> bool>,
    ) -> Option<(DomHandle, HashMap<DomHandle, DomHandle>)> {
        let mut sources = HashMap::new();
        let clone = self.clone_node_for_document(
            document_handle,
            handle,
            deep,
            exclude_descendant,
            |source, copy| {
                sources.insert(copy, source);
            },
        )?;
        Some((clone, sources))
    }

    fn clone_node_for_document(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
        deep: bool,
        exclude_descendant: Option<fn(&Node) -> bool>,
        record_clone: impl FnMut(DomHandle, DomHandle),
    ) -> Option<DomHandle> {
        self.clone_node_for_document_inner(
            document_handle,
            handle,
            deep,
            LocalCloneMode::Author,
            exclude_descendant,
            record_clone,
        )
    }

    pub(super) fn clone_svg_use_subtree(
        &mut self,
        document: DomHandle,
        source: DomHandle,
        source_by_instance: &mut HashMap<DomHandle, DomHandle>,
        limit: usize,
    ) -> Option<DomHandle> {
        self.clone_node_for_document_inner(
            document,
            source,
            true,
            LocalCloneMode::SvgUse {
                correspondence: source_by_instance,
                limit,
            },
            None,
            |_, _| {},
        )
    }

    fn clone_node_for_document_inner(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
        deep: bool,
        mut mode: LocalCloneMode<'_>,
        exclude_descendant: Option<fn(&Node) -> bool>,
        mut record_clone: impl FnMut(DomHandle, DomHandle),
    ) -> Option<DomHandle> {
        enum LocalCloneAttach {
            Root,
            AppendTo(DomHandle),
            ShadowRoot {
                host: DomHandle,
                init: ShadowRootInit,
                declarative: bool,
                available_to_element_internals: bool,
            },
        }

        struct LocalCloneFrame {
            source: DomHandle,
            document_handle: DomHandle,
            clone_children: bool,
            allow_shadow_root: bool,
            exclude_descendant: Option<fn(&Node) -> bool>,
            attach: LocalCloneAttach,
        }

        let mut root_clone = None;
        let shell = if matches!(mode, LocalCloneMode::Author) {
            CloneShellKind::Author {
                allow_document: true,
            }
        } else {
            CloneShellKind::SvgUse
        };
        let mut stack = vec![LocalCloneFrame {
            source: handle,
            document_handle,
            clone_children: deep,
            allow_shadow_root: false,
            exclude_descendant,
            attach: LocalCloneAttach::Root,
        }];
        while let Some(frame) = stack.pop() {
            if self.is_shadow_root(frame.source) && !frame.allow_shadow_root {
                return None;
            }
            if let LocalCloneMode::SvgUse {
                correspondence,
                limit,
            } = &mode
                && correspondence.len() >= *limit
            {
                return None;
            }
            let node = self.node(frame.source)?;
            if matches!(frame.attach, LocalCloneAttach::AppendTo(_))
                && frame
                    .exclude_descendant
                    .is_some_and(|exclude| exclude(node))
            {
                continue;
            }
            let node = node.clone();
            let clone = self.clone_node_shell_for_document(frame.document_handle, &node, shell)?;
            record_clone(frame.source, clone);
            if let LocalCloneMode::SvgUse { correspondence, .. } = &mut mode {
                correspondence.insert(clone, frame.source);
                if node.as_element().is_some_and(Element::is_script_element) {
                    self.set_script_already_started(clone, true);
                }
            }
            let template_contents = node.as_element().and_then(Element::template_contents);
            let cloned_contents = template_contents.and_then(|_| {
                self.node(clone)
                    .and_then(Node::as_element)
                    .and_then(Element::template_contents)
            });
            if let Some((source, copy)) = template_contents.zip(cloned_contents) {
                record_clone(source, copy);
            }
            match frame.attach {
                LocalCloneAttach::Root => root_clone = Some(clone),
                LocalCloneAttach::AppendTo(parent) => {
                    let _ = self.dom.append_child(parent, clone);
                }
                LocalCloneAttach::ShadowRoot {
                    host,
                    init,
                    declarative,
                    available_to_element_internals,
                } => {
                    self.dom.register_stylesheet_candidate_tree_scope(clone);
                    self.dom.set_document_fragment_host(clone, host);
                    self.shadow_roots_by_host.borrow_mut().insert(
                        host,
                        ShadowRootState {
                            handle: clone,
                            init,
                            kind: ShadowRootKind::Author,
                            declarative,
                            available_to_element_internals,
                        },
                    );
                    self.shadow_hosts_by_root.borrow_mut().insert(clone, host);
                }
            }
            let clone_document_handle = if node.is_document() {
                clone
            } else {
                frame.document_handle
            };

            if matches!(mode, LocalCloneMode::Author)
                && let Some((source_shadow_root, init, declarative, available_to_element_internals)) =
                    node.as_element()
                        .and_then(|_| self.shadow_root_handle(frame.source))
                        .and_then(|source_shadow_root| {
                            self.shadow_roots_by_host
                                .borrow()
                                .get(&frame.source)
                                .filter(|state| state.kind.is_author())
                                .map(|state| {
                                    (
                                        source_shadow_root,
                                        state.init.clone(),
                                        state.declarative,
                                        state.available_to_element_internals,
                                    )
                                })
                                .filter(|(_, init, _, _)| init.clonable())
                        })
            {
                stack.push(LocalCloneFrame {
                    source: source_shadow_root,
                    document_handle: clone_document_handle,
                    clone_children: true,
                    allow_shadow_root: true,
                    exclude_descendant: frame.exclude_descendant,
                    attach: LocalCloneAttach::ShadowRoot {
                        host: clone,
                        init,
                        declarative,
                        available_to_element_internals,
                    },
                });
            }

            if !frame.clone_children {
                continue;
            }
            for child in self.dom.child_ids_reversed(frame.source) {
                stack.push(LocalCloneFrame {
                    source: child,
                    document_handle: clone_document_handle,
                    clone_children: true,
                    allow_shadow_root: false,
                    exclude_descendant: frame.exclude_descendant,
                    attach: LocalCloneAttach::AppendTo(clone),
                });
            }
            if let Some(template_contents) = template_contents {
                let cloned_contents = cloned_contents?;
                if let LocalCloneMode::SvgUse { correspondence, .. } = &mut mode {
                    correspondence.insert(cloned_contents, template_contents);
                }
                let contents_document = self
                    .node(cloned_contents)
                    .and_then(Node::owner_document)
                    .unwrap_or(frame.document_handle);
                for child in self.dom.child_ids_reversed(template_contents) {
                    stack.push(LocalCloneFrame {
                        source: child,
                        document_handle: contents_document,
                        clone_children: true,
                        allow_shadow_root: false,
                        // Template contents are cloned by the template's own
                        // cloning steps, outside the filtered descendant tree.
                        exclude_descendant: None,
                        attach: LocalCloneAttach::AppendTo(cloned_contents),
                    });
                }
            }
        }

        root_clone
    }

    fn clone_foreign_node_for_document(
        &mut self,
        document_handle: DomHandle,
        source: ForeignCloneSource<'_>,
        handle: DomHandle,
        deep: bool,
        shadow_root_mode: ForeignShadowRootMode,
        cloned_handles: &mut HashMap<DomHandle, DomHandle>,
    ) -> Option<DomHandle> {
        enum ForeignCloneAttach {
            Root,
            AppendTo(DomHandle),
            ShadowRoot {
                host: DomHandle,
                init: ShadowRootInit,
                declarative: bool,
                available_to_element_internals: bool,
            },
        }

        struct ForeignCloneFrame {
            source: DomHandle,
            document_handle: DomHandle,
            clone_children: bool,
            attach: ForeignCloneAttach,
        }

        let foreign_dom = source.dom();
        let mut root_clone = None;
        let mut pending_form_owner_links = Vec::new();
        let mut stack = vec![ForeignCloneFrame {
            source: handle,
            document_handle,
            clone_children: deep,
            attach: ForeignCloneAttach::Root,
        }];
        while let Some(frame) = stack.pop() {
            let node = foreign_dom.node(frame.source)?.clone();
            let clone = self.clone_node_shell_for_document(
                frame.document_handle,
                &node,
                CloneShellKind::Author {
                    allow_document: false,
                },
            )?;
            cloned_handles.insert(frame.source, clone);
            if let Some(source_owner) = node
                .as_element()
                .and_then(Element::parser_associated_form_owner)
            {
                pending_form_owner_links.push((clone, source_owner));
            }
            match frame.attach {
                ForeignCloneAttach::Root => root_clone = Some(clone),
                ForeignCloneAttach::AppendTo(parent) => {
                    let _ = self.dom.append_child(parent, clone);
                }
                ForeignCloneAttach::ShadowRoot {
                    host,
                    init,
                    declarative,
                    available_to_element_internals,
                } => {
                    self.dom.register_stylesheet_candidate_tree_scope(clone);
                    self.dom.set_document_fragment_host(clone, host);
                    self.shadow_roots_by_host.borrow_mut().insert(
                        host,
                        ShadowRootState {
                            handle: clone,
                            init,
                            kind: ShadowRootKind::Author,
                            declarative,
                            available_to_element_internals,
                        },
                    );
                    self.shadow_hosts_by_root.borrow_mut().insert(clone, host);
                }
            }

            if let Some((source_shadow_root, init, declarative, available_to_element_internals)) =
                source.shadow_root_binding(frame.source, shadow_root_mode)
            {
                stack.push(ForeignCloneFrame {
                    source: source_shadow_root,
                    document_handle: frame.document_handle,
                    clone_children: true,
                    attach: ForeignCloneAttach::ShadowRoot {
                        host: clone,
                        init,
                        declarative,
                        available_to_element_internals,
                    },
                });
            }

            if !frame.clone_children {
                continue;
            }
            for child in foreign_dom.child_ids_reversed(frame.source) {
                stack.push(ForeignCloneFrame {
                    source: child,
                    document_handle: frame.document_handle,
                    clone_children: true,
                    attach: ForeignCloneAttach::AppendTo(clone),
                });
            }
            if let Some(template_contents) = node
                .as_element()
                .and_then(|element| element.template_contents())
            {
                let cloned_contents = self
                    .node(clone)
                    .and_then(Node::as_element)
                    .and_then(Element::template_contents)?;
                let contents_document = self
                    .node(cloned_contents)
                    .and_then(Node::owner_document)
                    .unwrap_or(frame.document_handle);
                for child in foreign_dom.child_ids_reversed(template_contents) {
                    stack.push(ForeignCloneFrame {
                        source: child,
                        document_handle: contents_document,
                        clone_children: true,
                        attach: ForeignCloneAttach::AppendTo(cloned_contents),
                    });
                }
            }
        }

        for (clone, source_owner) in pending_form_owner_links {
            let Some(cloned_owner) = cloned_handles.get(&source_owner).copied() else {
                continue;
            };
            let Some(clone_element) = self
                .node_mut(clone)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                continue;
            };
            let _ = clone_element.set_parser_associated_form_owner(Some(cloned_owner));
        }

        root_clone
    }

    fn clone_node_shell_for_document(
        &mut self,
        document_handle: DomHandle,
        node: &Node,
        shell: CloneShellKind,
    ) -> Option<DomHandle> {
        let clone = match node.data() {
            super::NodeData::Document(document) => {
                if !matches!(
                    shell,
                    CloneShellKind::Author {
                        allow_document: true
                    }
                ) {
                    return None;
                }
                let document = document.clone_for_node();
                self.dom.create_node(
                    super::NodeData::Document(Box::new(document)),
                    None,
                    false,
                    false,
                )
            }
            super::NodeData::DocumentType(doctype) => self.create_document_type(
                doctype.name_value(),
                doctype.public_id_value(),
                doctype.system_id_value(),
            ),
            super::NodeData::Text(text) => self.create_text_node(text.value().clone()),
            super::NodeData::CDataSection(cdata) => {
                self.create_cdata_section(cdata.value().clone())
            }
            super::NodeData::Comment(comment) => self.create_comment(comment.value().clone()),
            super::NodeData::ProcessingInstruction(pi) => {
                self.create_processing_instruction(pi.target(), pi.value().clone())
            }
            super::NodeData::DocumentFragment(_) => self.create_document_fragment(),
            super::NodeData::Element(element) => {
                // Copy an existing identity without HTML name normalization or
                // reparsing it as a new qualified name. Template contents must
                // also be created for the receiving Document from the outset.
                let local_name = element.local_name().to_owned();
                let namespace = element.namespace().to_owned();
                let prefix = element.prefix().map(str::to_owned);
                let clone = match shell {
                    CloneShellKind::Author { .. } => self
                        .create_element_without_attributes_for_document(
                            document_handle,
                            local_name,
                            namespace,
                            prefix,
                        ),
                    CloneShellKind::SvgUse => self.dom.allocate_element_for_document(
                        document_handle,
                        Element::new(local_name, namespace, prefix, Vec::new()),
                    ),
                };
                self.copy_element_state(node, clone);
                clone
            }
        };

        let owner_document = (!node.is_document()).then_some(document_handle);
        self.dom
            .mark_subtree_tree_scope(clone, owner_document, false, false);
        Some(clone)
    }

    fn copy_element_state(&mut self, source: &Node, clone: DomHandle) {
        let Some(element) = source.as_element() else {
            return;
        };
        let Some(clone_element) = self
            .node_mut(clone)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return;
        };
        for attribute in element.attributes() {
            // A qualified name can occur in more than one namespace. Preserve
            // each expanded name and its DOMString instead of merging by name.
            if let Some(units) =
                element.attribute_ns_utf16_units(attribute.namespace(), attribute.local_name())
            {
                clone_element.set_attribute_ns_utf16_units(
                    attribute.local_name().to_owned(),
                    attribute.namespace().to_owned(),
                    attribute.prefix().map(str::to_owned),
                    attribute.value().to_owned(),
                    units.to_vec(),
                );
            } else {
                clone_element.set_attribute_ns(
                    attribute.local_name().to_owned(),
                    attribute.namespace().to_owned(),
                    attribute.prefix().map(str::to_owned),
                    attribute.value().to_owned(),
                );
            }
        }
        let _ =
            clone_element.set_cryptographic_nonce(element.cryptographic_nonce().map(str::to_owned));
        let _ = clone_element.set_custom_element_is_name(element.custom_element_is_name().cloned());
        let _ = clone_element.mark_undefined_custom_element_candidate_from_identity();
        if element.keeps_custom_element_registry_null() {
            clone_element.mark_keep_custom_element_registry_null();
        }
        let _ = clone_element.copy_text_control_value_from(element);
        let _ = clone_element.set_checked_with_dirty(element.checked(), element.checked_dirty());
        let _ = clone_element.set_selected(element.selected());
        let _ = clone_element.set_indeterminate(element.indeterminate());
        let _ = clone_element.set_script_force_async(element.script_async());
        let _ = clone_element.set_script_already_started(element.script_already_started());
        // Text selection is live user-interaction state; cloned text controls
        // start from their default collapsed 0/0/none selection.
        // Media clones retain their freshly constructed playback state. Only
        // copied attributes, including the default muted preference, apply.
        // Cloning copies attributes directly, bypassing set_attribute's index updates.
        // Detached clones must be queryable before any tree insertion refreshes them.
        self.record_named_index_candidate(clone);
    }
}

fn excluded_from_selectedcontent(node: &Node) -> bool {
    node.as_element().is_some_and(|element| {
        element.is_svg_element("script")
            || (element.namespace() == "http://www.w3.org/1999/xhtml"
                && matches!(
                    element.local_name(),
                    "script" | "frame" | "iframe" | "embed" | "object"
                ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEEP_TREE_DEPTH: usize = 4096;
    const DEEP_SHADOW_DEPTH: usize = 1024;

    fn test_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://clone.test/").expect("test URL"),
        ))
    }

    #[test]
    fn deeply_nested_template_adoption_updates_contents_without_recursion() {
        let mut host = test_host();
        let destination = host.create_detached_html_document();
        let template = host.create_element("template");
        let mut contents = host.dom().template_contents_fragment(template).unwrap();
        let mut associated_nodes = vec![contents];
        for _ in 0..DEEP_TREE_DEPTH {
            let document = host.owner_document_handle(contents).unwrap();
            let nested = host.create_element_without_attributes_for_document(
                document,
                "template".into(),
                "http://www.w3.org/1999/xhtml".into(),
                None,
            );
            assert!(host.append_child(contents, nested));
            contents = host.dom().template_contents_fragment(nested).unwrap();
            associated_nodes.extend([nested, contents]);
        }
        assert_eq!(host.adopt_node(destination, template), Some(template));
        let owner = host
            .dom
            .appropriate_template_contents_owner_document(destination);
        for node in associated_nodes {
            assert_eq!(host.owner_document_handle(node), Some(owner));
            assert!(!host.is_connected(node));
        }
        assert_eq!(host.owner_document_handle(template), Some(destination));
    }

    #[test]
    fn document_response_metadata_survives_stream_replacement_but_not_cloning() {
        let mut host = test_host();
        let document = host.document_handle();
        assert_eq!(
            host.document_source_response_status_for_handle(document),
            None
        );
        assert!(host.set_document_source_response_status_for_handle(document, Some(404)));
        host.reset_html_document_shell();
        assert_eq!(
            host.document_source_response_status_for_handle(document),
            Some(404)
        );
        let clone = host.clone_node(document, true).unwrap();
        assert_eq!(host.document_source_response_status_for_handle(clone), None);
        assert_eq!(
            host.document_source_response_status_for_handle(document),
            Some(404)
        );
    }

    #[test]
    fn element_copies_preserve_native_identity_and_target_template_document() {
        const HTML: &str = "http://www.w3.org/1999/xhtml";
        let mut source = test_host();
        let xml_document = source.create_detached_xml_document();
        let mut target = test_host();
        let target_xml = target.create_detached_xml_document();
        for (namespace, local_name, prefix) in [
            (HTML, "MiXeD", None),
            (HTML, "MiXeD", Some("p")),
            ("", "a:b", None),
            (HTML, "template", None),
        ] {
            let original = source.create_element_without_attributes_for_document(
                xml_document,
                local_name.into(),
                namespace.into(),
                prefix.map(str::to_owned),
            );
            let cloned = source.clone_node(original, true).unwrap();
            let imported = source
                .import_node(source.document_handle(), original, true)
                .unwrap();
            let foreign_html = target
                .import_foreign_node(target.document_handle(), source.dom(), original, true)
                .unwrap();
            let foreign_xml = target
                .import_foreign_node(target_xml, source.dom(), original, true)
                .unwrap();
            for (host, handle, document, is_html_document) in [
                (&source, cloned, xml_document, false),
                (&source, imported, source.document_handle(), true),
                (&target, foreign_html, target.document_handle(), true),
                (&target, foreign_xml, target_xml, false),
            ] {
                let node = host.node(handle).unwrap();
                let element = node.as_element().unwrap();
                assert_eq!(node.owner_document(), Some(document));
                assert_eq!(element.local_name(), local_name);
                assert_eq!(element.namespace(), namespace);
                assert_eq!(element.prefix(), prefix);
                if local_name == "template" {
                    assert_eq!(
                        host.node_document_is_html_document(element.template_contents().unwrap()),
                        Some(is_html_document),
                    );
                }
            }
        }
    }

    #[test]
    fn document_type_clone_and_foreign_import_preserve_all_utf16_fields() {
        use crate::native::DomStringValue;
        let mut source = test_host();
        let values = [
            DomStringValue::from_utf16(&[0xd800]),
            DomStringValue::from_utf16(&[0xd801, 0]),
            DomStringValue::from_utf16(&[0xdc00, 0xd83d, 0xde00]),
        ];
        let handle = source.create_document_type(&values[0], &values[1], &values[2]);
        let clone = source.clone_node(handle, true).unwrap();
        let mut markup: Vec<u16> = "<!DOCTYPE ".encode_utf16().collect();
        markup.extend(values[0].utf16_units().iter().copied());
        markup.extend(" PUBLIC \"".encode_utf16());
        markup.extend(values[1].utf16_units().iter().copied());
        markup.extend("\" \"".encode_utf16());
        markup.extend(values[2].utf16_units().iter().copied());
        markup.extend("\">".encode_utf16());
        assert_eq!(
            source.outer_html_utf16_with_shadow_roots(
                handle,
                &|_| true,
                crate::native::ShadowRootInclusion::None,
                None,
                None,
            ),
            Some(markup)
        );
        let mut target = test_host();
        target.create_comment("offset the arena");
        let imported = target
            .import_foreign_node(target.document_handle(), source.dom(), handle, true)
            .unwrap();
        for (host, id) in [(&source, handle), (&source, clone), (&target, imported)] {
            let node = host.node(id).unwrap();
            let doctype = node.as_document_type().unwrap();
            assert_eq!(doctype.name_value(), &values[0]);
            assert_eq!(doctype.public_id_value(), &values[1]);
            assert_eq!(doctype.system_id_value(), &values[2]);
            assert_eq!(node.node_name_value(), values[0]);
        }
        assert!(
            source
                .node(handle)
                .unwrap()
                .is_equal_node(source.dom(), source.node(clone).unwrap())
        );
        for index in 0..3 {
            let mut different = values.clone();
            different[index] = DomStringValue::from_utf16(&[0xfffd]);
            let other = source.create_document_type(&different[0], &different[1], &different[2]);
            assert!(
                !source
                    .node(handle)
                    .unwrap()
                    .is_equal_node(source.dom(), source.node(other).unwrap())
            );
        }
    }

    #[test]
    fn character_data_clone_and_foreign_import_preserve_utf16_values() {
        use crate::native::DomStringValue;

        let mut source = test_host();
        let root = source.create_element("div");
        let units = [0x61, 0xd800, 0x62];
        let children = [
            source.create_text_node(DomStringValue::from_utf16(&units)),
            source.create_comment(DomStringValue::from_utf16(&units)),
            source.create_cdata_section(DomStringValue::from_utf16(&units)),
            source.create_processing_instruction("data", DomStringValue::from_utf16(&units)),
        ];
        for child in children {
            assert!(source.append_child(root, child));
        }
        let clone = source.clone_node(root, true).unwrap();
        assert!(
            source
                .node(root)
                .unwrap()
                .is_equal_node(source.dom(), source.node(clone).unwrap())
        );

        let mut target = test_host();
        // Foreign node IDs must be interpreted in their own arena.
        target.create_comment("offset the target arena");
        let imported = target
            .import_foreign_node(target.document_handle(), source.dom(), root, true)
            .unwrap();
        assert!(source.node(root).unwrap().is_equal_node_in(
            source.dom(),
            target.node(imported).unwrap(),
            target.dom(),
        ));
        for host_and_root in [(&source, clone), (&target, imported)] {
            let (host, root) = host_and_root;
            let copied = host.child_handles(root).collect::<Vec<_>>();
            assert_eq!(copied.len(), children.len());
            for child in copied {
                assert_eq!(
                    &*host
                        .node(child)
                        .unwrap()
                        .character_data_value()
                        .unwrap()
                        .utf16_units(),
                    &units
                );
            }
        }

        // These have the same lossy UTF-8 view, but are different DOMStrings.
        source.set_character_data_value_effects(
            children[0],
            DomStringValue::from_utf16(&[0x61, 0xd801, 0x62]),
            false,
        );
        assert!(!source.node(root).unwrap().is_equal_node_in(
            source.dom(),
            target.node(imported).unwrap(),
            target.dom(),
        ));
        assert!(
            !source
                .node(root)
                .unwrap()
                .is_equal_node(source.dom(), source.node(clone).unwrap())
        );
    }

    fn append_deep_element_chain(host: &mut DomHost, depth: usize) -> (DomHandle, DomHandle) {
        let root = host.create_element("div");
        let mut parent = root;
        for _ in 0..depth {
            let child = host.create_element("div");
            assert!(host.append_child(parent, child));
            parent = child;
        }
        let leaf = host.create_text_node("leaf");
        assert!(host.append_child(parent, leaf));
        (root, leaf)
    }

    fn element_chain_depth(host: &DomHost, root: DomHandle) -> usize {
        let mut depth = 0;
        let mut current = root;
        while let Some(child) = host.node(current).and_then(Node::first_child) {
            if !host.node(child).is_some_and(Node::is_element) {
                break;
            }
            depth += 1;
            current = child;
        }
        depth
    }

    #[test]
    fn document_clone_starts_with_design_mode_disabled() {
        let mut host = test_host();
        let document = host.document_handle();
        assert!(host.set_document_design_mode_enabled_for_handle(document, true));
        for deep in [false, true] {
            let clone = host.clone_node(document, deep).expect("document clone");
            assert_eq!(
                host.document_design_mode_enabled_for_handle(clone),
                Some(false)
            );
        }
        assert_eq!(
            host.document_design_mode_enabled_for_handle(document),
            Some(true)
        );
    }

    #[test]
    fn script_clone_drops_trusted_source_state() {
        let mut host = test_host();
        let script = host.create_element("script");
        assert!(host.set_script_text_internal_slot(script, "trusted-source"));
        assert!(host.note_script_children_changed_by_api(script));
        assert!(host.set_script_already_started(script, true));

        let clone = host.clone_node(script, true).expect("script clone");
        let clone = host
            .node(clone)
            .and_then(Node::as_element)
            .expect("cloned script element");

        assert_eq!(clone.script_text_internal_slot(), "");
        assert!(!clone.script_children_changed_by_api());
        assert!(clone.script_already_started());
    }

    #[test]
    fn text_control_clone_preserves_user_edited_value_provenance() {
        let mut host = test_host();
        for tag in ["input", "textarea"] {
            let source = host.create_element(tag);
            assert!(host.set_input_value_from_user_edit(source, "something"));

            let clone = host.clone_node(source, true).expect("text control clone");
            let clone = host
                .node(clone)
                .and_then(Node::as_element)
                .expect("cloned text control");

            assert_eq!(clone.input_value(), "something");
            assert!(clone.input_value_dirty());
            assert!(clone.input_value_user_edited());
        }
    }

    #[test]
    fn deep_clone_and_is_equal_node_walk_iteratively() {
        let mut host = test_host();
        let (root, _) = append_deep_element_chain(&mut host, DEEP_TREE_DEPTH);

        let clone = host.clone_node(root, true).expect("deep clone");
        assert_eq!(element_chain_depth(&host, clone), DEEP_TREE_DEPTH);
        assert!(
            host.node(root)
                .expect("source root")
                .is_equal_node(host.dom(), host.node(clone).expect("cloned root"))
        );
    }

    #[test]
    fn deep_foreign_import_walks_iteratively() {
        let mut source = test_host();
        let (source_root, _) = append_deep_element_chain(&mut source, DEEP_TREE_DEPTH);
        let mut target = test_host();
        let target_document = target.document_handle();

        let imported = target
            .import_foreign_node(target_document, source.dom(), source_root, true)
            .expect("deep import");

        assert_eq!(element_chain_depth(&target, imported), DEEP_TREE_DEPTH);
        assert_eq!(
            target.node(imported).and_then(Node::owner_document),
            Some(target_document)
        );
    }

    #[test]
    fn deep_adopt_remove_and_insert_retarget_walk_iteratively() {
        let mut host = test_host();
        let source_document = host.document_handle();
        let target_document = host.create_detached_xml_document();
        let (root, leaf) = append_deep_element_chain(&mut host, DEEP_TREE_DEPTH);

        assert!(host.append_child(source_document, root));
        assert_eq!(
            host.node(leaf).and_then(Node::owner_document),
            Some(source_document)
        );
        assert!(host.remove_child(source_document, root));
        assert_eq!(host.adopt_node(target_document, root), Some(root));
        assert_eq!(
            host.node(leaf).and_then(Node::owner_document),
            Some(target_document)
        );
        assert!(host.append_child(target_document, root));
        assert_eq!(
            host.node(leaf).and_then(Node::owner_document),
            Some(target_document)
        );
        assert_eq!(element_chain_depth(&host, root), DEEP_TREE_DEPTH);
    }

    #[test]
    fn template_adoption_retargets_nested_contents_to_the_shared_inert_document() {
        let mut host = test_host();
        let target_document = host.create_detached_html_document();
        let template = host.create_element("template");
        let contents = host
            .node(template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("template contents");
        let source_contents_document = host
            .node(contents)
            .and_then(Node::owner_document)
            .expect("source contents document");
        let nested_template = host.create_element("template");
        let nested_contents = host
            .node(nested_template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("nested template contents");

        assert!(host.append_child(contents, nested_template));
        assert_eq!(
            host.node(nested_template).and_then(Node::owner_document),
            Some(source_contents_document)
        );
        assert_eq!(
            host.node(nested_contents).and_then(Node::owner_document),
            Some(source_contents_document)
        );

        assert_eq!(host.adopt_node(target_document, template), Some(template));
        let target_contents_document = host
            .node(contents)
            .and_then(Node::owner_document)
            .expect("target contents document");
        assert_ne!(target_contents_document, source_contents_document);
        assert_ne!(target_contents_document, target_document);
        assert_eq!(
            host.node(nested_template).and_then(Node::owner_document),
            Some(target_contents_document)
        );
        assert_eq!(
            host.node(nested_contents).and_then(Node::owner_document),
            Some(target_contents_document)
        );

        let sibling_template = host.create_element("template");
        assert_eq!(
            host.adopt_node(target_document, sibling_template),
            Some(sibling_template)
        );
        let sibling_contents_document = host
            .node(sibling_template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .and_then(|contents| host.node(contents))
            .and_then(Node::owner_document)
            .expect("sibling contents document");
        assert_eq!(sibling_contents_document, target_contents_document);
    }

    #[test]
    fn deep_normalize_walks_iteratively() {
        let mut host = test_host();
        let (root, leaf) = append_deep_element_chain(&mut host, DEEP_TREE_DEPTH);
        let deepest_parent = host
            .node(leaf)
            .and_then(Node::parent_node)
            .expect("leaf parent");
        let empty = host.create_text_node("");
        let tail = host.create_text_node("tail");
        assert!(host.append_child(deepest_parent, empty));
        assert!(host.append_child(deepest_parent, tail));

        let _ = host.normalize_effects(root);

        assert_eq!(host.node(leaf).and_then(Node::node_value), Some("leaftail"));
        assert_eq!(host.node(leaf).and_then(Node::next_sibling), None);
        assert_eq!(element_chain_depth(&host, root), DEEP_TREE_DEPTH);
    }

    #[test]
    fn deep_script_state_walks_iteratively() {
        let mut host = test_host();
        let (root, leaf) = append_deep_element_chain(&mut host, DEEP_TREE_DEPTH);
        let deepest_parent = host
            .node(leaf)
            .and_then(Node::parent_node)
            .expect("leaf parent");
        let script = host.create_element("script");
        assert!(host.append_child(deepest_parent, script));

        host.set_subtree_script_already_started(root, true);

        assert!(
            host.node(script)
                .and_then(Node::as_element)
                .is_some_and(Element::script_already_started)
        );
    }

    #[test]
    fn adoption_retargets_shadow_roots_and_descendants_before_reinsertion() {
        let mut host = test_host();
        let source_document = host.document_handle();
        let target_document = host.create_detached_html_document();
        assert!(!host.is_connected(target_document));
        let root = host.create_element("section");
        let shadow = host
            .attach_shadow_root(root, "closed")
            .expect("closed root");
        let nested_host = host.create_element("div");
        assert!(host.append_child(shadow, nested_host));
        let nested_shadow = host
            .attach_shadow_root(nested_host, "open")
            .expect("nested root");
        let media = host.create_element("video");
        assert!(host.append_child(nested_shadow, media));
        let text = host.create_text_node("fallback");
        assert!(host.append_child(media, text));
        assert!(host.append_child(source_document, root));
        assert!(host.remove_child(source_document, root));

        assert_eq!(host.adopt_node(target_document, root), Some(root));
        for node in [root, shadow, nested_host, nested_shadow, media, text] {
            assert_eq!(
                host.node(node).and_then(Node::owner_document),
                Some(target_document)
            );
            assert!(
                !host.is_connected(node),
                "adoption must not reconnect a removed subtree"
            );
        }
        assert_eq!(host.shadow_root_handle(root), Some(shadow));
        assert_eq!(host.shadow_root_mode(shadow).as_deref(), Some("closed"));
        assert_eq!(host.shadow_root_handle(nested_host), Some(nested_shadow));
        assert!(host.append_child(target_document, root));
        assert_eq!(host.parent_node(root), Some(target_document));
        assert!(
            !host.is_connected(media),
            "reinsertion must retain the inactive native Document's connection state"
        );
        assert_eq!(
            host.node(media).and_then(Node::owner_document),
            Some(target_document)
        );
    }

    #[test]
    fn deep_shadow_tree_scope_retarget_walks_iteratively() {
        let mut host = test_host();
        let document = host.document_handle();
        let root = host.create_element("section");
        let mut shadow_host = root;
        for _ in 0..DEEP_SHADOW_DEPTH {
            let shadow_root = host
                .attach_shadow_root(shadow_host, "open")
                .expect("shadow root");
            let child_host = host.create_element("div");
            assert!(host.append_child(shadow_root, child_host));
            shadow_host = child_host;
        }

        assert!(host.append_child(document, root));
        assert_eq!(
            host.node(shadow_host).and_then(Node::owner_document),
            Some(document)
        );
        assert!(host.is_connected(shadow_host));
        let target_document = host.create_detached_html_document();
        assert!(host.remove_child(document, root));
        assert_eq!(host.adopt_node(target_document, root), Some(root));
        assert_eq!(
            host.node(shadow_host).and_then(Node::owner_document),
            Some(target_document)
        );
        assert!(!host.is_connected(shadow_host));
    }
    #[test]
    fn media_clones_and_imports_start_from_attribute_defaults() {
        for kind in ["audio", "video"] {
            for default_muted in [false, true] {
                let mut source = test_host();
                let media = source.create_element(kind);
                if default_muted {
                    source.set_attribute(media, "muted", "");
                }
                source.set_media_muted(media, !default_muted);
                source.set_media_volume(media, 0.25);
                source.set_media_paused(media, false);
                source.set_media_current_time(media, 7.0);
                source.set_media_current_src(media, "https://example.test/selected.mp4");
                source.set_media_default_start_position(media, 3.0);
                source.set_media_playback_rate(media, 2.0);
                source.set_media_ready_state(media, 4);
                source.set_media_network_state(media, 1);
                source.set_media_seeking(media, true);
                source.set_media_error_code(media, Some(4));
                let cloned = source.clone_node(media, true).expect("clone");
                let document = source.create_detached_html_document();
                let imported = source.import_node(document, media, false).expect("import");
                let mut foreign = test_host();
                let foreign_import = foreign
                    .import_foreign_node(foreign.document_handle(), source.dom(), media, false)
                    .expect("foreign import");
                for (host, handle) in [
                    (&source, cloned),
                    (&source, imported),
                    (&foreign, foreign_import),
                ] {
                    let element = host.node(handle).unwrap().as_element().unwrap();
                    assert_eq!(element.media_muted(), default_muted);
                    assert_eq!(element.media_volume(), 1.0);
                    assert!(element.media_paused());
                    assert_eq!(element.media_current_time(), 0.0);
                    assert_eq!(element.media_current_src(), "");
                    assert_eq!(element.media_default_start_position(), None);
                    assert_eq!(element.media_playback_rate(), 1.0);
                    assert_eq!(element.media_ready_state(), 0);
                    assert_eq!(element.media_network_state(), 0);
                    assert!(!element.media_seeking());
                    assert_eq!(element.media_error_code(), None);
                }
                let original = source.node(media).unwrap().as_element().unwrap();
                assert_eq!(original.media_muted(), !default_muted);
                assert_eq!(original.media_volume(), 0.25);
                assert_eq!(original.media_current_time(), 7.0);
                assert_eq!(
                    original.media_current_src(),
                    "https://example.test/selected.mp4"
                );
                assert_eq!(original.media_default_start_position(), Some(3.0));
            }
        }
    }
}
