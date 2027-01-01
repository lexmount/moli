use std::sync::OnceLock;

use super::{DocumentTitleSetterTarget, NativeDom, NativeNodeId};

/// A new document has no title. A structural change clears the selection
/// until the next read. Text edits keep the selected element.
#[derive(Debug, Clone)]
pub(super) struct DocumentTitle {
    element: OnceLock<Option<NativeNodeId>>,
    text: OnceLock<String>,
}

impl Default for DocumentTitle {
    fn default() -> Self {
        Self {
            element: OnceLock::from(None),
            text: OnceLock::new(),
        }
    }
}

impl NativeDom {
    fn title(&self, document: NativeNodeId) -> Option<&DocumentTitle> {
        Some(&self.node(document)?.as_document()?.arena_state.title)
    }

    fn selected_title(
        &self,
        document: NativeNodeId,
        title: &DocumentTitle,
    ) -> Option<NativeNodeId> {
        *title.element.get_or_init(|| {
            let root = self.document_element_handle_for_document(document)?;
            if self.element(root)?.is_svg_element("svg") {
                self.find_child(root, |id| {
                    self.element(id)
                        .is_some_and(|el| el.is_svg_element("title"))
                })
            } else {
                self.first_html_title_under(root)
            }
        })
    }

    pub fn document_title_element_for_document(
        &self,
        document: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.selected_title(document, self.title(document)?)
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
            let Some(element) = self.selected_title(document, title) else {
                return String::new();
            };
            let mut value = String::new();
            let mut space = false;
            for ch in self.child_text_runs(element).flat_map(str::chars) {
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

    fn title_mut(&mut self, document: NativeNodeId) -> &mut DocumentTitle {
        self.title_dirty |= document == self.document_node_id;
        // Detach even an unread cache from older snapshots. The Document
        // and the edited node may live in different copy-on-write chunks.
        &mut self
            .node_mut_preserving_text(document)
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("title belongs to a Document")
            .arena_state
            .title
    }

    pub(in crate::native) fn invalidate_title_selection(&mut self, document: NativeNodeId) {
        let title = self.title_mut(document);
        title.element.take();
        title.text.take();
    }

    // A pending tree edit must stay lazy, even when a title is moved
    // repeatedly or its text changes before the next read.
    pub(in crate::native) fn could_be_document_title(
        &self,
        scope: NativeNodeId,
        element: NativeNodeId,
    ) -> bool {
        self.title(scope)
            .is_some_and(|title| title.element.get().is_none_or(|&id| id == Some(element)))
    }

    pub(in crate::native) fn title_children_changed(
        &mut self,
        parent: NativeNodeId,
        children: &[NativeNodeId],
    ) {
        let Some(node) = self.node(parent) else {
            return;
        };
        if node.is_document() {
            // Called before insertion or after removal. If a different
            // root is present, replaceWith may change title eligibility.
            if children.iter().any(|&id| self.element(id).is_some())
                && self.document_element_handle_for_document(parent).is_some()
            {
                self.invalidate_title_selection(parent);
            }
        } else if node.local_name() == Some("title") {
            // Disconnected documents still have a light tree. An adopted
            // node can already have a new owner while linked to the old tree.
            let document = if node.flags().in_document_tree() {
                node.owner_document()
            } else {
                self.document_tree_owner(parent)
            };
            if let Some(document) = document
                && self.could_be_document_title(document, parent)
            {
                self.title_mut(document).text.take();
            }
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
        self.first_html_title_under(root)
    }

    fn first_html_title_under(&self, root: NativeNodeId) -> Option<NativeNodeId> {
        self.light_subtree_handles(root, true)
            .find(|&id| self.is_html_element_named(id, "title"))
    }
}

#[test]
fn title_selection_is_lazy_across_structural_edits_and_caches_absence() {
    use crate::native::DomHost;
    let mut host = DomHost::from_dom(NativeDom::new_html(url::Url::parse("about:blank").unwrap()));
    host.reset_html_document_shell();
    let doc = host.document_handle();
    let head = host.document_head_handle().unwrap();
    let title = host.create_element("title");
    let selection = |host: &DomHost| host.dom().title(doc).unwrap().element.get().copied();
    host.append_child(head, title);
    assert_eq!(selection(&host), None);
    assert_eq!(host.document_title_element_for_document(doc), Some(title));
    host.set_text_content(title, "first");
    assert_eq!(selection(&host), Some(Some(title)));
    for _ in 0..3 {
        host.remove_child(head, title);
        assert_eq!(selection(&host), None);
        host.append_child(head, title);
    }
    host.remove_child(head, title);
    assert_eq!(host.document_title(), "");
    assert_eq!(selection(&host), Some(None));
}
