use super::*;
use crate::forms::{ButtonTypeState, InputType};
use crate::native::DomStringValue;

impl DomHost {
    // Only connected candidates participate in invalidation. Registration can
    // fail (e.g. a name conflict), so membership is independent of registration.
    // Return whether this form has just lost eligibility.
    pub(in crate::native::host) fn refresh_tool_form_candidate(
        &mut self,
        handle: DomHandle,
    ) -> bool {
        if self
            .element(handle)
            .is_some_and(Element::is_declarative_tool_form)
            && self.is_connected(handle)
            && !self.is_svg_use_instance_member(handle)
        {
            self.declarative_tool_forms.insert(handle);
            false
        } else {
            self.declarative_tool_forms.remove(&handle)
        }
    }

    pub fn is_connected_declarative_tool_form(&self, handle: DomHandle) -> bool {
        self.declarative_tool_forms.contains(&handle) && self.is_connected(handle)
    }

    pub fn declarative_tool_forms(&self, document: DomHandle) -> Vec<DomHandle> {
        self.declarative_tool_forms
            .iter()
            .copied()
            .filter(|&handle| {
                self.is_connected(handle) && self.owner_document_handle(handle) == Some(document)
            })
            .collect()
    }

    pub fn form_control_has_datalist_ancestor(&self, handle: DomHandle) -> bool {
        let mut current = self.parent_node(handle);
        while let Some(parent) = current {
            if self.is_html_element_named(parent, "datalist") {
                return true;
            }
            current = self.parent_node(parent);
        }
        false
    }

    pub fn option_value(&self, handle: DomHandle) -> Option<String> {
        self.dom.option_value(handle)
    }

    pub fn option_value_dom_string(&self, handle: DomHandle) -> Option<DomStringValue> {
        self.dom.option_value_dom_string(handle)
    }

