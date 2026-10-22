use std::sync::atomic::{AtomicU32, Ordering};

use tracing::debug;

use super::*;

static HOT_SELECTOR_API_TRACE_COUNT: AtomicU32 = AtomicU32::new(0);

// This slice holds the selector/query facade.
//
// It is intentionally separate from the low-level DOM facade and the mutation commands because it
// is the one place where `DocumentRuntime` combines:
// - selector-engine entrypoints
// - selector-specific debug counters / hot-call tracing
//
// Keeping that combination together makes it easier to tighten or replace query behavior later
// without threading selector concerns back through the rest of `DocumentRuntime`.
impl DocumentRuntime {
    pub(crate) fn query_selector(
        &self,
        root: Option<DomHandle>,
        selector: &str,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.query_selector_with_optional_validity_states(root, selector, None)
    }

    pub(crate) fn query_selector_with_validity_states(
        &self,
        root: Option<DomHandle>,
        selector: &str,
        validity_states: &HashMap<DomHandle, bool>,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.query_selector_with_optional_validity_states(root, selector, Some(validity_states))
    }

    pub(crate) fn query_selector_with_optional_validity_states(
        &self,
        root: Option<DomHandle>,
        selector: &str,
        validity_states: Option<&HashMap<DomHandle, bool>>,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.selector_debug.record_query_selector();
        trace_hot_selector_api("querySelector", root, selector);
        let root = root.unwrap_or_else(|| self.document_handle());
        match validity_states {
            Some(states) => self
                .selector_engine
                .query_selector_in_host_with_validity_states(
                    &self.dom_host,
                    root,
                    selector,
                    states,
                ),
            None => self
                .selector_engine
                .query_selector_in_host(&self.dom_host, root, selector),
        }
    }

    pub(crate) fn query_selector_all(
        &self,
        root: Option<DomHandle>,
        selector: &str,
    ) -> Result<Vec<DomHandle>, SelectorError> {
        self.query_selector_all_with_optional_validity_states(root, selector, None)
    }

    pub(crate) fn query_selector_all_with_validity_states(
        &self,
        root: Option<DomHandle>,
        selector: &str,
        validity_states: &HashMap<DomHandle, bool>,
    ) -> Result<Vec<DomHandle>, SelectorError> {
        self.query_selector_all_with_optional_validity_states(root, selector, Some(validity_states))
    }

    pub(crate) fn query_selector_all_with_optional_validity_states(
        &self,
        root: Option<DomHandle>,
        selector: &str,
        validity_states: Option<&HashMap<DomHandle, bool>>,
    ) -> Result<Vec<DomHandle>, SelectorError> {
        self.selector_debug.record_query_selector_all();
        trace_hot_selector_api("querySelectorAll", root, selector);
        let root = root.unwrap_or_else(|| self.document_handle());
        match validity_states {
            Some(states) => self
                .selector_engine
                .query_selector_all_in_host_with_validity_states(
                    &self.dom_host,
                    root,
                    selector,
                    states,
                ),
            None => self
                .selector_engine
                .query_selector_all_in_host(&self.dom_host, root, selector),
        }
    }

    pub(crate) fn matches(&self, node: DomHandle, selector: &str) -> Result<bool, SelectorError> {
        self.matches_with_optional_validity_states(node, selector, None)
    }

    pub(crate) fn matches_with_validity_states(
        &self,
        node: DomHandle,
        selector: &str,
        validity_states: &HashMap<DomHandle, bool>,
    ) -> Result<bool, SelectorError> {
        self.matches_with_optional_validity_states(node, selector, Some(validity_states))
    }

    pub(crate) fn matches_with_optional_validity_states(
        &self,
        node: DomHandle,
        selector: &str,
        validity_states: Option<&HashMap<DomHandle, bool>>,
    ) -> Result<bool, SelectorError> {
        self.selector_debug.record_matches();
        trace_hot_selector_api("matches", Some(node), selector);
        match validity_states {
            Some(states) => self.selector_engine.matches_host_with_validity_states(
                &self.dom_host,
                node,
                selector,
                states,
            ),
            None => self
                .selector_engine
                .matches_host(&self.dom_host, node, selector),
        }
    }

    pub(crate) fn closest(
        &self,
        node: DomHandle,
        selector: &str,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.closest_with_optional_validity_states(node, selector, None)
    }

    pub(crate) fn closest_with_validity_states(
        &self,
        node: DomHandle,
        selector: &str,
        validity_states: &HashMap<DomHandle, bool>,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.closest_with_optional_validity_states(node, selector, Some(validity_states))
    }

    fn closest_with_optional_validity_states(
        &self,
        node: DomHandle,
        selector: &str,
        validity_states: Option<&HashMap<DomHandle, bool>>,
    ) -> Result<Option<DomHandle>, SelectorError> {
        self.selector_debug.record_closest();
        trace_hot_selector_api("closest", Some(node), selector);
        match validity_states {
            Some(states) => self.selector_engine.closest_host_with_validity_states(
                &self.dom_host,
                node,
                selector,
                states,
            ),
            None => self
                .selector_engine
                .closest_host(&self.dom_host, node, selector),
        }
    }

    pub(crate) fn selector_debug_snapshot(&self) -> SelectorDebugSnapshot {
        self.selector_debug.snapshot()
    }
}

fn trace_hot_selector_api(api: &str, root: Option<DomHandle>, selector: &str) {
    if !should_trace_hot_selector(selector) {
        return;
    }
    let count = HOT_SELECTOR_API_TRACE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if count <= 60 || count.is_multiple_of(500) {
        let root = root
            .map(|handle| format!("{handle:?}"))
            .unwrap_or_else(|| "document".to_owned());
        debug!(%api, %root, %selector, count, "hot selector API call");
    }
}

