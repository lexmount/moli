use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::{DomHost, DomMutationEffects, NativeNodeId};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ConstructionState {
    #[default]
    Parsing,
    Finished,
    Aborted,
}

/// Owns child-construction obligations for one parser, independently of where
/// its nodes are subsequently moved. Creating a node through this session
/// starts its lifecycle before attributes, insertion, or custom constructors
/// can expose it. Ordinary DOM creation has no such obligation.
#[derive(Debug, Default)]
pub struct ParserConstruction {
    pending: RefCell<HashSet<NativeNodeId>>,
    state: Cell<ConstructionState>,
    inert: bool,
    aborted: Arc<AtomicBool>,
}

impl ParserConstruction {
    /// Inert documents still need parser token defaults and child completion.
    /// A later adoption into a page has no live parser to own scripts or styles.
    pub fn inert() -> Self {
        Self {
            pending: RefCell::default(),
            state: Cell::default(),
            inert: true,
            aborted: Arc::default(),
        }
    }

    pub fn create_element(
        &self,
        host: &mut DomHost,
        document: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        self.create_element_with_name(
            host,
            document,
            html5ever::QualName::new(prefix.map(Into::into), namespace.into(), local_name.into()),
        )
    }

    /// Keep the tokenizer's atoms through allocation and start the same
    /// child-construction lifecycle as string-based parser callers.
    pub fn create_element_with_name(
        &self,
        host: &mut DomHost,
        document: NativeNodeId,
        name: html5ever::QualName,
    ) -> NativeNodeId {
        assert_eq!(self.state.get(), ConstructionState::Parsing);
        let mut element = super::Element::parser_token(name);
        let pending = element.begin_parsing_children(&self.aborted);
        let node = host.allocate_element_for_document(document, element, !self.inert);
        if pending {
            assert!(self.pending.borrow_mut().insert(node));
        }
        node
    }

    pub fn is_pending(&self, node: NativeNodeId) -> bool {
        self.pending.borrow().contains(&node)
    }

    /// Close a node once, before delivering any resulting runtime effects.
    pub fn finish_children(&self, host: &mut DomHost, node: NativeNodeId) -> DomMutationEffects {
        if !self.pending.borrow_mut().remove(&node) {
            return DomMutationEffects::default();
        }
        host.finish_parsing_children_effects(node)
    }

    pub fn finish_children_without_runtime(&self, host: &mut DomHost, node: NativeNodeId) {
        let effects = self.finish_children(host, node);
        for &select in effects.selectedcontent_updates() {
            let _ = host.populate_parsed_multiselect_without_runtime(select);
        }
    }

    /// Called after the tree builder has processed normal EOF. Missing close
    /// callbacks are bugs, not implicit permission to publish unfinished text.
    pub fn finish(&self) {
        assert_ne!(self.state.get(), ConstructionState::Aborted);
        assert!(
            self.pending.borrow().is_empty(),
            "parser finished with unfinished element children: {:?}",
            self.pending.borrow(),
        );
        self.state.set(ConstructionState::Finished);
    }

    /// Cancellation deliberately leaves unfinished DOM elements unprocessed.
    /// In particular, dropping a parser must not publish a partial stylesheet.
    pub fn abort(&self) {
        self.pending.borrow_mut().clear();
        self.aborted.store(true, Ordering::Relaxed);
        self.state.set(ConstructionState::Aborted);
    }
}

impl Drop for ParserConstruction {
    fn drop(&mut self) {
        if self.state.get() == ConstructionState::Parsing {
            self.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{DomStylesheetOwnerChangeKind, NativeDom};

    fn host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://parser-construction.test/").unwrap(),
        ))
    }

    fn style(construction: &ParserConstruction, host: &mut DomHost) -> NativeNodeId {
        construction.create_element(
            host,
            host.document_handle(),
            "style".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        )
    }

    #[test]
    fn parser_provenance_does_not_start_child_construction() {
        let mut host = host();
        let style = host.create_parser_element_without_attributes(
            "style".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        assert!(host.node(style).unwrap().flags().parser_created());
        assert!(!host.is_style_element_parsing_children(style));
    }

    #[test]
    fn ordinary_tokens_are_initialized_before_entering_the_arena() {
        let mut host = host();
        let construction = ParserConstruction::default();
        let document = host.document_handle();
        let access = crate::native::serialization_probe::DomAccessScope::begin();
        let id = construction.create_element(
            &mut host,
            document,
            "span".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        assert_eq!(access.finish().mutable_node_accesses, 0);
        assert!(host.node(id).unwrap().flags().parser_created());
        assert!(!construction.is_pending(id));
        construction.finish();
    }

    #[test]
    fn token_names_preserve_foreign_case_prefix_and_parser_provenance() {
        let mut host = host();
        let construction = ParserConstruction::default();
        let document = host.create_detached_html_document();
        let name = html5ever::QualName::new(
            Some("svg".into()),
            "http://www.w3.org/2000/svg".into(),
            "linearGradient".into(),
        );
        let id = construction.create_element_with_name(&mut host, document, name);
        let node = host.node(id).unwrap();
        let element = node.as_element().unwrap();
        assert_eq!(element.local_name(), "linearGradient");
        assert_eq!(element.namespace(), "http://www.w3.org/2000/svg");
        assert_eq!(element.prefix(), Some("svg"));
        assert_eq!(host.owner_document_handle(id), Some(document));
        assert!(node.flags().parser_created());
        construction.finish_children(&mut host, id);
        construction.finish();
    }

    #[test]
    fn completion_belongs_to_the_creating_parser_after_document_adoption() {
        let mut host = host();
        let creator = ParserConstruction::default();
        let other_parser = ParserConstruction::default();
        let style = style(&creator, &mut host);
        let other_document = host.create_detached_html_document();
        assert_eq!(host.adopt_node(other_document, style), Some(style));

        let ignored = other_parser.finish_children(&mut host, style);
        assert!(ignored.stylesheet_owners().changes().is_empty());
        assert!(host.is_style_element_parsing_children(style));
        let completion = creator.finish_children(&mut host, style);
        assert!(!host.is_style_element_parsing_children(style));
        assert_eq!(completion.stylesheet_owners().changes().len(), 1);
        assert_eq!(
            completion.stylesheet_owners().changes()[0].kind(),
            &DomStylesheetOwnerChangeKind::ParsingFinished
        );
        assert!(
            creator
                .finish_children(&mut host, style)
                .stylesheet_owners()
                .changes()
                .is_empty()
        );
        creator.finish();
        other_parser.finish();
    }

    #[test]
    #[should_panic(expected = "parser finished with unfinished element children")]
    fn normal_finish_rejects_a_missing_close_callback() {
        let mut host = host();
        let construction = ParserConstruction::default();
        style(&construction, &mut host);
        construction.finish();
    }

    #[test]
    fn explicit_abort_and_drop_leave_incomplete_styles_unprocessed() {
        for explicit in [false, true] {
            let mut host = host();
            let construction = ParserConstruction::default();
            let style = style(&construction, &mut host);
            host.set_text_content(style, "body { color: red; }");
            if explicit {
                construction.abort();
                assert!(
                    construction
                        .finish_children(&mut host, style)
                        .stylesheet_owners()
                        .changes()
                        .is_empty()
                );
            }
            drop(construction);
            assert!(host.is_style_element_parsing_children(style));
        }
    }
}
