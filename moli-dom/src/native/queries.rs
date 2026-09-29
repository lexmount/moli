use super::NativeDom;
use super::element::{Element, parse_html_non_negative_integer};
use super::node::{NativeNodeId, Node};
use crate::forms::{
    OptionDisabledAncestorStep, OptionNearestSelectStep, OptionNearestSelectTraversal,
    option_disabled_ancestor_step,
};
use selectors::attr::CaseSensitivity;

impl NativeDom {
    pub fn is_html_element_named(&self, node_id: NativeNodeId, local_name: &str) -> bool {
        self.node(node_id)
            .is_some_and(|node| node.is_html_element_named(local_name))
    }

    pub fn option_value(&self, node_id: NativeNodeId) -> Option<String> {
        let element = self.node(node_id).and_then(Node::as_element)?;
        if !element.is_html_option() {
            return None;
        }
        Some(element.option_value(self, node_id))
    }

    pub fn child_element_nodes(&self, root: NativeNodeId) -> Vec<NativeNodeId> {
        self.child_ids(root)
            .filter(|handle| self.node(*handle).and_then(Node::as_element).is_some())
            .collect()
    }

    pub fn elements_by_tag_name(
        &self,
        root: NativeNodeId,
        tag_name: &str,
        include_root: bool,
    ) -> Vec<NativeNodeId> {
        let is_html_document = self.node_document_is_html_document(root).unwrap_or(false);
        self.elements_by_tag_name_in_html_document(root, tag_name, include_root, is_html_document)
    }

    pub fn option_effectively_selected(&self, option_id: NativeNodeId) -> bool {
        let Some(option) = self.node(option_id).and_then(Node::as_element) else {
            return false;
        };
        if !option.is_html_option() {
            return false;
        }
        if let Some(select_id) = self.option_nearest_ancestor_select(option_id)
            && !self
                .element(select_id)
                .is_some_and(|select| select.has_attribute("multiple"))
        {
            return self
                .select_selected_option_elements(select_id)
                .contains(&option_id);
        }
        option.selected()
    }

    /// Iterate in tree order without collecting the rest of the options for
    /// a single indexed or named lookup. Mutation callers can take a snapshot.
    pub fn select_options(
        &self,
        select_id: NativeNodeId,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        let select = self.element(select_id).filter(|el| el.is_html_select());
        let html = self
            .node_document_is_html_document(select_id)
            .unwrap_or(false);
        select
            .into_iter()
            .flat_map(move |_| self.light_subtree_handles(select_id, false))
            .filter(move |&id| {
                self.element(id)
                    .is_some_and(|el| el.matches_tag_name_in_html_document("option", html))
                    && self.option_nearest_ancestor_select(id) == Some(select_id)
            })
    }

    pub fn select_option_count(&self, select_id: NativeNodeId) -> usize {
        if self.first_child(select_id).is_none() {
            return 0;
        }
        self.select_options(select_id).count()
    }

    pub fn select_option_elements(&self, select_id: NativeNodeId) -> Vec<NativeNodeId> {
        self.select_options(select_id).collect()
    }

    pub fn option_nearest_ancestor_select(&self, option_id: NativeNodeId) -> Option<NativeNodeId> {
        if !self
            .node(option_id)
            .and_then(Node::as_element)
            .is_some_and(Element::is_html_option)
        {
            return None;
        }

        self.nearest_ancestor_select(option_id, OptionNearestSelectTraversal::default())
    }

    pub fn optgroup_nearest_ancestor_select(
        &self,
        optgroup_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        if !self
            .node(optgroup_id)
            .and_then(Node::as_element)
            .is_some_and(|element| element.is_html_element("optgroup"))
        {
            return None;
        }

        self.nearest_ancestor_select(
            optgroup_id,
            OptionNearestSelectTraversal::starting_at_optgroup(),
        )
    }

    pub fn selectedcontent_nearest_ancestor_select(
        &self,
        selectedcontent_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        if !self
            .node(selectedcontent_id)
            .and_then(Node::as_element)
            .is_some_and(|element| element.is_html_element("selectedcontent"))
        {
            return None;
        }

        let mut nearest_select = None;
        let mut current = self.parent_node(selectedcontent_id);
        while let Some(parent) = current {
            let Some(element) = self.node(parent).and_then(Node::as_element) else {
                current = self.parent_node(parent);
                continue;
            };
            if element.is_html_option() || element.is_html_element("selectedcontent") {
                return None;
            }
            if element.is_html_select() {
                if nearest_select.is_some() {
                    return None;
                }
                nearest_select = Some(parent);
            }
            current = self.parent_node(parent);
        }
        nearest_select
    }

