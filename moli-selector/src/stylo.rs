use selectors::{Element as SelectorsElement, matching::MatchingContext};
use style::{
    dom_apis::{
        MayUseInvalidation, QueryFirst, SelectorQuery, element_closest, element_matches,
        query_selector,
    },
    shared_lock::SharedRwLock,
};

use crate::{
    SelectorError,
    dom::{
        NodeId,
        native::{DomHost, NodeRef},
    },
};

mod atoms;
mod invalidation;
mod layout_context;
mod presentation;
mod presentational_hints;
mod query;
mod selector_parse;
mod style_traversal;
use atoms::QueryAtomCache;
pub use invalidation::{
    StyleMutationSnapshots, stylo_shadow_root_host_participates_in_style_scope,
};
pub use layout_context::{StyloLayoutThreadGuard, layout_style_context};
pub use presentation::attribute_affects_presentational_hints;
use query::{QueryElement, QueryNode};
pub(crate) use selector_parse::parse_dom_api_selector_list;
pub use style_traversal::{
    InlineStyleSnapshot, QueryContainerSizes, ShadowCascadeMap, StyloDocument, StyloDomHostBinding,
    StyloDomStyleAdapter, StyloElement, StyloElementDataStore, StyloNode, StyloShadowRoot,
    StyloStylePath, computed_style_references_attribute,
};

impl Default for StyloDomStyleAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Consume matches while the selector adapter and tree are borrowed.
/// Clients choose whether the result needs a native ID.
struct VisitMatches<'v> {
    visit: &'v mut dyn FnMut(NodeRef<'_>),
    empty: bool,
}

impl<'a> SelectorQuery<QueryElement<'a>> for VisitMatches<'_> {
    type Output = Self;

    fn should_stop_after_first_match() -> bool {
        false
    }

    fn append_element(output: &mut Self, element: QueryElement<'a>) {
        output.empty = false;
        (output.visit)(element.position());
    }

    fn is_empty(output: &Self) -> bool {
        output.empty
    }
}

/// One read-only DOM API call. Adapters and their atoms stay local.
pub(super) struct DomQuery<'a> {
    host: &'a DomHost,
    shared_lock: SharedRwLock,
    atom_cache: QueryAtomCache,
    #[cfg(test)]
    type_candidates: std::cell::Cell<usize>,
}

impl<'a> DomQuery<'a> {
    pub(super) fn new(host: &'a DomHost) -> Self {
        Self {
            host,
            shared_lock: SharedRwLock::read_only(),
            atom_cache: QueryAtomCache::default(),
            #[cfg(test)]
            type_candidates: std::cell::Cell::new(0),
        }
    }