    pub fn input_datalist_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        let input = self.node(handle).and_then(Node::as_element)?;
        if !input.is_html_input()
            || !matches!(
                input.input_type(),
                InputType::Text
                    | InputType::Search
                    | InputType::Tel
                    | InputType::Url
                    | InputType::Email
                    | InputType::Date
                    | InputType::Month
                    | InputType::Week
                    | InputType::Time
                    | InputType::DatetimeLocal
                    | InputType::Number
                    | InputType::Range
                    | InputType::Color
            )
        {
            return None;
        }
        let list_id = input.attribute("list").filter(|id| !id.is_empty())?;
        let tree_root = self.root_node_handle(handle)?;
        let candidate = self.element_handle_by_id_in_subtree(tree_root, list_id)?;
        let resolved = self.resolve_reference_target_chain(candidate)?;
        self.node(resolved)
            .and_then(Node::as_element)
            .filter(|element| element.is_html_element("datalist"))
            .map(|_| candidate)
    }

    pub fn form_control_elements(&self, root: DomHandle) -> Vec<DomHandle> {
        if self.is_html_element_named(root, "fieldset") {
            return self.collect_matching_elements(root, false, |handle| {
                self.node(handle)
                    .and_then(Node::as_element)
                    .is_some_and(is_listed_form_control_element)
            });
        }

        if !self.is_html_element_named(root, "form") {
            return Vec::new();
        }

        if self.is_connected(root) {
            let form_tree_root = self
                .root_node_handle(root)
                .unwrap_or_else(|| self.document_handle());
            let document = self.document_handle();
            let reference_source_roots = self
                .shadow_roots_by_host
                .borrow()
                .keys()
                .filter_map(|host| {
                    (self.resolve_reference_target_chain(*host) == Some(root))
                        .then(|| self.root_node_handle(*host))
                        .flatten()
                })
                .collect::<Vec<_>>();

            let mut roots = Vec::new();
            if form_tree_root != document && reference_source_roots.contains(&document) {
                roots.push(document);
            }
            roots.push(form_tree_root);
            for tree_root in reference_source_roots {
                if tree_root != document && !roots.contains(&tree_root) {
                    roots.push(tree_root);
                }
            }

            roots
                .into_iter()
                .flat_map(|tree_root| {
                    self.collect_matching_elements(tree_root, false, |handle| {
                        self.is_listed_form_control_handle(handle)
                            && self.form_control_owner(handle) == Some(root)
                    })
                })
                .collect()
        } else {
            self.collect_matching_elements(root, false, |handle| {
                self.is_listed_form_control_handle(handle)
                    && self.form_control_owner(handle) == Some(root)
            })
        }
    }

    pub fn is_submit_button(&self, handle: DomHandle) -> bool {
        self.element(handle).is_some_and(|element| {
            if element.is_html_input() {
                element.input_type().is_submit_button()
            } else {
                element.is_html_button() && self.button_is_submit_button(handle)
            }
        })
    }

    /// Use the same order as implicit submission. The form's descendants
    /// miss external controls, and form.elements omits image inputs.
    pub fn form_submit_buttons(&self, form: DomHandle) -> impl Iterator<Item = DomHandle> + '_ {
        let root = self.shadow_including_root_handle(form).unwrap_or(form);
        self.shadow_including_subtree(root)
            .filter(move |&candidate| {
                self.is_submit_button(candidate) && self.form_control_owner(candidate) == Some(form)
            })
    }

    pub fn button_is_submit_button(&self, handle: DomHandle) -> bool {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return false;
        };
        if !element.is_html_button() {
            return false;
        }
        match element.button_type_state() {
            ButtonTypeState::Submit => true,
            ButtonTypeState::Auto => {
                !element.has_attribute("command")
                    && !element.has_attribute("commandfor")
                    && !self
                        .parent_node(handle)
                        .is_some_and(|parent| self.is_html_element_named(parent, "select"))
            }
            ButtonTypeState::Reset | ButtonTypeState::Button => false,
        }
    }

    fn is_listed_form_control_handle(&self, handle: DomHandle) -> bool {
        self.node(handle)
            .and_then(Node::as_element)
            .is_some_and(is_listed_form_control_element)
    }

    pub fn builtin_form_associated_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        let element = self.node(handle).and_then(Node::as_element)?;
        if !is_parser_form_association_candidate(element) {
            return None;
        }
        if is_builtin_reassociateable_form_associated_element(element) {
            return self.form_control_owner(handle);
        }
        self.parser_or_ancestor_form_owner(handle)
    }

    pub fn form_control_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        let element = self.node(handle).and_then(Node::as_element)?;
        if !is_builtin_reassociateable_form_associated_element(element)
            && !element.is_form_associated_custom_element()
        {
            return None;
        }
        self.reassociateable_form_control_owner(handle)
    }

    pub fn reassociateable_form_control_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        let element = self.node(handle).and_then(Node::as_element)?;
        if let Some(form_id) = element.attribute_ns("", "form")
            && self.is_connected_to_document(handle)
        {
            return self
                .explicit_form_owner(handle, form_id)
                .map(|(_, form)| form);
        }
        self.parser_or_ancestor_form_owner(handle)
    }

    /// Resolve a control's form using its position and content attribute.
    /// This also works for the former position of a removed control.
    pub fn form_owner_at(&self, parent: DomHandle, form_id: Option<&str>) -> Option<DomHandle> {
        if let Some(form_id) = form_id
            && self.is_connected_to_document(parent)
        {
            return self
                .explicit_form_owner(parent, form_id)
                .map(|(_, form)| form);
        }
        std::iter::successors(Some(parent), |&node| self.parent_node(node))
            .find(|&node| self.is_html_element_named(node, "form"))
    }

    /// Return the element exposed by form reflection and the form used for
    /// association. They can differ when a shadow host delegates references.
    pub fn explicit_form_owner(
        &self,
        handle: DomHandle,
        form_id: &str,
    ) -> Option<(DomHandle, DomHandle)> {
        if form_id.is_empty() {
            return None;
        }
        let root = self.root_node_handle(handle)?;
        let candidate = self.element_handle_by_id_in_subtree(root, form_id)?;
        let form = self.resolve_reference_target_chain(candidate)?;
        self.is_html_element_named(form, "form")
            .then_some((candidate, form))
    }

    fn parser_or_ancestor_form_owner(&self, handle: DomHandle) -> Option<DomHandle> {
        if let Some(owner) = self
            .node(handle)
            .and_then(Node::as_element)
            .and_then(Element::parser_associated_form_owner)
            && self.is_html_element_named(owner, "form")
            && self.root_node_handle(handle) == self.root_node_handle(owner)
        {
            return Some(owner);
        }

        self.form_owner_at(self.parent_node(handle)?, None)
    }

    pub fn option_nearest_ancestor_select(&self, handle: DomHandle) -> Option<DomHandle> {
        self.dom.option_nearest_ancestor_select(handle)
    }

    pub fn ancestor_select_with_explicit_none(&self, parent: DomHandle) -> Option<DomHandle> {
        self.dom.option_select_for_parent(parent).filter(|&select| {
            self.node(select)
                .and_then(Node::as_element)
                .is_some_and(Element::select_explicit_none)
        })
    }

    pub fn optgroup_nearest_ancestor_select(&self, handle: DomHandle) -> Option<DomHandle> {
        self.dom.optgroup_nearest_ancestor_select(handle)
    }

    pub fn selectedcontent_nearest_ancestor_select(&self, handle: DomHandle) -> Option<DomHandle> {
        self.dom.selectedcontent_nearest_ancestor_select(handle)
    }

    pub fn select_selectedcontent_elements(&self, handle: DomHandle) -> Vec<DomHandle> {
        if !self.is_html_element_named(handle, "select") {
            return Vec::new();
        }
        self.elements_by_tag_name_ns(
            handle,
            Some("http://www.w3.org/1999/xhtml"),
            "selectedcontent",
            false,
        )
        .into_iter()
        .filter(|selectedcontent| {
            self.selectedcontent_nearest_ancestor_select(*selectedcontent) == Some(handle)
        })
        .collect()
    }

    pub fn option_is_disabled(&self, handle: DomHandle) -> bool {
        self.dom.option_is_disabled(handle)
    }

    /// Named radios share a group only within one tree and form owner.
    pub fn radio_group_key(
        &self,
        handle: DomHandle,
    ) -> Option<(DomHandle, Option<DomHandle>, &str)> {
        let element = self.element(handle)?;
        if !element.is_html_input() || element.input_type() != InputType::Radio {
            return None;
        }
        let name = element
            .attribute_ns("", "name")
            .filter(|name| !name.is_empty())?;
        Some((
            self.root_node_handle(handle)?,
            self.form_control_owner(handle),
            name,
        ))
    }

    pub fn radio_group_members(&self, handle: DomHandle) -> Vec<DomHandle> {
        let Some((tree_root, form_owner, name)) = self.radio_group_key(handle) else {
            return Vec::new();
        };
        self.collect_matching_elements(tree_root, true, |candidate| {
            self.node(candidate)
                .and_then(Node::as_element)
                .is_some_and(|candidate_element| {
                    candidate_element.is_html_input()
                        && candidate_element.input_type() == InputType::Radio
                        && candidate_element.attribute_ns("", "name") == Some(name)
                        && self.form_control_owner(candidate) == form_owner
                })
        })
    }

    pub fn select_option_elements(&self, select_handle: DomHandle) -> Vec<DomHandle> {
        self.dom.select_option_elements(select_handle)
    }

    pub fn select_selected_option_elements(&self, select_handle: DomHandle) -> Vec<DomHandle> {
        self.dom.select_selected_option_elements(select_handle)
    }
}

