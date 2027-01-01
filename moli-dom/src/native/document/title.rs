use std::sync::OnceLock;

use super::{DocumentTitleSetterTarget, NativeDom, NativeNodeId};

/// Owned by one Document. Parsing may append several runs before anyone
/// reads the title, so normalize its direct text children on first use.
#[derive(Debug, Clone)]
pub(super) struct DocumentTitle {
    element: NativeNodeId,
    text: OnceLock<String>,
}

impl NativeDom {
    fn title(&self, document: NativeNodeId) -> Option<&DocumentTitle> {
        self.node(document)?
            .as_document()?
            .arena_state
            .title
            .as_ref()
    }

    pub fn document_title_element_for_document(
        &self,
        document: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.title(document).map(|title| title.element)
    }

    pub fn document_title(&self) -> String {
        self.document_title_for_document(self.document_node_id)
    }

    pub fn document_title_for_document(&self, document: NativeNodeId) -> String {
        self.document_title_text(document).to_owned()
    }

    /// The current document title, with HTML whitespace collapsed across
    /// adjacent text runs. Reading it never acknowledges a pending change.
    pub fn document_title_text(&self, document: NativeNodeId) -> &str {
        let Some(title) = self.title(document) else {
            return "";
        };
        title.text.get_or_init(|| {
            let mut value = String::new();
            let mut space = false;
            for ch in self.child_text_runs(title.element).flat_map(str::chars) {
                if ch.is_ascii_whitespace() {
                    space = !value.is_empty();
                } else {
                    if space {
                        value.push(' ');
                        space = false;
                    }
                    value.push(ch);
                }
            }
            value
        })
    }

    fn set_title_element(&mut self, document: NativeNodeId, element: Option<NativeNodeId>) {
        let doc = self
            .node_mut_preserving_text(document)
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("title belongs to a Document");
        doc.arena_state.title = element.map(|element| DocumentTitle {
            element,
            text: OnceLock::new(),
        });
        self.title_dirty |= document == self.document_node_id;
    }

    pub(in crate::native) fn title_inserted(
        &mut self,
        document: NativeNodeId,
        element: NativeNodeId,
    ) {
        let Some(root) = self.document_element_handle_for_document(document) else {
            return;
        };
        let valid = if self
            .element(root)
            .is_some_and(|root| root.is_svg_element("svg"))
        {
            self.parent_node(element) == Some(root)
                && self
                    .element(element)
                    .is_some_and(|el| el.is_svg_element("title"))
        } else {
            self.is_html_element_named(element, "title")
                && (root == element || self.is_ancestor(root, element))
        };
        if valid
            && self
                .document_title_element_for_document(document)
                .is_none_or(|current| self.handle_precedes(element, current))
        {
            self.set_title_element(document, Some(element));
        }
    }

    pub(in crate::native) fn title_removed(
        &mut self,
        document: NativeNodeId,
        element: NativeNodeId,
    ) {
        if self.document_title_element_for_document(document) != Some(element) {
            return;
        }
        // The subtree is already unlinked. Only losing the selected element
        // requires a search for the next title in document order.
        let next = self
            .document_element_handle_for_document(document)
            .and_then(|root| {
                if self.element(root)?.is_svg_element("svg") {
                    self.find_child(root, |id| {
                        self.element(id)
                            .is_some_and(|el| el.is_svg_element("title"))
                    })
                } else {
                    self.first_html_title_in_tree_order_for_document(document)
                }
            });
        self.set_title_element(document, next);
    }

    pub(in crate::native) fn title_children_changed(
        &mut self,
        parent: NativeNodeId,
        owner: Option<NativeNodeId>,
    ) {
        if let Some(document) = owner
            && self.document_title_element_for_document(document) == Some(parent)
        {
            // Even an uninitialized text slot may be shared with an older
            // snapshot whose text nodes occupy another storage chunk.
            self.set_title_element(document, Some(parent));
        }
    }

    pub fn document_title_setter_target_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<DocumentTitleSetterTarget> {
        let root = self.document_element_handle_for_document(document_node_id)?;
        let root_element = self.element(root)?;
        let title = self.document_title_element_for_document(document_node_id);
        if root_element.is_svg_element("svg") {
            return Some(
                title
                    .map(DocumentTitleSetterTarget::ExistingTitle)
                    .unwrap_or(DocumentTitleSetterTarget::PrependToSvgRoot(root)),
            );
        }

        if root_element.namespace() != "http://www.w3.org/1999/xhtml" {
            return None;
        }
        if let Some(title) = title {
            return Some(DocumentTitleSetterTarget::ExistingTitle(title));
        }
        if !root_element.is_html_element("html") {
            return None;
        }
        let head = self.find_child(root, |handle| {
            self.node(handle)
                .is_some_and(|node| node.is_html_element_named("head"))
        })?;
        Some(DocumentTitleSetterTarget::AppendToHtmlHead(head))
    }

    /// Returns the first HTML `<title>` element found in tree order under the
    /// document element. Spec: HTML §"the title element of the document".
    pub fn first_html_title_in_tree_order(&self) -> Option<NativeNodeId> {
        self.first_html_title_in_tree_order_for_document(self.document_node_id)
    }

    pub fn first_html_title_in_tree_order_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        let root = self.document_element_handle_for_document(document_node_id)?;
        self.light_subtree_handles(root, true)
            .find(|&id| self.is_html_element_named(id, "title"))
    }
}
