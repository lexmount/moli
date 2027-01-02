//! Selector engine integration for Moli documents.
//!
//! This crate wraps selector parsing, validation, and Stylo-backed querying on
//! top of the extracted DOM crate.

mod cssom_selector;
mod detached_stylo;
mod error;
mod stylo;

pub use cssom_selector::{
    GetComputedStylePseudoElement, get_computed_style_pseudo_element, parse_pseudo_element_selector,
};
pub use detached_stylo::{
    DetachedStyloSelectorHost, detached_stylo_selector_matches, detached_stylo_selector_query_all,
};
pub use error::{SelectorError, SelectorErrorKind};
pub use moli_dom as dom;
pub use moli_dom::native::{
    CssDirection, first_strong_text_direction, html_auto_directionality_root,
};
pub use stylo::StyloStylePath;
pub use stylo::{
    InlineStyleSnapshot, QueryContainerSizes, ShadowCascadeMap, StyleMutationSnapshots,
    StyloDocument, StyloDomHostBinding, StyloDomStyleAdapter, StyloElement, StyloLayoutThreadGuard,
    StyloNode, StyloShadowRoot, attribute_affects_presentational_hints,
    computed_style_references_attribute, dom_api_selector_uses_validity_pseudo,
    layout_style_context, stylo_heading_descendants,
    stylo_shadow_root_host_participates_in_style_scope,
};

use moli_dom::native::DomHost;
use moli_dom::{NodeId, native::NativeDom};
use std::collections::HashMap;
use stylo::DomQuery;

#[derive(Debug, Clone, Default)]
pub struct QueryEngine;

impl QueryEngine {
    fn host_for_document(document: &NativeDom) -> DomHost {
        DomHost::from_dom(document.clone())
    }

    pub fn query_selector_host(
        &self,
        host: &DomHost,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        self.query_selector_in_host(host, host.document_handle(), selector)
    }

    pub fn query_selector_all_host(
        &self,
        host: &DomHost,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        self.query_selector_all_in_host(host, host.document_handle(), selector)
    }

    pub fn query_selector_in_host(
        &self,
        host: &DomHost,
        root: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        DomQuery::new(host).query_selector(root, selector)
    }

    pub fn query_selector_in_host_with_validity_states(
        &self,
        host: &DomHost,
        root: NodeId,
        selector: &str,
        validity_states: &HashMap<NodeId, bool>,
    ) -> Result<Option<NodeId>, SelectorError> {
        DomQuery::new(host)
            .with_validity_states(validity_states)
            .query_selector(root, selector)
    }

    pub fn query_selector_all_in_host(
        &self,
        host: &DomHost,
        root: NodeId,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        DomQuery::new(host).query_selector_all(root, selector)
    }

    pub fn query_selector_all_in_host_with_validity_states(
        &self,
        host: &DomHost,
        root: NodeId,
        selector: &str,
        validity_states: &HashMap<NodeId, bool>,
    ) -> Result<Vec<NodeId>, SelectorError> {
        DomQuery::new(host)
            .with_validity_states(validity_states)
            .query_selector_all(root, selector)
    }

    pub fn matches_host(
        &self,
        host: &DomHost,
        node_id: NodeId,
        selector: &str,
    ) -> Result<bool, SelectorError> {
        DomQuery::new(host).matches(node_id, selector)
    }

    pub fn matches_host_with_validity_states(
        &self,
        host: &DomHost,
        node_id: NodeId,
        selector: &str,
        validity_states: &HashMap<NodeId, bool>,
    ) -> Result<bool, SelectorError> {
        DomQuery::new(host)
            .with_validity_states(validity_states)
            .matches(node_id, selector)
    }

    pub fn matches_with_scope_host(
        &self,
        host: &DomHost,
        node_id: NodeId,
        selector: &str,
        scope_root: NodeId,
    ) -> Result<bool, SelectorError> {
        DomQuery::new(host).matches_with_scope(node_id, selector, scope_root)
    }

    pub fn closest_host(
        &self,
        host: &DomHost,
        start: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        DomQuery::new(host).closest(start, selector)
    }

    pub fn closest_host_with_validity_states(
        &self,
        host: &DomHost,
        start: NodeId,
        selector: &str,
        validity_states: &HashMap<NodeId, bool>,
    ) -> Result<Option<NodeId>, SelectorError> {
        DomQuery::new(host)
            .with_validity_states(validity_states)
            .closest(start, selector)
    }

    pub fn query_selector(
        &self,
        document: &NativeDom,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        let host = Self::host_for_document(document);
        self.query_selector_host(&host, selector)
    }

    pub fn query_selector_all(
        &self,
        document: &NativeDom,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        let host = Self::host_for_document(document);
        self.query_selector_all_host(&host, selector)
    }

    pub fn query_selector_in(
        &self,
        document: &NativeDom,
        root: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        let host = Self::host_for_document(document);
        self.query_selector_in_host(&host, root, selector)
    }

    pub fn query_selector_all_in(
        &self,
        document: &NativeDom,
        root: NodeId,
        selector: &str,
    ) -> Result<Vec<NodeId>, SelectorError> {
        let host = Self::host_for_document(document);
        self.query_selector_all_in_host(&host, root, selector)
    }

    pub fn matches(
        &self,
        document: &NativeDom,
        node_id: NodeId,
        selector: &str,
    ) -> Result<bool, SelectorError> {
        let host = Self::host_for_document(document);
        self.matches_host(&host, node_id, selector)
    }

    pub fn matches_with_scope(
        &self,
        document: &NativeDom,
        node_id: NodeId,
        selector: &str,
        scope_root: NodeId,
    ) -> Result<bool, SelectorError> {
        let host = Self::host_for_document(document);
        self.matches_with_scope_host(&host, node_id, selector, scope_root)
    }

    pub fn closest(
        &self,
        document: &NativeDom,
        start: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, SelectorError> {
        let host = Self::host_for_document(document);
        self.closest_host(&host, start, selector)
    }
}

pub fn html_directionality(host: &DomHost, handle: NodeId) -> CssDirection {
    host.html_directionality(handle)
}

#[cfg(test)]
mod tests {
    use super::{QueryEngine, StyloDomStyleAdapter, html_auto_directionality_root};
    use crate::dom::native::{DomHost, NativeDom};
    use dom::ElementState;
    use selectors::{
        matching::{MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags},
        parser::{ParseRelative, SelectorList},
    };
    use style::dom::{TDocument, TElement};
    use style::{
        context::QuirksMode,
        selector_parser::SelectorParser,
        stylesheets::{Namespaces, Origin, UrlExtraData},
    };

    #[test]
    fn dom_api_selector_validation_rejects_digit_starting_class_names() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let host = DomHost::from_dom(NativeDom::new_html(url));
        let engine = QueryEngine;

        assert!(engine.query_selector_host(&host, ".5cm").is_err());
        assert!(engine.query_selector_host(&host, ".-5cm").is_err());
        assert!(engine.query_selector_host(&host, ".").is_err());
        assert!(engine.query_selector_host(&host, ". div").is_err());
        assert!(engine.query_selector_host(&host, "., div").is_err());
        assert!(engine.query_selector_host(&host, r#".\35 cm"#).is_ok());
        assert!(engine.query_selector_host(&host, r#".-\35 cm"#).is_ok());
        assert!(engine.query_selector_all_host(&host, "div, .5cm").is_err());
        assert!(
            engine
                .matches_host(&host, host.document_handle(), ".5cm")
                .is_err()
        );
    }

    #[test]
    fn dom_api_selectors_accept_duplicate_id_compounds() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "a"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, "div#a#a").unwrap(),
            Some(target)
        );
        assert_eq!(engine.query_selector_host(&host, "div#a#b").unwrap(), None);
    }

    #[test]
    fn dom_api_selectors_use_the_query_roots_owner_document_quirks_mode() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut dom = NativeDom::new_html(url);
        dom.node_mut(dom.document_node_id())
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("HTML DOM should have a Document")
            .set_quirks_mode(QuirksMode::Quirks);
        let mut host = DomHost::from_dom(dom);
        host.reset_html_document_shell();
        let main_document = host.document_handle();
        assert_eq!(
            host.document_quirks_mode_for_handle(main_document),
            Some(QuirksMode::Quirks)
        );

        let body = host.document_body_handle().unwrap();
        let container = host.create_element("div");
        let adopted_button = host.create_element("button");
        let remaining_button = host.create_element("button");
        assert!(host.set_attribute(adopted_button, "class", "Foo"));
        assert!(host.set_attribute(remaining_button, "class", "Foo"));
        assert!(host.append_child(container, adopted_button));
        assert!(host.append_child(container, remaining_button));
        assert!(host.append_child(body, container));

        let detached_document = host.create_detached_html_document();
        assert!(host.append_child(detached_document, adopted_button));
        assert_eq!(
            host.owner_document_handle(adopted_button),
            Some(detached_document)
        );

