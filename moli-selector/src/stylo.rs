use std::collections::HashMap;

use selectors::{
    Element as SelectorsElement,
    matching::MatchingContext,
    parser::{Component, RelativeSelector},
    visitor::SelectorVisitor,
};
use style::{
    dom_apis::{
        MayUseInvalidation, QueryAll, QueryFirst, QuerySelectorAllResult, SelectorQuery,
        element_closest, element_matches, query_selector,
    },
    selector_parser::{NonTSPseudoClass, SelectorImpl},
    shared_lock::SharedRwLock,
};

use crate::{
    SelectorError,
    dom::{NodeId, native::DomHost},
};

/// Returns the shadow-including descendants whose heading levels can depend
/// on `root`'s heading attributes, including both shadow and light children.
pub fn stylo_heading_descendants(
    host: &DomHost,
    root: NodeId,
) -> impl Iterator<Item = NodeId> + '_ {
    query::heading_descendants(host, root)
}

/// Reports whether a DOM API selector contains a constraint validity pseudo-class,
/// including escaped names and pseudos nested inside functional selectors.
pub fn dom_api_selector_uses_validity_pseudo(selector: &str) -> bool {
    let Ok(Some(selectors)) = parse_dom_api_selector_list(selector) else {
        return false;
    };
    let mut visitor = ValidityPseudoVisitor { found: false };
    for selector in selectors.slice() {
        if !selector.visit(&mut visitor) {
            break;
        }
    }
    visitor.found
}

struct ValidityPseudoVisitor {
    found: bool,
}

impl SelectorVisitor for ValidityPseudoVisitor {
    type Impl = SelectorImpl;

    fn visit_simple_selector(&mut self, component: &Component<Self::Impl>) -> bool {
        self.found = matches!(
            component,
            Component::NonTSPseudoClass(
                NonTSPseudoClass::Valid
                    | NonTSPseudoClass::Invalid
                    | NonTSPseudoClass::UserValid
                    | NonTSPseudoClass::UserInvalid
            )
        );
        !self.found
    }

    fn visit_relative_selector_list(&mut self, selectors: &[RelativeSelector<Self::Impl>]) -> bool {
        selectors
            .iter()
            .all(|selector| selector.selector.visit(self))
    }
}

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

/// One read-only DOM API call. Stylo's nodes borrow the same atoms for the
/// duration of the call, and only native handles escape it.
pub(super) struct DomQuery<'a> {
    host: &'a DomHost,
    shared_lock: SharedRwLock,
    atom_cache: QueryAtomCache,
    validity_states: Option<&'a HashMap<NodeId, bool>>,
}

impl<'a> DomQuery<'a> {
    pub(super) fn new(host: &'a DomHost) -> Self {
        Self {
            host,
            shared_lock: SharedRwLock::read_only(),
            atom_cache: QueryAtomCache::default(),
            validity_states: None,
        }
    }

    pub(super) fn with_validity_states(mut self, states: &'a HashMap<NodeId, bool>) -> Self {
        self.validity_states = Some(states);
        self
    }

    fn node(&self, handle: NodeId) -> Option<QueryNode<'_>> {
        self.host.node(handle)?;
        Some(QueryNode::new(
            self.host,
            handle,
            &self.shared_lock,
            None,
            &self.atom_cache,
            self.validity_states,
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

    pub(super) fn query_selector(
        &self,
        root: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        let mut first = None;
        self.query::<QueryFirst>(root, selector, &mut first)?;
        Ok(first.map(QueryElement::handle))
    }

    pub(super) fn query_selector_all(
        &self,
        root: NodeId,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        let mut all = QuerySelectorAllResult::new();
        self.query::<QueryAll>(root, selector, &mut all)?;
        Ok(all.into_iter().map(QueryElement::handle).collect())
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

        // Stylo reads each candidate's local name for a type selector. Only a
        // walk past the first <p> can put "aside" in this query's atom cache.
        for selector in ["p", "body > p"] {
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