fn should_trace_hot_selector(selector: &str) -> bool {
    let selector = selector.trim();
    selector.contains("script[")
        || selector.contains("link[")
        || selector.contains("[src")
        || selector.contains("[href")
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::*;
    use crate::parser::HtmlParser;

    const PAGE: &str = "<html><head><title>Queries</title></head><body>\
        <section id=a class='card Wide' data-kind=x><p class=note></p></section>\
        <section id=b class=card data-kind=y><p class=note></p><p id=a></p></section>\
        <template><section class=card><p class=note></p></section></template>\
        <svg><linearGradient id=paint></linearGradient></svg>\
        </body></html>";

    const SELECTORS: &[&str] = &[
        "#a",
        "p#a",
        "[id=a]",
        ".card",
        ".CARD",
        "section",
        "SECTION",
        "linearGradient",
        "[data-kind]",
        "[data-kind=y]",
        "section > p",
        "#b .note",
        "p + p",
        "p.note, section",
        "section:has(#a)",
        ":scope",
        ":scope > p",
        ":scope > section",
        ":scope .note",
        "*",
        "table",
    ];

    fn runtime_for_page(html: &str) -> DocumentRuntime {
        let url = Url::parse("https://example.test/").unwrap();
        DocumentRuntime::new(&HtmlParser::SCRIPTING_ENABLED.parse(url, html.to_owned()))
    }

    fn append(
        runtime: &mut DocumentRuntime,
        parent: DomHandle,
        name: &str,
        class: &str,
    ) -> DomHandle {
        let host = runtime.dom_host_mut();
        let element = host.create_element(name);
        assert!(host.set_attribute(element, "class", class));
        assert!(host.append_child(parent, element));
        element
    }

    fn assert_first_match_leads_all_matches(runtime: &DocumentRuntime, roots: &[DomHandle]) {
        for &root in roots {
            for &selector in SELECTORS {
                let first = runtime.query_selector(Some(root), selector).unwrap();
                let all = runtime.query_selector_all(Some(root), selector).unwrap();

                assert_eq!(first, all.first().copied(), "{selector} in {root:?}");
            }
        }
    }

    #[test]
    fn query_selector_returns_the_first_of_all_matches_for_every_kind_of_root() {
        for (doctype, ignores_class_case) in [("<!doctype html>", false), ("", true)] {
            let mut runtime = runtime_for_page(&format!("{doctype}{PAGE}"));
            let document = runtime.document_handle();
            let find = |runtime: &DocumentRuntime, selector| {
                runtime.query_selector(Some(document), selector).unwrap()
            };
            let body = find(&runtime, "body").unwrap();
            let section = find(&runtime, "section").unwrap();
            let template = find(&runtime, "template").unwrap();
            assert_eq!(find(&runtime, ".CARD").is_some(), ignores_class_case);

            let contents = runtime
                .dom_host()
                .parser_template_contents_handle(template)
                .unwrap();
            let shadow_root = runtime
                .dom_host_mut()
                .attach_shadow_root(section, "open")
                .unwrap();
            append(&mut runtime, shadow_root, "p", "note");
            append(&mut runtime, shadow_root, "section", "card");
            let detached = runtime.dom_host_mut().create_element("div");
            append(&mut runtime, detached, "p", "note");
            let fragment = runtime.dom_host_mut().create_document_fragment();
            append(&mut runtime, fragment, "section", "card");
            let other_document = runtime.dom_host_mut().create_detached_html_document();
            let other_section = append(&mut runtime, other_document, "section", "card");
            append(&mut runtime, other_section, "p", "note");

            assert_first_match_leads_all_matches(
                &runtime,
                &[
                    document,
                    body,
                    section,
                    contents,
                    shadow_root,
                    detached,
                    fragment,
                    other_document,
                ],
            );
        }
    }

    #[test]
    fn query_selector_follows_the_tree_order_through_mutations() {
        let mut runtime = runtime_for_page(&format!("<!doctype html>{PAGE}"));
        let document = runtime.document_handle();
        let first_card = |runtime: &DocumentRuntime| {
            assert_first_match_leads_all_matches(runtime, &[document]);
            runtime.query_selector(Some(document), ".card").unwrap()
        };
        let body = runtime
            .query_selector(Some(document), "body")
            .unwrap()
            .unwrap();
        let original = first_card(&runtime).unwrap();

        let last = append(&mut runtime, body, "section", "card");
        assert_eq!(first_card(&runtime), Some(original));

        assert!(
            runtime
                .dom_host_mut()
                .insert_before(body, last, Some(original))
        );
        assert_eq!(first_card(&runtime), Some(last));

        assert!(runtime.dom_host_mut().remove_child(body, last));
        assert_eq!(first_card(&runtime), Some(original));
    }

    #[test]
    fn document_queries_use_tree_order_for_both_implicit_and_explicit_roots() {
        let runtime =
            runtime_for_page("<!doctype html><section id=first></section><p id=last></p>");
        let document = runtime.document_handle();
        let first = runtime.get_element_by_id("first").unwrap();
        let last = runtime.get_element_by_id("last").unwrap();
        for root in [None, Some(document)] {
            assert_eq!(
                runtime.query_selector(root, "p, section").unwrap(),
                Some(first)
            );
            assert_eq!(
                runtime.query_selector_all(root, "p, section").unwrap(),
                [first, last]
            );
            assert_eq!(runtime.query_selector(root, "aside").unwrap(), None);
            assert!(runtime.query_selector(root, "[").is_err());
            assert!(runtime.query_selector_all(root, "[").is_err());
        }
    }
}