    pub fn select_selectedcontent_elements(&self, select_id: NativeNodeId) -> Vec<NativeNodeId> {
        if !self
            .node(select_id)
            .and_then(Node::as_element)
            .is_some_and(Element::is_html_select)
        {
            return Vec::new();
        }
        self.elements_by_tag_name(select_id, "selectedcontent", false)
            .into_iter()
            .filter(|selectedcontent| {
                self.selectedcontent_nearest_ancestor_select(*selectedcontent) == Some(select_id)
            })
            .collect()
    }

    fn nearest_ancestor_select(
        &self,
        element_id: NativeNodeId,
        mut traversal: OptionNearestSelectTraversal,
    ) -> Option<NativeNodeId> {
        let mut current = self.parent_node(element_id);
        while let Some(parent) = current {
            let Some(element) = self.node(parent).and_then(Node::as_element) else {
                current = self.parent_node(parent);
                continue;
            };
            match traversal.visit_ancestor(element.namespace(), element.local_name()) {
                OptionNearestSelectStep::Continue => {}
                OptionNearestSelectStep::Select => return Some(parent),
                OptionNearestSelectStep::Blocked => return None,
            }
            current = self.parent_node(parent);
        }
        None
    }

    pub fn option_is_disabled(&self, option_id: NativeNodeId) -> bool {
        let Some(option) = self.node(option_id).and_then(Node::as_element) else {
            return false;
        };
        if !option.is_html_option() {
            return false;
        }
        if option.has_attribute("disabled") {
            return true;
        }

        let mut current = self.parent_node(option_id);
        while let Some(parent) = current {
            let Some(element) = self.node(parent).and_then(Node::as_element) else {
                current = self.parent_node(parent);
                continue;
            };
            match option_disabled_ancestor_step(
                element.namespace(),
                element.local_name(),
                element.has_attribute("disabled"),
            ) {
                OptionDisabledAncestorStep::Continue => {}
                OptionDisabledAncestorStep::Disabled(disabled) => return disabled,
            }
            current = self.parent_node(parent);
        }
        false
    }

    pub fn select_selected_option_elements(&self, select_id: NativeNodeId) -> Vec<NativeNodeId> {
        let options = self.select_option_elements(select_id);
        let Some(select) = self.node(select_id).and_then(Node::as_element) else {
            return Vec::new();
        };
        if select.has_attribute("multiple") {
            return options
                .into_iter()
                .filter(|option_id| {
                    self.node(*option_id)
                        .and_then(Node::as_element)
                        .is_some_and(Element::selected)
                })
                .collect();
        }

        if let Some(selected) = options.iter().rev().copied().find(|option_id| {
            self.node(*option_id)
                .and_then(Node::as_element)
                .is_some_and(Element::selected)
        }) {
            return vec![selected];
        }

        if select.select_explicit_none() || select_display_size(select) != 1 {
            return Vec::new();
        }

        options
            .into_iter()
            .find(|option_id| !self.option_is_disabled(*option_id))
            .into_iter()
            .collect()
    }

    pub fn select_placeholder_label_option(&self, select_id: NativeNodeId) -> Option<NativeNodeId> {
        let select = self.node(select_id)?.as_element()?;
        if !select.has_attribute("required") || select_display_size(select) != 1 {
            return None;
        }
        let first = *self.select_option_elements(select_id).first()?;
        if !self.option_value(first)?.is_empty() {
            return None;
        }
        let has_optgroup =
            std::iter::successors(self.parent_node(first), |parent| self.parent_node(*parent))
                .take_while(|&ancestor| ancestor != select_id)
                .any(|ancestor| self.is_html_element_named(ancestor, "optgroup"));
        (!has_optgroup).then_some(first)
    }

