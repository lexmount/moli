use crate::native::{NativeDom, NativeNodeId};

impl NativeDom {
    /// A successful pragma sets the document language until another is delivered,
    /// even if the original element leaves the tree.
    /// https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-language
    pub(crate) fn process_meta_language(&mut self, handle: NativeNodeId) -> Option<NativeNodeId> {
        let element = self.node(handle)?.as_element()?;
        if !element.is_html_element("meta")
            || !element
                .attribute("http-equiv")?
                .eq_ignore_ascii_case("content-language")
        {
            return None;
        }
        let content = element.attribute("content")?;
        if content.contains(',') {
            return None;
        }
        let candidate = content.split_ascii_whitespace().next()?;
        let owner = self.document_tree_owner(handle)?;
        let language = candidate.to_ascii_lowercase();
        let document = self.node_mut(owner)?.data_mut().as_document_mut()?;
        let changed = document.default_language() != Some(language.as_str());
        document.arena_state.pragma_default_language = Some(language.into_boxed_str());
        changed.then_some(owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::DomHost;

    #[test]
    fn content_language_uses_insertion_order_and_the_receiving_document() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://language.test/").unwrap(),
        ));
        host.reset_html_document_shell();
        let document = host.document_handle();
        host.set_document_default_language_for_handle(document, Some("en".into()));
        let body = host.document_body_handle().unwrap();
        let fragment = host.create_document_fragment();
        for content in ["fr", " \tDE-de\nmore", "it ,es", " "] {
            let meta = host.create_element("meta");
            host.set_attribute(meta, "http-equiv", "Content-Language");
            host.set_attribute(meta, "content", content);
            host.append_child(fragment, meta);
        }
        assert_eq!(
            host.document_default_language_for_handle(document),
            Some("en")
        );
        let changes = host.append_child_effects(body, fragment);
        assert_eq!(changes.style().document_language_changes(), &[document]);
        assert_eq!(
            host.document_default_language_for_handle(document),
            Some("de-de")
        );

        let first = host.first_child(body).unwrap();
        host.remove_child(body, first);
        let container = host.create_element("div");
        host.append_child(body, container);
        let root = host.attach_shadow_root(container, "open").unwrap();
        host.append_child(root, first);
        assert_eq!(
            host.document_default_language_for_handle(document),
            Some("de-de")
        );
        host.insert_before(body, first, host.first_child(body));
        assert_eq!(
            host.document_default_language_for_handle(document),
            Some("fr")
        );
        host.remove_child(body, first);
        let clone = host.clone_node(document, true).unwrap();
        assert_eq!(
            host.document_default_language_for_handle(clone),
            Some("de-de")
        );
        assert_eq!(
            host.document_default_language_for_handle(document),
            Some("fr")
        );
    }
}