    fn node(&self, handle: NodeId) -> Option<QueryNode<'_>> {
        Some(QueryNode::new(
            self.host,
            self.host.dom().node_ref(handle)?,
            &self.shared_lock,
            None,
            &self.atom_cache,
        ))
    }

    fn element(&self, handle: NodeId) -> Option<QueryElement<'_>> {
        self.node(handle)?.as_element()
    }

    fn query<'q, Q>(
        &'q self,
        root: NodeId,
        selector: &str,
        results: &mut Q::Output,
    ) -> Result<(), SelectorError>
    where
        Q: SelectorQuery<QueryElement<'q>>,
    {
        let Some(root) = self.node(root) else {
            return Ok(());
        };
        if let Some(list) = parse_dom_api_selector_list(selector)? {
            query_selector::<QueryElement<'_>, Q>(root, &list, results, MayUseInvalidation::No);
        }
        Ok(())
    }

    /// A lower-case ASCII type selector has the same local name in
    /// both HTML and case-sensitive matching. A bare name is unrestricted
    /// by namespace. Escapes, prefixes, mixed case and compound selectors
    /// still need the full CSS parser and matching context.
    fn type_matches<'q>(
        &'q self,
        root: NodeId,
        selector: &'q str,
    ) -> Option<impl Iterator<Item = NodeRef<'q>> + 'q> {
        let any = selector == "*";
        if !any
            && !(selector
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_lowercase)
                && selector
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')))
        {
            return None;
        }
        let root = self.host.dom().node_ref(root)?;
        Some(root.descendants().filter(move |node| {
            #[cfg(test)]
            self.type_candidates.set(self.type_candidates.get() + 1);
            node.data()
                .as_element()
                .is_some_and(|element| any || element.local_name() == selector)
        }))
    }

    pub(super) fn query_selector(
        &self,
        root: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        Ok(self.first_match(root, selector)?.map(NodeRef::id))
    }

    pub(super) fn first_match<'q>(
        &'q self,
        root: NodeId,
        selector: &'q str,
    ) -> Result<Option<NodeRef<'q>>, SelectorError> {
        if let Some(mut matches) = self.type_matches(root, selector) {
            return Ok(matches.next());
        }
        let mut first = None;
        self.query::<QueryFirst>(root, selector, &mut first)?;
        Ok(first.map(QueryElement::position))
    }

    pub(super) fn query_selector_all(
        &self,
        root: NodeId,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        let mut all = Vec::new();
        self.visit_selector_all(root, selector, &mut |node| all.push(node.id()))?;
        Ok(all)
    }

    pub(super) fn visit_selector_all(
        &self,
        root: NodeId,
        selector: &str,
        visit: &mut dyn FnMut(NodeRef<'_>),
    ) -> Result<(), SelectorError> {
        if let Some(matches) = self.type_matches(root, selector) {
            matches.for_each(visit);
            return Ok(());
        }
        self.query::<VisitMatches>(root, selector, &mut VisitMatches { visit, empty: true })
    }

    pub(super) fn matches(&self, handle: NodeId, selector: &str) -> Result<bool, SelectorError> {
        let Some(selector_list) = parse_dom_api_selector_list(selector)? else {
            return Ok(false);
        };
        let Some(element) = self.element(handle) else {
            return Ok(false);
        };
        Ok(element_matches(
            &element,
            &selector_list,
            element.read_quirks_mode(),
        ))
    }

    pub(super) fn matches_with_scope(
        &self,
        handle: NodeId,
        selector: &str,
        scope_root: NodeId,
    ) -> Result<bool, SelectorError> {
        let Some(selector_list) = parse_dom_api_selector_list(selector)? else {
            return Ok(false);
        };
        let Some(element) = self.element(handle) else {
            return Ok(false);
        };
        let Some(scope_element) = self.element(scope_root) else {
            return Ok(false);
        };
        let mut selector_caches = selectors::matching::SelectorCaches::default();
        let mut context = MatchingContext::new(
            selectors::matching::MatchingMode::Normal,
            None,
            &mut selector_caches,
            element.read_quirks_mode(),
            selectors::matching::NeedsSelectorFlags::No,
            selectors::matching::MatchingForInvalidation::No,
        );
        context.scope_element = Some(scope_element.opaque());
        context.current_host = element.containing_shadow_host().map(|host| host.opaque());
        Ok(selectors::matching::matches_selector_list(
            &selector_list,
            &element,
            &mut context,
        ))
    }

    pub(super) fn closest(
        &self,
        handle: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        let Some(selector_list) = parse_dom_api_selector_list(selector)? else {
            return Ok(None);
        };
        let Some(element) = self.element(handle) else {
            return Ok(None);
        };
        Ok(
            element_closest(element, &selector_list, element.read_quirks_mode())
                .map(QueryElement::handle),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::DomQuery;
    use crate::dom::native::{DomHost, NativeDom};

    #[test]
    fn type_selector_visits_native_matches_in_stylo_order_across_namespaces() {
        let url = url::Url::parse("https://example.test/").unwrap();
        for dom in [NativeDom::new_html(url.clone()), NativeDom::new_xml(url)] {
            let mut host = DomHost::from_dom(dom);
            let root = host.create_element("div");
            for (namespace, name) in [
                (Some("http://www.w3.org/1999/xhtml"), "div"),
                (Some("http://www.w3.org/1999/xhtml"), "Div"),
                (Some("http://www.w3.org/2000/svg"), "div"),
                (Some("urn:example"), "prefix:div"),
                (None, "Div"),
                (None, "a-b_0"),
            ] {
                let child = host.create_element_ns(namespace, name).unwrap();
                let text = host.create_text_node("div");
                assert!(host.append_child(root, child));
                assert!(host.append_child(child, text));
            }
            let query = DomQuery::new(&host);
            for selector in [
                "div",
                "a-b_0",
                "*",
                "missing",
                "Div",
                "div, a-b_0",
                r"d\69 v",
            ] {
                let mut expected = Vec::new();
                query
                    .query::<super::VisitMatches>(
                        root,
                        selector,
                        &mut super::VisitMatches {
                            visit: &mut |node| expected.push(node.id()),
                            empty: true,
                        },
                    )
                    .unwrap();
                let mut visited = Vec::new();
                query
                    .visit_selector_all(root, selector, &mut |node| {
                        assert!(node.value().is_element());
                        visited.push(node.id());
                    })
                    .unwrap();
                assert_eq!(visited, expected, "{selector}");
                assert_eq!(
                    query.query_selector(root, selector).unwrap(),
                    expected.first().copied()
                );
                assert_eq!(query.query_selector_all(root, selector).unwrap(), expected);
            }
            for bad in ["", "0div", "p[", "div,", "div:"] {
                let error =
                    query.visit_selector_all(root, bad, &mut |_| panic!("invalid selector"));
                assert!(error.is_err(), "{bad}");
            }
        }
    }

    #[test]
    fn query_identity_follows_the_borrowed_tree_and_distinguishes_snapshots() {
        use std::hash::{BuildHasher, RandomState};
        use style::dom::TNode;

        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let root = host.create_element("div");
        let left = host.create_element("span");
        let right = host.create_element("span");
        assert!(host.append_child(root, left));
        assert!(host.append_child(root, right));

        let query = DomQuery::new(&host);
        let other = DomQuery::new(&host);
        let snapshot = DomHost::from_dom(host.dom().clone());
        let copy = DomQuery::new(&snapshot);
        let walked = query.node(root).unwrap().first_child().unwrap();
        let looked_up = other.node(left).unwrap();
        let sibling = walked.next_sibling().unwrap();
        let hashes = RandomState::new();
        assert_eq!(walked, looked_up);
        assert_eq!(walked.opaque(), looked_up.opaque());
        assert_eq!(hashes.hash_one(walked), hashes.hash_one(looked_up));
        assert_eq!(sibling, query.node(right).unwrap());
        assert_ne!(walked, sibling);
        assert_ne!(walked.opaque(), sibling.opaque());
        // The handles are unchanged and COW pages may still be shared.
        assert_ne!(walked, copy.node(left).unwrap());
    }

    #[test]
    fn detached_query_keeps_scope_and_tree_order_across_mixed_siblings() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let outer = host.create_element("div");
        let root = host.create_element("li");
        let first = host.create_element("li");
        let nested = host.create_element("li");
        let second = host.create_element("li");
        let outside = host.create_element("li");
        let text = host.create_text_node("gap");
        for node in [root, first, nested, second, outside] {
            assert!(host.set_attribute(node, "id", "dup"));
            assert!(host.set_attribute(node, "class", "row"));
        }
        assert!(host.append_child(outer, root));
        assert!(host.append_child(outer, outside));
        assert!(host.append_child(root, first));
        assert!(host.append_child(first, nested));
        assert!(host.append_child(root, text));
        assert!(host.append_child(root, second));

        let query = DomQuery::new(&host);
        for selector in ["li", ".row", "#dup", "li.row, #dup"] {
            assert_eq!(query.query_selector(root, selector).unwrap(), Some(first));
            assert_eq!(
                query.query_selector_all(root, selector).unwrap(),
                [first, nested, second]
            );
        }
        assert_eq!(
            query.query_selector_all(root, ":scope > li + li").unwrap(),
            [second]
        );
        assert_eq!(query.closest(nested, "li:has(> li)").unwrap(), Some(first));
    }

    #[test]
    fn query_selector_on_a_document_ends_its_walk_at_the_first_match() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let document = host.document_handle();
        let body = host.document_body_handle().unwrap();
        let first = host.create_element("p");
        let later = host.create_element("aside");
        let last = host.create_element("p");
        for child in [first, later, last] {
            assert!(host.append_child(body, child));
        }

        let one = DomQuery::new(&host);
        let all = DomQuery::new(&host);
        assert_eq!(one.query_selector(document, "p").unwrap(), Some(first));
        assert_eq!(
            all.query_selector_all(document, "p").unwrap(),
            [first, last]
        );
        // The native walk stops before the two trailing siblings and
        // needs no atom conversions for either form of query.
        assert!(one.type_candidates.get() > 0);
        assert_eq!(one.type_candidates.get() + 2, all.type_candidates.get());
        assert!(!one.atom_cache.contains_local_name("p"));
        assert!(!all.atom_cache.contains_local_name("aside"));

        // Whitespace forces the same type selector through Stylo. Only a
        // walk past the first <p> can put "aside" in its atom cache.
        for selector in ["p ", "body > p"] {
            let one = DomQuery::new(&host);
            assert_eq!(one.query_selector(document, selector).unwrap(), Some(first));
            assert!(one.atom_cache.contains_local_name("p"));
            assert!(!one.atom_cache.contains_local_name("aside"));

            let all = DomQuery::new(&host);
            assert_eq!(
                all.query_selector_all(document, selector).unwrap(),
                [first, last]
            );
            assert!(all.atom_cache.contains_local_name("aside"));
        }
    }
}