        let engine = QueryEngine;
        assert_eq!(
            engine
                .query_selector_in_host(&host, detached_document, ".Foo")
                .unwrap(),
            Some(adopted_button)
        );
        assert_eq!(
            engine
                .query_selector_in_host(&host, detached_document, ".foo")
                .unwrap(),
            None
        );
        assert_eq!(
            engine
                .query_selector_in_host(&host, container, ".foo")
                .unwrap(),
            Some(remaining_button)
        );
        assert!(!engine.matches_host(&host, adopted_button, ".foo").unwrap());
        assert!(
            engine
                .matches_host(&host, remaining_button, ".foo")
                .unwrap()
        );
    }

    #[test]
    fn deep_ancestor_filter_clears_after_returning_to_a_shallow_sibling() {
        use style::bloom::{StyleBloom, each_relevant_element_hash};
        use style::dom::TNode;

        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let mut deep = body;
        for _ in 0..260 {
            let child = host.create_element("div");
            assert!(host.append_child(deep, child));
            deep = child;
        }
        let sibling = host.create_element("span");
        assert!(host.append_child(body, sibling));

        let adapter = StyloDomStyleAdapter::new();
        adapter.with_bound_host(&host, |adapter| {
            let deep = adapter.element(&host, deep).unwrap();
            let sibling = adapter.element(&host, sibling).unwrap();
            let mut bloom = StyleBloom::new();
            bloom.rebuild(deep);
            each_relevant_element_hash(deep, |hash| {
                assert!(bloom.filter().might_contain_hash(hash));
            });

            bloom.insert_parents_recovering(sibling, sibling.as_node().depth());
            bloom.clear();
            each_relevant_element_hash(deep, |hash| {
                assert!(!bloom.filter().might_contain_hash(hash));
            });
        });
    }

    #[test]
    fn stylo_inheritance_crosses_shadow_roots_without_changing_selector_parents() {
        for mode in ["open", "closed"] {
            for connected in [false, true] {
                let url = url::Url::parse("https://example.test/").unwrap();
                let mut host = DomHost::from_dom(NativeDom::new_html(url));
                host.reset_html_document_shell();
                let body = host.document_body_handle().unwrap();
                let shadow_host = host.create_element("div");
                if connected {
                    assert!(host.append_child(body, shadow_host));
                }
                let root = host.attach_shadow_root(shadow_host, mode).unwrap();
                let child = host.create_element("span");
                let descendant = host.create_element("em");
                assert!(host.append_child(root, child));
                assert!(host.append_child(child, descendant));

                let adapter = StyloDomStyleAdapter::new();
                adapter.with_bound_host(&host, |adapter| {
                    let host_element = adapter.element(&host, shadow_host).unwrap();
                    let child = adapter.element(&host, child).unwrap();
                    let descendant = adapter.element(&host, descendant).unwrap();
                    assert!(selectors::Element::parent_element(&child).is_none());
                    assert_eq!(child.inheritance_parent(), Some(host_element));
                    assert_eq!(descendant.inheritance_parent(), Some(child));
                    assert_eq!(selectors::Element::parent_element(&descendant), Some(child));
                    assert_eq!(
                        host_element.inheritance_parent(),
                        connected.then(|| adapter.element(&host, body).unwrap()),
                    );
                });
            }
        }
    }

    #[test]
    fn masked_state_matches_full_snapshots_before_and_after_dom_changes() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let parent = host.create_element("h3");
        let input = host.create_element("input");
        let link = host.create_element("a");
        assert!(host.set_attribute(parent, "dir", "rtl"));
        assert!(host.set_attribute(parent, "contenteditable", "true"));
        assert!(host.set_attribute(link, "href", "/"));
        assert!(host.set_attribute(input, "disabled", ""));
        assert!(host.set_attribute(input, "required", ""));
        assert!(host.append_child(body, parent));
        assert!(host.append_child(parent, input));
        assert!(host.append_child(parent, link));