fn is_listed_form_control_element(element: &Element) -> bool {
    if element.namespace() != "http://www.w3.org/1999/xhtml" {
        return false;
    }

    match element.local_name() {
        "input" => element.input_type() != InputType::Image,
        _ => {
            is_builtin_reassociateable_form_associated_element(element)
                || element.is_form_associated_custom_element()
        }
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;
    use crate::native::NativeDom;

    fn host_with_select(attribute: &str, native: bool) -> (DomHost, DomHandle) {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://select-namespace.test/").unwrap(),
        ));
        let select = host.create_element("select");
        assert!(host.append_child(host.document_handle(), select));
        host.set_attribute_ns(
            select,
            Some("urn:foreign"),
            None,
            attribute,
            if attribute == "size" { "2" } else { "" },
        );
        if native {
            host.set_attribute_ns(
                select,
                None,
                None,
                attribute,
                if attribute == "size" { "2" } else { "" },
            );
        }
        (host, select)
    }

    #[test]
    fn select_size_changes_preserve_an_implicit_first_option() {
        for namespaced_setter in [false, true] {
            let mut host = DomHost::from_dom(NativeDom::new_html(
                url::Url::parse("https://select-attributes.test/").unwrap(),
            ));
            let select = host.create_element("select");
            let first = host.create_element("option");
            let second = host.create_element("option");
            assert!(host.append_child(host.document_handle(), select));
            assert!(host.append_child(select, first));
            assert!(host.append_child(select, second));
            assert_eq!(host.select_selected_option_elements(select), [first]);

            if namespaced_setter {
                assert!(host.set_attribute_ns(select, None, None, "size", "2"));
            } else {
                assert!(host.set_attribute(select, "size", "2"));
            }
            assert_eq!(host.select_selected_option_elements(select), [first]);
            assert!(
                !host
                    .node(first)
                    .and_then(Node::as_element)
                    .unwrap()
                    .selected_dirty()
            );
        }
    }

    #[test]
    fn select_default_selection_ignores_foreign_namespace_size() {
        for native in [false, true] {
            let (mut host, select) = host_with_select("size", native);
            let first = host.create_element("option");
            let second = host.create_element("option");
            assert!(host.append_child(select, first));
            assert!(host.append_child(select, second));
            let expected = if native { vec![] } else { vec![first] };
            assert_eq!(host.select_selected_option_elements(select), expected);
            assert_eq!(host.dom().select_selected_option_elements(select), expected);
            assert_eq!(
                host.get_attribute_ns(select, Some("urn:foreign"), "size"),
                Some("2".to_owned())
            );
        }
    }

    #[test]
    fn select_attribute_changes_preserve_the_current_option() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://select-attributes.test/").unwrap(),
        ));
        let select = host.create_element("select");
        let first = host.create_element("option");
        let second = host.create_element("option");
        assert!(host.append_child(host.document_handle(), select));
        assert!(host.append_child(select, first));
        assert!(host.append_child(select, second));
        assert_eq!(host.select_selected_option_elements(select), [first]);

        let effects = host.set_attribute_effects(first, "disabled", "");
        assert!(effects.selectedcontent_updates().is_empty());
        assert_eq!(host.select_selected_option_elements(select), [first]);
        let effects = host.set_attribute_effects(select, "size", "2");
        assert!(effects.selectedcontent_updates().is_empty());
        assert_eq!(host.select_selected_option_elements(select), [first]);

        host.set_attribute(first, "selected", "");
        let effects = host.set_attribute_effects(second, "selected", "");
        assert_eq!(effects.selectedcontent_updates(), [select]);
        let effects = host.set_attribute_effects(first, "selected", "selected");
        assert!(effects.selectedcontent_updates().is_empty());
        assert_eq!(host.select_selected_option_elements(select), [second]);
    }

    #[test]
    fn select_single_selection_ignores_foreign_namespace_multiple() {
        for native in [false, true] {
            let (mut host, select) = host_with_select("multiple", native);
            let first = host.create_element("option");
            let second = host.create_element("option");
            host.set_attribute(first, "selected", "");
            host.set_attribute(second, "selected", "");
            assert!(host.append_child(select, first));
            assert!(host.append_child(select, second));
            let expected = if native {
                vec![first, second]
            } else {
                vec![second]
            };
            assert_eq!(host.select_selected_option_elements(select), expected);
            assert_eq!(host.dom().select_selected_option_elements(select), expected);
            host.set_attribute(first, "selected", "again");
            assert_eq!(host.select_selected_option_elements(select), expected);
            assert_eq!(host.dom().select_selected_option_elements(select), expected);

            host.remove_attribute(first, "selected");
            host.set_attribute(first, "selected", "");
            let expected = if native {
                vec![first, second]
            } else {
                vec![first]
            };
            assert_eq!(host.select_selected_option_elements(select), expected);
            assert_eq!(host.dom().select_selected_option_elements(select), expected);
            assert_eq!(
                host.get_attribute_ns(select, Some("urn:foreign"), "multiple"),
                Some("".to_owned())
            );
        }
    }
}