    pub fn elements_by_tag_name_in_html_document(
        &self,
        root: NativeNodeId,
        tag_name: &str,
        include_root: bool,
        is_html_document: bool,
    ) -> Vec<NativeNodeId> {
        self.collect_matching_elements(root, include_root, |element, _| {
            element.matches_tag_name_in_html_document(tag_name, is_html_document)
        })
    }

    pub fn elements_by_tag_name_ns(
        &self,
        root: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
        include_root: bool,
    ) -> Vec<NativeNodeId> {
        self.collect_matching_elements(root, include_root, |element, _| {
            element.matches_tag_name_ns(namespace, local_name)
        })
    }

    pub fn elements_by_class_name(
        &self,
        root: NativeNodeId,
        class_name: &str,
        include_root: bool,
    ) -> Vec<NativeNodeId> {
        let document = self.node(root).and_then(|node| {
            node.as_document().or_else(|| {
                self.node(node.owner_document()?)
                    .and_then(Node::as_document)
            })
        });
        let case_sensitivity = if document.is_some_and(|document| document.is_quirks_mode()) {
            CaseSensitivity::AsciiCaseInsensitive
        } else {
            CaseSensitivity::CaseSensitive
        };
        self.collect_matching_elements(root, include_root, |element, _| {
            element.matches_class_names_with_case_sensitivity(class_name, case_sensitivity)
        })
    }

    pub fn elements_by_name(
        &self,
        root: NativeNodeId,
        name: &str,
        include_root: bool,
    ) -> Vec<NativeNodeId> {
        self.collect_matching_elements(root, include_root, |element, _| element.matches_name(name))
    }

    pub fn node_document_is_html_document(&self, node_id: NativeNodeId) -> Option<bool> {
        let node = self.node(node_id)?;
        if let Some(document) = node.as_document() {
            return Some(document.is_html_document());
        }
        let owner_document = node.owner_document()?;
        self.node(owner_document)
            .and_then(Node::as_document)
            .map(|document| document.is_html_document())
    }

    /// Visits the ordinary descendants of a node in tree order.
    pub fn light_subtree_handles(
        &self,
        root: NativeNodeId,
        include_root: bool,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        let first = self.node(root).and_then(|node| {
            if include_root {
                Some(root)
            } else {
                node.first_child()
            }
        });
        std::iter::successors(first, move |&handle| {
            if let Some(child) = self.first_child(handle) {
                return Some(child);
            }
            let mut current = handle;
            while current != root {
                if let Some(sibling) = self.next_sibling(current) {
                    return Some(sibling);
                }
                current = self.parent_node(current)?;
            }
            None
        })
    }

    pub fn node_document_scripting_enabled(&self, node_id: NativeNodeId) -> Option<bool> {
        let node = self.node(node_id)?;
        if let Some(document) = node.as_document() {
            return Some(document.scripting_enabled());
        }
        let owner_document = node.owner_document()?;
        self.node(owner_document)
            .and_then(Node::as_document)
            .map(|document| document.scripting_enabled())
    }

    pub(crate) fn light_subtree_handles(
        &self,
        root: NativeNodeId,
        include_root: bool,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        let first = self.node(root).and_then(|node| {
            if include_root {
                Some(root)
            } else {
                node.first_child()
            }
        });
        std::iter::successors(first, move |&handle| {
            if let Some(child) = self.first_child(handle) {
                return Some(child);
            }
            let mut current = handle;
            while current != root {
                if let Some(sibling) = self.next_sibling(current) {
                    return Some(sibling);
                }
                current = self.parent_node(current)?;
            }
            None
        })
    }

    pub(super) fn collect_matching_elements(
        &self,
        root: NativeNodeId,
        include_root: bool,
        mut predicate: impl FnMut(&Element, NativeNodeId) -> bool,
    ) -> Vec<NativeNodeId> {
        let mut out = Vec::new();
        for handle in self.light_subtree_handles(root, include_root) {
            if let Some(element) = self.node(handle).and_then(Node::as_element)
                && predicate(element, handle)
            {
                out.push(handle);
            }
        }
        out
    }
}

/// HTML display size, including the default for a missing or invalid size attribute.
pub fn select_display_size(select: &Element) -> u32 {
    select
        .attribute("size")
        .and_then(parse_html_non_negative_integer)
        .unwrap_or_else(|| {
            if select.has_attribute("multiple") {
                4
            } else {
                1
            }
        })
}