        let adapter = StyloDomStyleAdapter::new();
        let check = |host: &DomHost| {
            adapter.with_bound_host(host, |binding| {
                for id in [input, link, parent] {
                    let element = binding.element(host, id).unwrap();
                    let state = element.state();
                    assert_eq!(binding.computed_element_state(host, id), Some(state));
                    for mask in ElementState::all().iter().chain([
                        ElementState::empty(),
                        ElementState::RTL | ElementState::READONLY | ElementState::ENABLED,
                        ElementState::HEADING_LEVEL_BITS | ElementState::VISITED_OR_UNVISITED,
                    ]) {
                        assert_eq!(element.state_for_selector(mask), state & mask);
                    }
                }
                binding.computed_element_state(host, input).unwrap()
            })
        };
        assert!(check(&host).contains(ElementState::RTL | ElementState::DISABLED));
        assert!(host.remove_attribute(input, "disabled"));
        assert!(host.set_attribute(input, "dir", "ltr"));
        let state = check(&host);
        assert!(state.contains(ElementState::LTR | ElementState::ENABLED));
        assert!(!state.intersects(ElementState::RTL | ElementState::DISABLED));
    }

    #[test]
    fn stylo_style_adapter_exposes_dom_traits_and_document_bucketed_element_data() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("input");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.set_attribute(target, "class", "card selected"));
        assert!(host.set_attribute(target, "disabled", ""));
        assert!(host.append_child(body, target));
        let shadow_host = host.create_element("div");
        assert!(host.append_child(body, shadow_host));
        let shadow_root = host.attach_shadow_root(shadow_host, "open").unwrap();
        let shadow_child = host.create_element("span");
        assert!(host.append_child(shadow_root, shadow_child));
        let detached_document = host.create_detached_html_document();
        let detached_target = host.create_element("section");
        assert!(host.append_child(detached_document, detached_target));

        let adapter = StyloDomStyleAdapter::new();
        adapter.with_bound_host(&host, |adapter| {
            let document = adapter.document(&host);
            assert!(document.is_html_document());
            assert!(document.as_node().as_document().is_some());

            let element = adapter.element(&host, target).unwrap();
            assert!(element.is_html_element());
            assert_eq!(element.id().map(AsRef::as_ref), Some("target"));
            let mut classes = Vec::new();
            element.each_class(|class| classes.push(AsRef::<str>::as_ref(&class.0).to_owned()));
            assert_eq!(classes, vec!["card", "selected"]);
            assert!(element.state().contains(ElementState::DISABLED));

            assert!(
                adapter
                    .element(&host, shadow_host)
                    .unwrap()
                    .shadow_root()
                    .is_some()
            );
            assert!(
                adapter
                    .element(&host, shadow_child)
                    .unwrap()
                    .containing_shadow()
                    .is_some()
            );

            assert!(!element.has_data());
            unsafe {
                let _data = element.ensure_data();
            }
            assert!(element.has_data());
            assert!(adapter.has_element_data(target));
            assert_eq!(adapter.element_data_count(), 1);
            assert_eq!(adapter.element_side_table_document_count_for_test(), 1);

            let detached_element = adapter.element(&host, detached_target).unwrap();
            assert!(!detached_element.has_data());
            unsafe {
                let _data = detached_element.ensure_data();
            }
            assert!(detached_element.has_data());
            assert!(adapter.has_element_data(detached_target));
            assert_eq!(adapter.element_data_count(), 2);
            assert_eq!(adapter.element_side_table_document_count_for_test(), 2);

            unsafe {
                element.clear_data();
            }
            assert!(!element.has_data());
            assert!(!adapter.has_element_data(target));
            assert!(detached_element.has_data());
            assert!(adapter.has_element_data(detached_target));
            assert_eq!(adapter.element_data_count(), 1);
            assert_eq!(adapter.element_side_table_document_count_for_test(), 1);
        });
    }

    #[test]
    #[should_panic(expected = "style adapter host access must use the currently bound DomHost")]
    fn stylo_style_adapter_rejects_cross_host_access_in_release() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let other_host = DomHost::from_dom(NativeDom::new_html(url));
        let adapter = StyloDomStyleAdapter::new();

        adapter.with_bound_host(&host, |binding| {
            let _ = binding.document(&other_host);
        });
    }

    #[test]
    fn dom_api_selectors_apply_target_pseudo_class_from_document_url() {
        let url = url::Url::parse("https://example.test/page.html#foo%20bar").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "foo bar"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(target)
        );
        assert!(engine.matches_host(&host, target, ":target").unwrap());
    }

    #[test]
    fn dom_api_selectors_match_nth_child_structural_pseudo_classes() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let first = host.create_element("div");
        let second = host.create_element("div");
        let target = host.create_element("div");
        assert!(host.append_child(body, first));
        assert!(host.append_child(body, second));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        assert!(
            engine
                .matches_host(&host, target, "div:nth-child(3)")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, target, "div:nth-child(odd of :not(.c))")
                .unwrap()
        );
        // The index and offset fit in i32, but their difference does not.
        assert!(
            engine
                .matches_host(&host, second, "div:nth-child(3n-2147483647)")
                .unwrap()
        );
        assert_eq!(
            engine
                .query_selector_all_host(&host, "div:nth-of-type(3n-2147483647)")
                .unwrap(),
            vec![second]
        );
        assert!(host.set_attribute(second, "class", "c"));
        assert!(
            engine
                .matches_host(&host, first, "body > div:nth-child(odd of :not(.c))")
                .unwrap()
        );
        assert!(
            !engine
                .matches_host(&host, target, "body > div:nth-child(odd of :not(.c))")
                .unwrap()
        );
        assert_eq!(
            engine
                .query_selector_all_host(&host, "div:nth-child(3n-2147483647 of :not(.c))")
                .unwrap(),
            vec![target]
        );
    }

    #[test]
    fn dom_api_selectors_match_heading_pseudo_class() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let h1 = host.create_element("h1");
        let h2 = host.create_element("h2");
        let h7 = host.create_element("h7");
        let role_heading = host.create_element("p");
        let ancestor = host.create_element("section");
        let nested_h1 = host.create_element("h1");
        let subject = host.create_element("div");
        let offset_parent = host.create_element("section");
        let offset_h1 = host.create_element("h1");
        let reset_boundary = host.create_element("section");
        let nested_offset = host.create_element("div");
        let reset_h1 = host.create_element("h1");
        let shadow_host = host.create_element("section");
        let shadow_h1 = host.create_element("h1");
        let slot_container = host.create_element("div");
        let slot = host.create_element("slot");
        let slotted_h2 = host.create_element("h2");
        let modal_parent = host.create_element("div");
        let modal = host.create_element("dialog");
        let modal_h1 = host.create_element("h1");
        let aria_h1 = host.create_element("h1");
        assert!(host.set_attribute(role_heading, "role", "heading"));
        assert!(host.set_attribute(role_heading, "aria-level", "1"));
        assert!(host.set_attribute(ancestor, "id", "ancestor"));
        assert!(host.set_attribute(subject, "id", "subject"));
        assert!(host.set_attribute(offset_parent, "headingoffset", "3"));
        assert!(host.set_attribute(reset_boundary, "headingoffset", "2"));
        assert!(host.set_attribute(reset_boundary, "headingreset", ""));
        assert!(host.set_attribute(nested_offset, "headingoffset", "2"));
        assert!(host.set_attribute(shadow_host, "headingoffset", "1"));
        assert!(host.set_attribute(slot_container, "headingoffset", "1"));
        assert!(host.set_attribute(modal_parent, "headingoffset", "8"));
        assert!(host.set_attribute(aria_h1, "headingoffset", "8"));
        assert!(host.set_attribute(aria_h1, "aria-level", "3"));
        assert!(host.append_child(body, h1));
        assert!(host.append_child(body, h2));
        assert!(host.append_child(body, h7));
        assert!(host.append_child(body, role_heading));
        assert!(host.append_child(body, ancestor));
        assert!(host.append_child(ancestor, nested_h1));
        assert!(host.append_child(body, subject));
        assert!(host.append_child(body, offset_parent));
        assert!(host.append_child(offset_parent, offset_h1));
        assert!(host.append_child(body, reset_boundary));
        assert!(host.append_child(reset_boundary, nested_offset));
        assert!(host.append_child(nested_offset, reset_h1));
        assert!(host.append_child(body, shadow_host));
        let shadow_root = host.attach_shadow_root(shadow_host, "open").unwrap();
        assert!(host.append_child(shadow_root, shadow_h1));
        assert!(host.append_child(shadow_root, slot_container));
        assert!(host.append_child(slot_container, slot));
        assert!(host.append_child(shadow_host, slotted_h2));
        assert_eq!(
            crate::stylo_heading_descendants(&host, shadow_host).collect::<Vec<_>>(),
            [shadow_h1, slotted_h2]
        );
        assert!(
            crate::stylo_heading_descendants(&host, slot_container)
                .next()
                .is_none()
        );
        assert!(host.append_child(body, modal_parent));
        assert!(host.append_child(modal_parent, modal));
        assert!(host.append_child(modal, modal_h1));
        assert!(host.set_dialog_modal(modal, true));
        assert!(host.append_child(body, aria_h1));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, h1, ":heading").unwrap());
        assert!(engine.matches_host(&host, h1, ":heading(1)").unwrap());
        assert!(!engine.matches_host(&host, h1, ":heading(2)").unwrap());
        assert!(engine.matches_host(&host, h2, ":heading(1, 2)").unwrap());
        assert!(!engine.matches_host(&host, h7, ":heading").unwrap());
        assert!(
            !engine
                .matches_host(&host, role_heading, ":heading(1)")
                .unwrap()
        );
        assert_eq!(
            engine.query_selector_host(&host, ":heading(2)").unwrap(),
            Some(h2)
        );
        assert_eq!(
            engine.query_selector_host(&host, ":heading(0, 7)").unwrap(),
            None
        );
        assert!(
            engine
                .matches_host(&host, subject, "#ancestor:has(:heading(1)) ~ #subject")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, offset_h1, ":heading(4)")
                .unwrap()
        );
        assert!(host.set_attribute(offset_parent, "headingoffset", "5"));
        assert!(
            engine
                .matches_host(&host, offset_h1, ":heading(6)")
                .unwrap()
        );
        assert!(engine.matches_host(&host, reset_h1, ":heading(5)").unwrap());
        assert!(
            engine
                .matches_host(&host, shadow_h1, ":heading(2)")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, slotted_h2, ":heading(3)")
                .unwrap()
        );
        assert!(engine.matches_host(&host, modal_h1, ":heading(9)").unwrap());
        assert!(host.set_attribute(modal, "headingreset", ""));
        assert!(engine.matches_host(&host, modal_h1, ":heading(1)").unwrap());
        assert!(engine.matches_host(&host, aria_h1, ":heading(9)").unwrap());
        assert!(engine.query_selector_host(&host, ":heading()").is_err());
        assert!(engine.query_selector_host(&host, ":heading(2n)").is_err());
    }

    #[test]
    fn dom_api_selectors_match_custom_state_pseudo_class() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let subject = host.create_element("section");
        let target = host.create_element("x-stateful");
        assert!(host.append_child(body, subject));
        assert!(host.append_child(subject, target));

        let engine = QueryEngine;
        assert!(
            !engine
                .matches_host(&host, target, ":state(--active)")
                .unwrap()
        );
        assert!(
            !engine
                .matches_host(&host, subject, "section:has(:state(--active))")
                .unwrap()
        );

        assert!(host.insert_custom_state(target, "--active"));
        assert!(
            engine
                .matches_host(&host, target, ":state(--active)")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, subject, "section:has(:state(--active))")
                .unwrap()
        );
        assert_eq!(
            engine
                .query_selector_host(&host, ":state(--active)")
                .unwrap(),
            Some(target)
        );

        assert!(host.remove_custom_state(target, "--active"));
        assert!(
            !engine
                .matches_host(&host, target, ":state(--active)")
                .unwrap()
        );
    }

    #[test]
    fn dom_api_selectors_match_media_pseudo_classes() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let subject = host.create_element("section");
        let video = host.create_element("video");
        assert!(host.append_child(body, subject));
        assert!(host.append_child(subject, video));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, video, ":paused").unwrap());
        assert!(!engine.matches_host(&host, video, ":playing").unwrap());
        assert!(
            engine
                .matches_host(&host, subject, "section:has(:paused)")
                .unwrap()
        );

        assert!(host.set_media_paused(video, false));
        assert!(!engine.matches_host(&host, video, ":paused").unwrap());
        assert!(engine.matches_host(&host, video, ":playing").unwrap());
        assert!(
            engine
                .matches_host(&host, subject, "section:has(:playing)")
                .unwrap()
        );

        assert!(host.set_media_muted(video, true));
        assert!(engine.matches_host(&host, video, ":muted").unwrap());
        assert!(host.set_media_seeking(video, true));
        assert!(engine.matches_host(&host, video, ":seeking").unwrap());
    }

    #[test]
    fn stylo_style_element_matches_nth_child_of_selector_list() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let section = host.create_element("section");
        let first = host.create_element("div");
        let middle = host.create_element("div");
        let target = host.create_element("div");
        assert!(host.set_attribute(middle, "class", "c"));
        assert!(host.append_child(body, section));
        assert!(host.append_child(section, first));
        assert!(host.append_child(section, middle));
        assert!(host.append_child(section, target));

        let selector = "section > div:nth-child(odd of :not(.c))";
        let namespaces = Namespaces::default();
        let url_data = UrlExtraData::from(url);
        let parser = SelectorParser {
            stylesheet_origin: Origin::Author,
            namespaces: &namespaces,
            url_data: &url_data,
            for_supports_rule: false,
        };
        let input = selector;
        let selectors = SelectorList::parse(
            &parser,
            &mut cssparser::Parser::new(input),
            ParseRelative::No,
        )
        .expect("style selector should parse");
        let adapter = StyloDomStyleAdapter::new();
        adapter.with_bound_host(&host, |adapter| {
            let first = adapter.element(&host, first).unwrap();
            let target = adapter.element(&host, target).unwrap();
            let mut selector_caches = selectors::matching::SelectorCaches::default();
            let mut context = MatchingContext::new(
                MatchingMode::Normal,
                None,
                &mut selector_caches,
                QuirksMode::NoQuirks,
                NeedsSelectorFlags::No,
                MatchingForInvalidation::No,
            );
            assert!(selectors::matching::matches_selector_list(
                &selectors,
                &first,
                &mut context
            ));
            assert!(!selectors::matching::matches_selector_list(
                &selectors,
                &target,
                &mut context
            ));
        });
    }

    #[test]
    fn dom_api_selectors_apply_target_pseudo_class_from_utf8_fragment() {
        let url = url::Url::parse("https://example.test/page.html#%E4%BD%A0").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "你"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(target)
        );
    }

    #[test]
    fn dom_api_selectors_apply_target_state_for_complex_selectors() {
        let url = url::Url::parse("https://example.test/page.html#target").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("section");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.set_attribute(target, "class", "hit"));
        assert!(host.set_attribute(target, "data-x", "ok"));
        let child = host.create_element("p");
        assert!(host.append_child(target, child));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine
                .query_selector_host(&host, "section.hit[data-x]:target")
                .unwrap(),
            Some(target)
        );
        assert_eq!(
            engine.query_selector_host(&host, ":target > p").unwrap(),
            Some(child)
        );
        assert!(!engine.matches_host(&host, target, ":not(:target)").unwrap());
    }

    #[test]
    fn dom_api_selectors_update_target_state_when_fragment_changes() {
        let url = url::Url::parse("https://example.test/page.html#first").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let first = host.create_element("div");
        let second = host.create_element("div");
        assert!(host.set_attribute(first, "id", "first"));
        assert!(host.set_attribute(second, "id", "second"));
        assert!(host.append_child(body, first));
        assert!(host.append_child(body, second));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, first, ":target").unwrap());
        assert!(!engine.matches_host(&host, second, ":target").unwrap());

        host.set_document_url(url::Url::parse("https://example.test/page.html#second").unwrap());

        assert!(!engine.matches_host(&host, first, ":target").unwrap());
        assert!(engine.matches_host(&host, second, ":target").unwrap());
    }

    #[test]
    fn dom_api_selectors_retain_target_state_across_tree_changes() {
        let url = url::Url::parse("https://example.test/page.html#target").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, target, ":target").unwrap());

        assert!(host.set_attribute(target, "id", "renamed"));
        assert!(engine.matches_host(&host, target, ":target").unwrap());

        assert!(host.remove_child(body, target));
        assert!(engine.matches_host(&host, target, ":target").unwrap());
        assert_eq!(engine.query_selector_host(&host, ":target").unwrap(), None);

        let document = host.document_handle();
        let other_document = host.create_document(url::Url::parse("about:blank").unwrap());
        assert_eq!(host.adopt_node(other_document, target), Some(target));
        assert_eq!(host.document_target_element(document), Some(target));
        assert!(!engine.matches_host(&host, target, ":target").unwrap());

        let replacement = host.create_element("div");
        assert!(host.set_attribute(replacement, "id", "target"));
        assert!(host.append_child(body, replacement));
        assert!(!engine.matches_host(&host, replacement, ":target").unwrap());

        assert_eq!(host.adopt_node(document, target), Some(target));
        assert!(host.append_child(body, target));
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(target)
        );

        assert!(
            host.set_document_url(
                url::Url::parse("https://example.test/page.html#missing").unwrap()
            )
        );
        assert!(host.set_attribute(replacement, "id", "missing"));
        assert_eq!(engine.query_selector_host(&host, ":target").unwrap(), None);
    }

    #[test]
    fn dom_api_selectors_match_persistent_hover_state() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let menu = host.create_element("nav");
        let item = host.create_element("button");
        let sibling = host.create_element("button");
        assert!(host.append_child(menu, item));
        assert!(host.append_child(body, menu));
        assert!(host.append_child(body, sibling));

        let engine = QueryEngine;
        assert!(!engine.matches_host(&host, item, ":hover").unwrap());
        assert!(!engine.matches_host(&host, menu, ":hover").unwrap());

        assert!(host.set_hovered_element_handles(vec![item, menu, body]));
        assert!(engine.matches_host(&host, item, ":hover").unwrap());
        assert!(engine.matches_host(&host, menu, ":hover").unwrap());
        assert!(
            engine
                .matches_host(&host, menu, ":hover:has(> button:hover)")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, sibling, ":hover").unwrap());

        assert!(host.set_hovered_element_handles(vec![sibling, body]));
        assert!(!engine.matches_host(&host, item, ":hover").unwrap());
        assert!(!engine.matches_host(&host, menu, ":hover").unwrap());
        assert!(engine.matches_host(&host, sibling, ":hover").unwrap());

        assert!(host.remove_child(body, sibling));
        assert!(!engine.matches_host(&host, sibling, ":hover").unwrap());
        assert!(host.append_child(body, sibling));
        assert!(!engine.matches_host(&host, sibling, ":hover").unwrap());
    }

    #[test]
    fn dom_api_selectors_clear_target_state_for_empty_fragment_and_top() {
        let url = url::Url::parse("https://example.test/page.html#target").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, target, ":target").unwrap());

        host.set_document_url(url::Url::parse("https://example.test/page.html#").unwrap());
        assert_eq!(engine.query_selector_host(&host, ":target").unwrap(), None);
        assert!(!engine.matches_host(&host, target, ":target").unwrap());

        host.set_document_url(url::Url::parse("https://example.test/page.html#target").unwrap());
        assert!(engine.matches_host(&host, target, ":target").unwrap());

        host.set_document_url(url::Url::parse("https://example.test/page.html#top").unwrap());
        assert_eq!(engine.query_selector_host(&host, ":target").unwrap(), None);
        assert!(!engine.matches_host(&host, target, ":target").unwrap());
    }

    #[test]
    fn dom_api_selectors_resolve_target_raw_before_decoded_and_anchor_name() {
        let url = url::Url::parse("https://example.test/page.html#foo%20bar").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let raw = host.create_element("div");
        let decoded = host.create_element("div");
        assert!(host.set_attribute(raw, "id", "foo%20bar"));
        assert!(host.set_attribute(decoded, "id", "foo bar"));
        assert!(host.append_child(body, raw));
        assert!(host.append_child(body, decoded));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(raw)
        );

        let mut name_host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/page.html#legacy").unwrap(),
        ));
        name_host.reset_html_document_shell();
        let body = name_host.document_body_handle().unwrap();
        let anchor = name_host.create_element("a");
        assert!(name_host.set_attribute(anchor, "name", "legacy"));
        assert!(name_host.append_child(body, anchor));
        assert!(name_host.update_document_target_from_url(name_host.document_handle()));

        assert_eq!(
            engine.query_selector_host(&name_host, ":target").unwrap(),
            Some(anchor)
        );
    }

    #[test]
    fn dom_api_selectors_treat_known_pseudo_elements_as_empty_results() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        for selector in [
            "#target::before",
            "#target:first-line, #other::after",
            "#target::placeholder",
            "#target::selection, #other::marker",
            "#file::file-selector-button",
            "::slotted(foo)",
            "::slotted(*)::checkmark",
            "::slotted(*)::picker-icon",
            "::slotted(*)::picker(select)",
            "::slotted(foo",
            "::slotted(div)::before",
            "#target::part(label)",
            "::part(label):hover",
            "::part(label):lang(en)",
            "::part(label)::highlight(foo)",
            "#target::highlight(foo), #other::after",
            "::cue",
            "::cue(.item, b)",
            "::target-text",
            "span::-webkit-something-invalid",
            "#target::-WeBkIt-something-invalid",
            "span::-webkit-something-invalid:active",
            "::before::marker",
            "::after::marker",
        ] {
            assert!(
                engine
                    .query_selector_all_host(&host, selector)
                    .unwrap()
                    .is_empty(),
                "{selector}"
            );
            assert_eq!(
                engine.query_selector_host(&host, selector).unwrap(),
                None,
                "{selector}"
            );
            assert!(
                !engine.matches_host(&host, target, selector).unwrap(),
                "{selector}"
            );
        }
        for invalid in [
            "::part(label):first-child",
            "#target::example",
            "#target::before[",
            "#target::before, [",
            "invalid# ::before",
            "#target:marker",
            "#target::highlight(foo bar)",
            "[=]::before",
            "div:bad::after",
            "::part()",
            "::slotted()",
            "::slotted(",
            "::slotted(0)",
            ":slotted(foo)",
            "::slotted(foo) + ::slotted(bar)",
            "::slotted(foo):hover",
            "::slotted(foo):focus",
            "::slotted(foo):lang(en)",
            "::slotted(foo):dir(ltr)",
            ":part()",
            "::part(",
            ":part(0)",
            ":part('foo')",
            ":part([foo])",
            "::part(foo) + ::part(bar)",
            "::slotted(div)::selection",
            "::cue()",
            "::cue(.a .b)",
            "::cue(x,)",
            "::cue(x::before)",
            "::cue(:bad)",
            "::target-text()",
            "span::-webkit-something-invalid::before",
            "::before::highlight(foo)",
            "::highlight(foo)::after",
            "::highlight(foo)::part(label)",
            "::before::marker::marker",
        ] {
            assert!(
                engine.query_selector_host(&host, invalid).is_err(),
                "{invalid}"
            );
            assert!(
                engine.query_selector_all_host(&host, invalid).is_err(),
                "{invalid}"
            );
            assert!(
                engine.matches_host(&host, target, invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn dom_api_selector_lists_preserve_element_matches_alongside_pseudo_elements() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "target"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        for selector in [
            "::first-letter, #target",
            "::cue, #target",
            "::target-text, #target",
            r"::cu\65(.item, b), #target",
            "::slotted(div)::before, #target",
            "::before::marker, #target",
            "::cue(div), :is(#target, ::target-text)",
            "::search-text:not(:current), #target",
            "#target, div::target-text",
            "#target, div::after",
            "::part(label):hover, #target, ::slotted(div)",
            "::before, :is(#target, .other), div::after",
            "#target::-webkit-something-invalid, #target",
            "div::first-line, #target, #target",
        ] {
            assert_eq!(
                engine.query_selector_host(&host, selector).unwrap(),
                Some(target),
                "{selector}"
            );
            assert_eq!(
                engine.query_selector_all_host(&host, selector).unwrap(),
                vec![target],
                "{selector}"
            );
            assert!(
                engine.matches_host(&host, target, selector).unwrap(),
                "{selector}"
            );
            assert_eq!(
                engine.closest_host(&host, target, selector).unwrap(),
                Some(target),
                "{selector}"
            );
        }
        for invalid in [
            "#target, ::unknown",
            "::search-text:hover, #target",
            "::before, #target, :unsupported-pseudo-class",
            "#target, ::before::after",
            "#target, ::cue(div > b)",
            "#target, ::cue, [=]::before",
        ] {
            assert!(
                engine.query_selector_host(&host, invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn dom_api_selectors_recover_at_end_of_input() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "align", "center"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        for selector in [
            r#"[align="center""#,
            r#"[align="center"#,
            "[align",
            "div:not([class]",
            "div:not([class",
            "/* ] ) */ [align",
        ] {
            assert_eq!(
                engine.query_selector_host(&host, selector).unwrap(),
                Some(target),
                "{selector}"
            );
            assert!(
                engine.matches_host(&host, target, selector).unwrap(),
                "{selector}"
            );
        }
        for selector in ["[align=", "div]", "div)", "div:not(["] {
            assert!(
                engine.query_selector_host(&host, selector).is_err(),
                "{selector}"
            );
        }
    }

    #[test]
    fn dom_api_selectors_empty_substring_attribute_operators_match_nothing() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "class", "hit"));
        assert!(host.set_attribute(target, "data-x", "value"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        assert_eq!(
            engine
                .query_selector_host(&host, r#"[data-x^=""]"#)
                .unwrap(),
            None
        );
        assert_eq!(
            engine
                .query_selector_host(&host, r#"[data-x$=""]"#)
                .unwrap(),
            None
        );
        assert_eq!(
            engine
                .query_selector_host(&host, r#"[data-x*=""]"#)
                .unwrap(),
            None
        );
        assert!(
            !engine
                .matches_host(&host, target, r#"[class^=""]"#)
                .unwrap()
        );
    }

    #[test]
    fn dom_api_selectors_wildcard_namespace_attribute_scans_all_matching_local_names() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "foo", "x"));
        assert!(host.set_attribute_ns(target, Some("a"), Some("a"), "foo", "x"));
        assert!(host.set_attribute_ns(target, Some("b"), Some("b"), "foo", "BAR"));
        assert!(host.append_child(body, target));

        let engine = QueryEngine;
        assert!(
            engine
                .matches_host(&host, target, "[*|foo='bar' i]")
                .unwrap()
        );
        assert_eq!(
            engine
                .query_selector_host(&host, "[*|foo='bar' i]")
                .unwrap(),
            Some(target)
        );
        assert!(
            !engine
                .matches_host(&host, target, "[|foo='bar' i]")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, target, "[foo='bar' i]").unwrap());
    }

    #[test]
    fn dom_api_selectors_contenteditable_false_blocks_read_write() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let editable = host.create_element("div");
        assert!(host.set_attribute(editable, "contenteditable", "true"));
        let inherited = host.create_element("p");
        assert!(host.append_child(editable, inherited));
        let blocked = host.create_element("section");
        assert!(host.set_attribute(blocked, "contenteditable", "false"));
        assert!(host.append_child(editable, blocked));
        let blocked_child = host.create_element("span");
        assert!(host.append_child(blocked, blocked_child));
        let invalid_inherits = host.create_element("em");
        assert!(host.set_attribute(invalid_inherits, "contenteditable", "invalid"));
        assert!(host.append_child(editable, invalid_inherits));
        let plaintext = host.create_element("article");
        assert!(host.set_attribute(plaintext, "contenteditable", "plaintext-only"));
        assert!(host.append_child(body, editable));
        assert!(host.append_child(body, plaintext));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, editable, ":read-write").unwrap());
        assert!(
            engine
                .matches_host(&host, inherited, ":read-write")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, invalid_inherits, ":read-write")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, plaintext, ":read-write")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, blocked, ":read-write").unwrap());
        assert!(
            !engine
                .matches_host(&host, blocked_child, ":read-write")
                .unwrap()
        );
        assert!(engine.matches_host(&host, blocked, ":read-only").unwrap());
        assert!(
            engine
                .matches_host(&host, blocked_child, ":read-only")
                .unwrap()
        );
    }

    #[test]
    fn dom_api_selectors_design_mode_marks_connected_elements_read_write() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let paragraph = host.create_element("p");
        let blocked = host.create_element("div");
        assert!(host.set_attribute(blocked, "contenteditable", "false"));
        let detached = host.create_element("section");
        assert!(host.append_child(body, paragraph));
        assert!(host.append_child(body, blocked));
        assert!(host.set_document_design_mode_enabled_for_handle(host.document_handle(), true));

        let engine = QueryEngine;
        assert!(
            engine
                .matches_host(&host, paragraph, ":read-write")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, paragraph, ":read-only").unwrap());
        assert!(!engine.matches_host(&host, blocked, ":read-write").unwrap());
        assert!(engine.matches_host(&host, blocked, ":read-only").unwrap());
        assert!(!engine.matches_host(&host, detached, ":read-write").unwrap());
        assert!(engine.matches_host(&host, detached, ":read-only").unwrap());
    }

    #[test]
    fn dom_api_selectors_lang_uses_nearest_language_attribute() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;
        assert!(engine.matches_host(&host, body, r#":lang("")"#).unwrap());
        assert!(!engine.matches_host(&host, body, r#":lang("*")"#).unwrap());
        assert!(host.set_attribute(body, "lang", "en"));
        let paragraph = host.create_element("p");
        assert!(host.set_attribute(paragraph, "lang", "de"));
        let child = host.create_element("span");
        assert!(host.append_child(paragraph, child));
        assert!(host.append_child(body, paragraph));

        assert!(engine.matches_host(&host, paragraph, ":lang(de)").unwrap());
        assert!(!engine.matches_host(&host, paragraph, ":lang(en)").unwrap());
        assert!(engine.matches_host(&host, child, ":lang(de)").unwrap());
        assert!(!engine.matches_host(&host, child, ":lang(en)").unwrap());
        assert!(engine.matches_host(&host, body, ":lang(en)").unwrap());
    }

    #[test]
    fn dom_api_selectors_lang_uses_extended_filtering() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let es_mx = host.create_element("p");
        let es = host.create_element("p");
        let en_gb_scouse = host.create_element("p");
        let singleton = host.create_element("p");
        let singleton_skipped = host.create_element("p");
        assert!(host.set_attribute(es_mx, "lang", "es-MX"));
        assert!(host.set_attribute(es, "lang", "es"));
        assert!(host.set_attribute(en_gb_scouse, "lang", "en-GB-scouse"));
        assert!(host.set_attribute(singleton, "lang", "fr-x-standard"));
        assert!(host.set_attribute(singleton_skipped, "lang", "fr-x-standard"));
        assert!(host.append_child(body, es_mx));
        assert!(host.append_child(body, es));
        assert!(host.append_child(body, en_gb_scouse));
        assert!(host.append_child(body, singleton));
        assert!(host.append_child(body, singleton_skipped));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, es_mx, ":lang(es)").unwrap());
        assert!(
            !engine
                .matches_host(&host, es_mx, ":lang(es-MX-US)")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, es, ":lang(es-MX)").unwrap());
        assert!(
            engine
                .matches_host(&host, en_gb_scouse, ":lang(en-GB)")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, singleton, ":lang(fr-x)")
                .unwrap()
        );
        assert!(
            !engine
                .matches_host(&host, singleton_skipped, ":lang(fr-standard)")
                .unwrap()
        );
    }

    #[test]
    fn dir_auto_ignores_directionally_isolated_html_descendants() {
        for local_name in ["script", "style", "textarea", "bdi", "span"] {
            let url = url::Url::parse("https://example.test/").unwrap();
            let mut host = DomHost::from_dom(NativeDom::new_html(url));
            host.reset_html_document_shell();
            let body = host.document_body_handle().unwrap();
            let parent = host.create_element("div");
            let descendant = host.create_element(local_name);
            let latin = host.create_text_node("A");
            let hebrew = host.create_text_node("\u{05ea}");
            assert!(host.set_attribute(parent, "dir", "auto"));
            assert!(host.append_child(descendant, latin));
            assert!(host.append_child(parent, descendant));
            assert!(host.append_child(parent, hebrew));
            assert!(host.append_child(body, parent));
            let engine = QueryEngine;
            assert_eq!(
                engine.matches_host(&host, parent, ":dir(rtl)").unwrap(),
                local_name != "span",
                "{local_name} must use its HTML auto-direction isolation rule"
            );
            assert_eq!(
                engine.matches_host(&host, parent, ":dir(ltr)").unwrap(),
                local_name == "span"
            );
        }
    }

    #[test]
    fn dom_api_selectors_dir_auto_uses_first_strong_text() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let bdi = host.create_element("bdi");
        assert!(host.append_child(body, bdi));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, bdi, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, bdi, ":dir(rtl)").unwrap());

        assert!(host.set_text_content(bdi, "\u{05ea}"));
        assert!(!engine.matches_host(&host, bdi, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, bdi, ":dir(rtl)").unwrap());

        let parent = host.create_element("div");
        let isolated = host.create_element("div");
        let fallback = host.create_element("div");
        assert!(host.set_attribute(parent, "dir", "auto"));
        assert!(host.set_attribute(isolated, "dir", "rtl"));
        assert!(host.set_text_content(isolated, "\u{05ea}"));
        assert!(host.set_text_content(fallback, "a"));
        assert!(host.append_child(body, parent));
        assert!(host.append_child(parent, isolated));
        assert!(host.append_child(parent, fallback));

        assert!(engine.matches_host(&host, parent, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, parent, ":dir(rtl)").unwrap());

        assert!(host.set_attribute(isolated, "dir", ""));
        assert!(!engine.matches_host(&host, parent, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, parent, ":dir(rtl)").unwrap());
    }

    #[test]
    fn dir_auto_mutation_root_stops_at_contained_text_boundaries() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();

        let auto = host.create_element("div");
        let transparent = host.create_element("span");
        let explicit = host.create_element("section");
        let explicit_child = host.create_element("span");
        let bdi = host.create_element("bdi");
        let script = host.create_element("script");
        assert!(host.set_attribute(auto, "dir", "auto"));
        assert!(host.set_attribute(explicit, "dir", "rtl"));
        assert!(host.append_child(body, auto));
        assert!(host.append_child(auto, transparent));
        assert!(host.append_child(auto, explicit));
        assert!(host.append_child(explicit, explicit_child));
        assert!(host.append_child(auto, bdi));
        assert!(host.append_child(auto, script));

        assert_eq!(
            html_auto_directionality_root(&host, transparent),
            Some(auto)
        );
        assert_eq!(html_auto_directionality_root(&host, explicit_child), None);
        assert_eq!(html_auto_directionality_root(&host, bdi), Some(bdi));
        assert_eq!(html_auto_directionality_root(&host, script), None);
    }

    #[test]
    fn dom_api_selectors_dir_auto_tracks_clean_and_dirty_textarea_values() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;
        let textarea = host.create_element("textarea");
        assert!(host.set_attribute(textarea, "dir", "auto"));
        let text = host.create_text_node("\u{05ea}");
        assert!(host.append_child(textarea, text));
        assert!(host.append_child(body, textarea));
        assert!(!engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_text_content(textarea, "A"));
        assert!(engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_input_value(textarea, "\u{05ea}"));
        assert!(host.set_text_content(textarea, "A"));
        assert!(!engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_input_value(textarea, "A"));
        assert!(host.set_text_content(textarea, "\u{05ea}"));
        assert!(engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());
    }

    #[test]
    fn dom_api_selectors_dir_on_input_uses_html_directionality_rules() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;

        let rtl_parent = host.create_element("div");
        assert!(host.set_attribute(rtl_parent, "dir", "rtl"));
        assert!(host.append_child(body, rtl_parent));

        let tel = host.create_element("input");
        assert!(host.set_attribute(tel, "type", "tel"));
        assert!(host.append_child(rtl_parent, tel));
        assert!(engine.matches_host(&host, tel, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, tel, ":dir(rtl)").unwrap());

        assert!(host.set_attribute(tel, "dir", "foo"));
        assert!(engine.matches_host(&host, tel, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, tel, ":dir(rtl)").unwrap());

        assert!(host.set_attribute(tel, "dir", "auto"));
        assert!(host.set_input_value(tel, "\u{05ea}"));
        assert!(!engine.matches_host(&host, tel, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, tel, ":dir(rtl)").unwrap());

        assert!(host.remove_attribute(tel, "dir"));
        assert!(host.set_attribute(tel, "type", "text"));
        assert!(!engine.matches_host(&host, tel, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, tel, ":dir(rtl)").unwrap());

        let auto = host.create_element("input");
        assert!(host.set_attribute(auto, "dir", "auto"));
        assert!(host.set_attribute(auto, "type", "text"));
        assert!(host.set_input_value(auto, "\u{05ea}"));
        assert!(host.append_child(body, auto));
        assert!(!engine.matches_host(&host, auto, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, auto, ":dir(rtl)").unwrap());

        assert!(host.set_attribute(auto, "type", "radio"));
        assert!(engine.matches_host(&host, auto, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, auto, ":dir(rtl)").unwrap());

        assert!(host.set_attribute(auto, "type", "hidden"));
        assert!(!engine.matches_host(&host, auto, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, auto, ":dir(rtl)").unwrap());

        let textarea = host.create_element("textarea");
        assert!(host.set_attribute(textarea, "dir", "auto"));
        let textarea_text = host.create_text_node("\u{05ea}");
        assert!(host.append_child(textarea, textarea_text));
        assert!(host.append_child(body, textarea));
        assert!(!engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_text_content(textarea, "A"));
        assert!(engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_input_value(textarea, "\u{05ea}"));
        assert!(host.set_text_content(textarea, "A"));
        assert!(!engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());

        assert!(host.set_input_value(textarea, "A"));
        assert!(engine.matches_host(&host, textarea, ":dir(ltr)").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":dir(rtl)").unwrap());
    }

    #[test]
    fn dom_api_selectors_dir_auto_resolves_slot_directionality_boundaries() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;

        let assigned_host = host.create_element("div");
        assert!(host.append_child(body, assigned_host));
        let assigned_text = host.create_text_node("\u{0627}\u{062e}\u{062a}\u{0628}\u{0631}");
        assert!(host.append_child(assigned_host, assigned_text));
        let assigned_shadow = host.attach_shadow_root(assigned_host, "open").unwrap();
        let auto_slot = host.create_element("slot");
        assert!(host.set_attribute(auto_slot, "dir", "auto"));
        assert!(host.append_child(assigned_shadow, auto_slot));

        assert!(engine.matches_host(&host, auto_slot, ":dir(rtl)").unwrap());
        assert!(!engine.matches_host(&host, auto_slot, ":dir(ltr)").unwrap());

        let inherited_host = host.create_element("div");
        assert!(host.set_attribute(inherited_host, "dir", "rtl"));
        assert!(host.append_child(body, inherited_host));
        let inherited_shadow = host.attach_shadow_root(inherited_host, "open").unwrap();
        let auto_container = host.create_element("div");
        assert!(host.set_attribute(auto_container, "dir", "auto"));
        let inherited_slot = host.create_element("slot");
        let later_ltr_text = host.create_text_node("A");
        assert!(host.append_child(auto_container, inherited_slot));
        assert!(host.append_child(auto_container, later_ltr_text));
        assert!(host.append_child(inherited_shadow, auto_container));

        assert!(
            engine
                .matches_host(&host, auto_container, ":dir(rtl)")
                .unwrap()
        );
        assert!(
            !engine
                .matches_host(&host, auto_container, ":dir(ltr)")
                .unwrap()
        );
    }

    #[test]
    fn dom_api_selectors_invalid_form_walks_deep_dom_iteratively() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let form = host.create_element("form");
        assert!(host.append_child(body, form));

        let mut parent = form;
        for _ in 0..4096 {
            let child = host.create_element("div");
            assert!(host.append_child(parent, child));
            parent = child;
        }

        let input = host.create_element("input");
        assert!(host.set_attribute(input, "required", ""));
        assert!(host.append_child(parent, input));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, input, ":invalid").unwrap());
        assert!(engine.matches_host(&host, form, ":invalid").unwrap());
    }

    #[test]
    fn dom_api_selectors_invalid_textarea_uses_required_branch() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let textarea = host.create_element("textarea");
        assert!(host.set_attribute(textarea, "required", ""));
        assert!(host.append_child(body, textarea));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, textarea, ":invalid").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":valid").unwrap());
    }

    #[test]
    fn dom_api_selectors_optional_is_independent_of_required_support() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;

        let input = host.create_element("input");
        assert!(host.set_attribute(input, "required", ""));
        assert!(host.append_child(body, input));
        assert!(engine.matches_host(&host, input, ":required").unwrap());
        assert!(!engine.matches_host(&host, input, ":optional").unwrap());

        assert!(host.set_attribute(input, "type", "hidden"));
        assert!(!engine.matches_host(&host, input, ":required").unwrap());
        assert!(engine.matches_host(&host, input, ":optional").unwrap());

        assert!(host.set_attribute(input, "type", "button"));
        assert!(!engine.matches_host(&host, input, ":required").unwrap());
        assert!(engine.matches_host(&host, input, ":optional").unwrap());

        assert!(host.set_attribute(input, "type", "text"));
        assert!(engine.matches_host(&host, input, ":required").unwrap());
        assert!(!engine.matches_host(&host, input, ":optional").unwrap());
        assert!(host.remove_attribute(input, "required"));
        assert!(!engine.matches_host(&host, input, ":required").unwrap());
        assert!(engine.matches_host(&host, input, ":optional").unwrap());

        let button = host.create_element("button");
        assert!(host.set_attribute(button, "required", ""));
        assert!(host.append_child(body, button));
        assert!(!engine.matches_host(&host, button, ":required").unwrap());
        assert!(engine.matches_host(&host, button, ":optional").unwrap());

        for local_name in ["select", "textarea"] {
            let control = host.create_element(local_name);
            assert!(host.set_attribute(control, "required", ""));
            assert!(host.append_child(body, control));
            assert!(engine.matches_host(&host, control, ":required").unwrap());
            assert!(!engine.matches_host(&host, control, ":optional").unwrap());
            assert!(host.remove_attribute(control, "required"));
            assert!(!engine.matches_host(&host, control, ":required").unwrap());
            assert!(engine.matches_host(&host, control, ":optional").unwrap());
        }

        let div = host.create_element("div");
        assert!(host.set_attribute(div, "required", ""));
        assert!(host.append_child(body, div));
        assert!(!engine.matches_host(&host, div, ":required").unwrap());
        assert!(!engine.matches_host(&host, div, ":optional").unwrap());
    }

    #[test]
    fn dom_api_selectors_readonly_input_is_barred_from_range_pseudos() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let in_range = host.create_element("input");
        assert!(host.set_attribute(in_range, "type", "number"));
        assert!(host.set_attribute(in_range, "min", "1"));
        assert!(host.set_attribute(in_range, "max", "10"));
        assert!(host.set_attribute(in_range, "value", "5"));
        assert!(host.set_input_value(in_range, "5"));
        let out_of_range = host.create_element("input");
        assert!(host.set_attribute(out_of_range, "type", "number"));
        assert!(host.set_attribute(out_of_range, "min", "1"));
        assert!(host.set_attribute(out_of_range, "max", "10"));
        assert!(host.set_attribute(out_of_range, "value", "12"));
        assert!(host.set_input_value(out_of_range, "12"));
        assert!(host.append_child(body, in_range));
        assert!(host.append_child(body, out_of_range));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, in_range, ":in-range").unwrap());
        assert!(
            engine
                .matches_host(&host, out_of_range, ":out-of-range")
                .unwrap()
        );

        assert!(host.set_attribute(in_range, "readonly", ""));
        assert!(host.set_attribute(out_of_range, "readonly", ""));
        assert!(!engine.matches_host(&host, in_range, ":in-range").unwrap());
        assert!(
            !engine
                .matches_host(&host, out_of_range, ":out-of-range")
                .unwrap()
        );

        assert!(host.remove_attribute(in_range, "readonly"));
        assert!(host.remove_attribute(out_of_range, "readonly"));
        assert!(engine.matches_host(&host, in_range, ":in-range").unwrap());
        assert!(
            engine
                .matches_host(&host, out_of_range, ":out-of-range")
                .unwrap()
        );
    }

    #[test]
    fn select_validity_selectors_follow_wrapped_placeholders_and_display_size() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let select = host.create_element("select");
        let wrapper = host.create_element("div");
        let option = host.create_element("option");
        let group = host.create_element("optgroup");
        assert!(host.set_attribute(select, "required", ""));
        assert!(host.set_attribute(option, "value", ""));
        assert!(host.set_attribute(option, "selected", ""));
        assert!(host.append_child(body, select));
        assert!(host.append_child(select, wrapper));
        assert!(host.append_child(wrapper, option));
        let engine = QueryEngine;
        assert!(engine.matches_host(&host, select, ":invalid").unwrap());
        assert!(host.append_child(select, group));
        assert!(host.append_child(group, wrapper));
        assert!(engine.matches_host(&host, select, ":valid").unwrap());
        assert!(host.append_child(select, wrapper));
        assert!(host.set_attribute(select, "multiple", ""));
        assert!(engine.matches_host(&host, select, ":valid").unwrap());
        assert!(host.set_attribute(select, "size", "1"));
        assert!(engine.matches_host(&host, select, ":invalid").unwrap());
    }

    #[test]
    fn form_validity_excludes_controls_in_datalists_and_disabled_controls() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;
        let form = host.create_element("form");
        let list = host.create_element("datalist");
        let input = host.create_element("input");
        assert!(host.set_attribute(input, "type", "number"));
        assert!(host.set_attribute(input, "required", ""));
        assert!(host.append_child(body, form));
        assert!(host.append_child(form, list));
        assert!(host.append_child(list, input));
        assert!(engine.matches_host(&host, form, ":valid").unwrap());
        for selector in [":valid", ":invalid", ":in-range", ":out-of-range"] {
            assert!(!engine.matches_host(&host, input, selector).unwrap());
        }
        assert!(host.append_child(form, input));
        assert!(engine.matches_host(&host, input, ":invalid").unwrap());
        assert!(engine.matches_host(&host, form, ":invalid").unwrap());
        assert!(host.set_attribute(input, "disabled", ""));
        assert!(engine.matches_host(&host, form, ":valid").unwrap());
        assert!(host.remove_attribute(input, "disabled"));
        assert!(engine.matches_host(&host, form, ":invalid").unwrap());
    }

    #[test]
    fn dom_api_selectors_readonly_controls_are_barred_from_validity_pseudos() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let input = host.create_element("input");
        assert!(host.set_attribute(input, "type", "number"));
        assert!(host.set_attribute(input, "min", "1"));
        assert!(host.set_attribute(input, "max", "10"));
        assert!(host.set_attribute(input, "value", "12"));
        assert!(host.set_input_value(input, "12"));
        assert!(host.set_attribute(input, "readonly", ""));
        assert!(host.append_child(body, input));

        let textarea = host.create_element("textarea");
        assert!(host.set_attribute(textarea, "required", ""));
        assert!(host.set_attribute(textarea, "readonly", ""));
        assert!(host.append_child(body, textarea));

        let engine = QueryEngine;
        assert!(!engine.matches_host(&host, input, ":valid").unwrap());
        assert!(!engine.matches_host(&host, input, ":invalid").unwrap());
        assert!(!engine.matches_host(&host, input, ":in-range").unwrap());
        assert!(!engine.matches_host(&host, input, ":out-of-range").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":valid").unwrap());
        assert!(!engine.matches_host(&host, textarea, ":invalid").unwrap());
    }

    #[test]
    fn dom_api_selectors_default_checkbox_uses_checked_content_attribute() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let input = host.create_element("input");
        assert!(host.set_attribute(input, "type", "checkbox"));
        assert!(host.append_child(body, input));

        let engine = QueryEngine;
        assert!(!engine.matches_host(&host, input, ":default").unwrap());
        assert!(host.set_checked_state(input, true));
        assert!(!engine.matches_host(&host, input, ":default").unwrap());
        assert!(host.set_attribute(input, "checked", ""));
        assert!(engine.matches_host(&host, input, ":default").unwrap());
        assert!(host.set_checked_state(input, false));
        assert!(engine.matches_host(&host, input, ":default").unwrap());
        assert!(host.remove_attribute(input, "checked"));
        assert!(!engine.matches_host(&host, input, ":default").unwrap());
    }

    #[test]
    fn dom_api_selectors_disabled_select_disables_option_descendants() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let select = host.create_element("select");
        let optgroup = host.create_element("optgroup");
        let option = host.create_element("option");
        assert!(host.append_child(body, select));
        assert!(host.append_child(select, optgroup));
        assert!(host.append_child(optgroup, option));

        let engine = QueryEngine;
        assert!(!engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(!engine.matches_host(&host, option, ":disabled").unwrap());
        assert!(
            !engine
                .matches_host(&host, select, ":has(option:disabled)")
                .unwrap()
        );

        assert!(host.set_attribute(select, "disabled", ""));
        assert!(engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(engine.matches_host(&host, option, ":disabled").unwrap());
        assert!(
            engine
                .matches_host(&host, select, ":has(option:disabled)")
                .unwrap()
        );

        assert!(host.remove_attribute(select, "disabled"));
        assert!(!engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(!engine.matches_host(&host, option, ":disabled").unwrap());
    }

    #[test]
    fn dom_api_selectors_option_disabledness_respects_association_boundaries() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;

        let select = host.create_element("select");
        let optgroup = host.create_element("optgroup");
        let div = host.create_element("div");
        let option = host.create_element("option");
        assert!(host.append_child(body, select));
        assert!(host.append_child(select, optgroup));
        assert!(host.append_child(optgroup, div));
        assert!(host.append_child(div, option));
        assert!(host.set_attribute(optgroup, "disabled", ""));
        assert!(engine.matches_host(&host, option, ":disabled").unwrap());

        let disabled_select = host.create_element("select");
        let valid_optgroup = host.create_element("optgroup");
        let valid_option = host.create_element("option");
        let nested_optgroup = host.create_element("optgroup");
        let nested_optgroup_option = host.create_element("option");
        let parent_option = host.create_element("option");
        let nested_option = host.create_element("option");
        let hr = host.create_element("hr");
        let hr_option = host.create_element("option");
        let datalist = host.create_element("datalist");
        let datalist_option = host.create_element("option");
        assert!(host.set_attribute(disabled_select, "disabled", ""));
        assert!(host.append_child(body, disabled_select));
        assert!(host.append_child(disabled_select, valid_optgroup));
        assert!(host.append_child(valid_optgroup, valid_option));
        assert!(host.append_child(valid_optgroup, nested_optgroup));
        assert!(host.append_child(nested_optgroup, nested_optgroup_option));
        assert!(host.append_child(disabled_select, parent_option));
        assert!(host.append_child(parent_option, nested_option));
        assert!(host.append_child(disabled_select, hr));
        assert!(host.append_child(hr, hr_option));
        assert!(host.append_child(disabled_select, datalist));
        assert!(host.append_child(datalist, datalist_option));

        assert!(
            engine
                .matches_host(&host, valid_optgroup, ":disabled")
                .unwrap()
        );
        assert!(
            engine
                .matches_host(&host, valid_option, ":disabled")
                .unwrap()
        );
        for handle in [
            nested_optgroup,
            nested_optgroup_option,
            nested_option,
            hr_option,
            datalist_option,
        ] {
            assert!(!engine.matches_host(&host, handle, ":disabled").unwrap());
        }
    }

    #[test]
    fn dom_api_selectors_disabled_fieldset_disables_option_descendants() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let fieldset = host.create_element("fieldset");
        let select = host.create_element("select");
        let optgroup = host.create_element("optgroup");
        let option = host.create_element("option");
        assert!(host.append_child(body, fieldset));
        assert!(host.append_child(fieldset, select));
        assert!(host.append_child(select, optgroup));
        assert!(host.append_child(optgroup, option));

        let engine = QueryEngine;
        assert!(!engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(!engine.matches_host(&host, option, ":disabled").unwrap());

        assert!(host.set_attribute(fieldset, "disabled", ""));
        assert!(engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(engine.matches_host(&host, option, ":disabled").unwrap());

        assert!(host.remove_attribute(fieldset, "disabled"));
        assert!(!engine.matches_host(&host, optgroup, ":disabled").unwrap());
        assert!(!engine.matches_host(&host, option, ":disabled").unwrap());
    }

    #[test]
    fn radio_indeterminate_respects_form_owner_and_missing_names() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let engine = QueryEngine;
        let form = host.create_element("form");
        assert!(host.set_attribute(form, "id", "group-owner"));
        assert!(host.append_child(body, form));
        let peer = host.create_element("input");
        let target = host.create_element("input");
        for radio in [peer, target] {
            assert!(host.set_attribute(radio, "type", "radio"));
            assert!(host.set_attribute(radio, "name", "choice"));
        }
        assert!(host.append_child(form, peer));
        assert!(host.append_child(body, target));
        assert!(host.set_checked_state(peer, true));
        assert!(
            engine
                .matches_host(&host, target, ":indeterminate")
                .unwrap()
        );
        assert!(host.set_attribute(target, "form", "group-owner"));
        assert!(
            !engine
                .matches_host(&host, target, ":indeterminate")
                .unwrap()
        );
        assert!(host.remove_attribute(peer, "name"));
        assert!(host.remove_attribute(target, "name"));
        assert!(
            engine
                .matches_host(&host, target, ":indeterminate")
                .unwrap()
        );
        assert!(!engine.matches_host(&host, peer, ":indeterminate").unwrap());
    }

    #[test]
    fn dom_api_selectors_radio_indeterminate_walks_deep_dom_iteratively() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("input");
        assert!(host.set_attribute(target, "type", "radio"));
        assert!(host.set_attribute(target, "name", "group"));
        assert!(host.append_child(body, target));

        let mut parent = body;
        for _ in 0..4096 {
            let child = host.create_element("div");
            assert!(host.append_child(parent, child));
            parent = child;
        }
        let checked = host.create_element("input");
        assert!(host.set_attribute(checked, "type", "radio"));
        assert!(host.set_attribute(checked, "name", "group"));
        assert!(host.set_attribute(checked, "checked", ""));
        assert!(host.append_child(parent, checked));

        let engine = QueryEngine;
        assert!(
            !engine
                .matches_host(&host, target, ":indeterminate")
                .unwrap()
        );
        assert!(engine.matches_host(&host, checked, ":checked").unwrap());
    }

    #[test]
    fn dom_api_selectors_default_submit_walks_deep_dom_iteratively() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let form = host.create_element("form");
        assert!(host.append_child(body, form));

        let mut parent = form;
        for _ in 0..4096 {
            let child = host.create_element("div");
            assert!(host.append_child(parent, child));
            parent = child;
        }
        let submit = host.create_element("button");
        assert!(host.append_child(parent, submit));

        let engine = QueryEngine;
        assert!(engine.matches_host(&host, submit, ":default").unwrap());
    }

    #[test]
    fn target_pseudo_class_matches_current_fragment_target() {
        let url = url::Url::parse("https://example.test/page.html#target").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "target"));
        let other = host.create_element("div");
        assert!(host.set_attribute(other, "id", "other"));
        assert!(host.append_child(body, target));
        assert!(host.append_child(body, other));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(target)
        );
        assert!(engine.matches_host(&host, target, ":target").unwrap());
        assert!(!engine.matches_host(&host, other, ":target").unwrap());
    }

    #[test]
    fn target_pseudo_class_matches_percent_decoded_anchor_name() {
        let url = url::Url::parse("https://example.test/page.html#caf%C3%A9").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("a");
        assert!(host.set_attribute(target, "name", "café"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, "a:target").unwrap(),
            Some(target)
        );
    }

    #[test]
    fn target_pseudo_class_matches_percent_decoded_element_id() {
        let url = url::Url::parse("https://example.test/page.html#foo%20bar").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "id", "foo bar"));
        assert!(host.append_child(body, target));

        assert!(host.update_document_target_from_url(host.document_handle()));

        let engine = QueryEngine;
        assert_eq!(
            engine.query_selector_host(&host, ":target").unwrap(),
            Some(target)
        );
    }

    #[test]
    fn simple_class_descendant_selector_uses_stylo_semantics() {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        let slide = host.create_element("div");
        assert!(host.set_attribute(slide, "class", "slick-slide active"));
        let image = host.create_element("img");
        let other = host.create_element("img");
        assert!(host.append_child(slide, image));
        assert!(host.append_child(body, slide));
        assert!(host.append_child(body, other));

        let engine = QueryEngine;
        assert_eq!(
            engine
                .query_selector_all_in_host(&host, body, ".slick-slide")
                .unwrap(),
            vec![slide]
        );
        assert_eq!(
            engine
                .query_selector_all_in_host(&host, body, ".slick-slide img")
                .unwrap(),
            vec![image]
        );
        assert!(
            engine
                .matches_host(&host, image, ".slick-slide img")
                .unwrap()
        );
        assert!(
            !engine
                .matches_host(&host, other, ".slick-slide img")
                .unwrap()
        );
        assert_eq!(
            engine
                .closest_host(&host, image, ".slick-slide img")
                .unwrap(),
            Some(image)
        );
    }
}
